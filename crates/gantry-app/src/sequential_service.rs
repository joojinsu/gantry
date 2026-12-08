use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use chrono::Duration;
use gantry_domain::{
    ApprovalRequestStatus, AsyncJobId, AsyncJobStatus, EvaluationId, EvaluationVerdict,
    GitCommitRecordId, MissionId, MissionStatus, ProcessExecutionId, ProcessExecutionKind,
    ProcessExecutionStatus, ProjectId, SequentialExecId, SequentialTaskRunStatus,
    SourceApprovalKind, TaskId, TaskStatus, UtcTimestamp, ValidationStatus,
};
use gantry_harness::sha256_bytes;
use gantry_loop::RetrySafetyDecision;
use serde_json::{json, Value};

use crate::commands::{ActorRef, RequestContext};
use crate::dto::ProjectRecord;
use crate::error::{AppError, AppResult};
use crate::loop_dto::{AdvanceMissionInput, MissionSummary, RequestTaskRetryInput, TaskRecord};
use crate::mvp_dto::{
    ApproveSourceOperationInput, AsyncJobOutputView, AsyncJobRecord, DenySourceOperationInput,
    ExecuteApprovedGitCommitInput, GitCommitRecord, GitDiffReport, GitRepoInfo, GitStageFilesInput,
    GitStatusReport, HarnessOnboardingReport, ProcessExecutionRecord, ProcessRunSpec,
    ProjectExecutionConfig, RequestGitCommitApprovalInput, RunProcessRequest,
    SequentialTaskRunRecord, SourceApprovalRecord, StartAsyncJobInput,
    UpdateProjectExecutionConfigInput,
};
use crate::ports::{
    AsyncJobPatch, GitPort, MissionStatePatch, NewAsyncJobRow, NewGitCommitRow,
    NewLoopEvaluationRow, NewProcessExecutionRow, NewSequentialTaskRunRow, NewSourceApprovalRow,
    ProcessExecutionPatch, ProcessExecutorPort, ProcessOutputCallback, SequentialTaskRunPatch,
    TaskStatePatch, UpsertProjectExecutionConfigRow,
};
use crate::service::{PlatformApi, PlatformApp};

const SOURCE_APPROVAL_TTL_MINUTES: i64 = 60;
const ASYNC_JOB_TAIL_LIMIT_BYTES: usize = 16 * 1024;

struct AgentActiveGuard {
    flag: Arc<AtomicBool>,
}

impl AgentActiveGuard {
    fn try_acquire(flag: &Arc<AtomicBool>) -> AppResult<Self> {
        if flag
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(AppError::Conflict {
                kind: "AGENT_ALREADY_ACTIVE".to_string(),
                message: "another Agent process execution is already active (Personal MVP permits one active Agent at a time)".to_string(),
            });
        }
        Ok(Self {
            flag: Arc::clone(flag),
        })
    }
}

impl Drop for AgentActiveGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

impl PlatformApp {
    pub(crate) fn as_detached_app(&self) -> Self {
        Self {
            storage: Arc::clone(&self.storage),
            fs: Arc::clone(&self.fs),
            validator: Arc::clone(&self.validator),
            tool_executor: self.tool_executor.as_ref().map(Arc::clone),
            agent_provider: self.agent_provider.as_ref().map(Arc::clone),
            process_executor: self.process_executor.as_ref().map(Arc::clone),
            git_port: self.git_port.as_ref().map(Arc::clone),
            active_agent_exec: Arc::clone(&self.active_agent_exec),
            active_job_cancels: Arc::clone(&self.active_job_cancels),
            product_version: self.product_version.clone(),
            execution_mode: self.execution_mode.clone(),
        }
    }

    pub(crate) fn require_process_executor(&self) -> AppResult<&Arc<dyn ProcessExecutorPort>> {
        self.process_executor
            .as_ref()
            .ok_or_else(|| AppError::Configuration {
                message: "LocalProcessExecutor is not configured on PlatformApp".to_string(),
            })
    }

    pub(crate) fn require_git_port(&self) -> AppResult<&Arc<dyn GitPort>> {
        self.git_port
            .as_ref()
            .ok_or_else(|| AppError::Configuration {
                message: "LocalGitAdapter is not configured on PlatformApp".to_string(),
            })
    }

    pub(crate) fn inspect_project_git_or_non_git(
        &self,
        canonical_root: &str,
    ) -> AppResult<GitRepoInfo> {
        if let Some(git) = &self.git_port {
            git.inspect_repo(canonical_root)
        } else {
            Ok(GitRepoInfo {
                is_git_repo: false,
                canonical_root: canonical_root.to_string(),
                current_branch: String::new(),
                head_sha: "NON_GIT".to_string(),
                is_dirty: false,
            })
        }
    }

    pub(crate) fn has_v5_mvp_schema(&self) -> bool {
        self.storage.has_v5_mvp_schema()
    }

    pub(crate) fn list_sequential_task_runs_if_ready(
        &self,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        if !self.has_v5_mvp_schema() {
            return Ok(Vec::new());
        }
        self.storage.list_sequential_task_runs(mission_id, task_id)
    }

    pub(crate) fn ensure_project_execution_config_impl(
        &self,
        project: &ProjectRecord,
    ) -> AppResult<ProjectExecutionConfig> {
        if let Some(existing) = self
            .storage
            .get_project_execution_config(&project.project_id)?
        {
            return Ok(existing);
        }
        let git_info = self
            .inspect_project_git_or_non_git(&project.root_path)
            .unwrap_or_else(|_| GitRepoInfo {
                is_git_repo: false,
                canonical_root: project.root_path.clone(),
                current_branch: String::new(),
                head_sha: String::new(),
                is_dirty: false,
            });
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        self.storage
            .upsert_project_execution_config(&UpsertProjectExecutionConfigRow {
                project_id: project.project_id.clone(),
                is_active_selected: None,
                is_git_repo: git_info.is_git_repo,
                git_default_branch: if git_info.current_branch.is_empty() {
                    None
                } else {
                    Some(git_info.current_branch)
                },
                agent_executable: None,
                agent_args_json: "[]".to_string(),
                agent_timeout_secs: 300,
                test_executable: None,
                test_args_json: "[]".to_string(),
                test_timeout_secs: 300,
                allow_self_approval: false,
                updated_at: now_utc,
            })
    }

    pub(crate) fn onboard_project_harness_impl(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessOnboardingReport> {
        let project = self.require_active_available_project(project_id, "onboard harness")?;
        let git_repo = self.inspect_project_git_or_non_git(&project.root_path)?;

        let (action, created_files) = self.fs.write_bootstrap_harness_files(
            &project.root_path,
            &project.name,
            &project.adapter_profile,
        )?;

        let existing = self.ensure_project_execution_config_impl(&project)?;
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let _ = self
            .storage
            .upsert_project_execution_config(&UpsertProjectExecutionConfigRow {
                project_id: project.project_id.clone(),
                is_active_selected: Some(existing.is_active_selected),
                is_git_repo: git_repo.is_git_repo,
                git_default_branch: if git_repo.current_branch.is_empty() {
                    existing.git_default_branch.clone()
                } else {
                    Some(git_repo.current_branch.clone())
                },
                agent_executable: existing.agent_executable,
                agent_args_json: serde_json::to_string(&existing.agent_args)
                    .unwrap_or_else(|_| "[]".to_string()),
                agent_timeout_secs: existing.agent_timeout_secs,
                test_executable: existing.test_executable,
                test_args_json: serde_json::to_string(&existing.test_args)
                    .unwrap_or_else(|_| "[]".to_string()),
                test_timeout_secs: existing.test_timeout_secs,
                allow_self_approval: existing.allow_self_approval,
                updated_at: now_utc,
            })?;

        let scan = self.scan_project_harness(ctx, project_id)?;
        let validation = self.validate_harness(ctx, project_id)?;
        let refreshed_project = self.require_project(project_id)?;
        let baseline_snapshot_id = refreshed_project.last_snapshot_id.clone();

        self.record_audit(
            ctx,
            Some(project_id),
            "project.harness_onboard",
            project_id.as_str(),
            if validation.status == ValidationStatus::Fail {
                "WARN"
            } else {
                "ALLOW"
            },
            action.as_str(),
            &format!(
                "created={} snapshot={}",
                created_files.len(),
                baseline_snapshot_id.as_ref().map_or("none", |s| s.as_str())
            ),
        );
        self.emit_event(
            ctx,
            Some(project_id),
            "Harness",
            "HarnessOnboarded",
            project_id.as_str(),
            &json!({
                "project_id": project_id,
                "action": action,
                "created_files": created_files,
                "validation_status": validation.status,
                "snapshot_id": baseline_snapshot_id,
                "is_git_repo": git_repo.is_git_repo,
            }),
        );

        Ok(HarnessOnboardingReport {
            project: refreshed_project,
            git_repo,
            action,
            created_files,
            scan,
            validation,
            baseline_snapshot_id,
        })
    }

    pub(crate) fn select_active_project_impl(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        let project = self.require_project(project_id)?;
        let _ = self.ensure_project_execution_config_impl(&project)?;
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let cfg = self
            .storage
            .set_active_selected_project(project_id, &now_utc)?;
        self.record_audit(
            ctx,
            Some(project_id),
            "project.select_active",
            project_id.as_str(),
            "ALLOW",
            "Selected",
            &project.canonical_root_key,
        );
        self.emit_event(
            ctx,
            Some(project_id),
            "System",
            "ActiveProjectSelected",
            project_id.as_str(),
            &json!({ "project_id": project_id }),
        );
        Ok(cfg)
    }

    pub(crate) fn get_active_project_impl(
        &self,
        _ctx: &RequestContext,
    ) -> AppResult<Option<ProjectRecord>> {
        let Some(pid) = self.storage.get_active_selected_project_id()? else {
            return Ok(None);
        };
        Ok(Some(self.require_project(&pid)?))
    }

    pub(crate) fn get_project_execution_config_impl(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        let project = self.require_project(project_id)?;
        self.ensure_project_execution_config_impl(&project)
    }

    pub(crate) fn update_project_execution_config_impl(
        &self,
        ctx: &RequestContext,
        req: UpdateProjectExecutionConfigInput,
    ) -> AppResult<ProjectExecutionConfig> {
        let project = self.require_project(&req.project_id)?;
        let cur = self.ensure_project_execution_config_impl(&project)?;
        let git_repo = self
            .inspect_project_git_or_non_git(&project.root_path)
            .unwrap_or_else(|_| GitRepoInfo {
                is_git_repo: cur.is_git_repo,
                canonical_root: project.root_path.clone(),
                current_branch: cur.git_default_branch.clone().unwrap_or_default(),
                head_sha: String::new(),
                is_dirty: false,
            });

        let agent_executable = match req.agent_executable {
            Some(s) => {
                let t = s.trim().to_string();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            }
            None => cur.agent_executable,
        };
        let test_executable = match req.test_executable {
            Some(s) => {
                let t = s.trim().to_string();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            }
            None => cur.test_executable,
        };
        let agent_args = req.agent_args.unwrap_or(cur.agent_args);
        let test_args = req.test_args.unwrap_or(cur.test_args);
        let agent_timeout_secs = req
            .agent_timeout_secs
            .unwrap_or(cur.agent_timeout_secs)
            .max(1);
        let test_timeout_secs = req
            .test_timeout_secs
            .unwrap_or(cur.test_timeout_secs)
            .max(1);
        let allow_self_approval = req.allow_self_approval.unwrap_or(cur.allow_self_approval);
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();

        let updated =
            self.storage
                .upsert_project_execution_config(&UpsertProjectExecutionConfigRow {
                    project_id: project.project_id.clone(),
                    is_active_selected: Some(cur.is_active_selected),
                    is_git_repo: git_repo.is_git_repo,
                    git_default_branch: if git_repo.current_branch.is_empty() {
                        cur.git_default_branch
                    } else {
                        Some(git_repo.current_branch)
                    },
                    agent_executable,
                    agent_args_json: serde_json::to_string(&agent_args)
                        .unwrap_or_else(|_| "[]".to_string()),
                    agent_timeout_secs,
                    test_executable,
                    test_args_json: serde_json::to_string(&test_args)
                        .unwrap_or_else(|_| "[]".to_string()),
                    test_timeout_secs,
                    allow_self_approval,
                    updated_at: now_utc,
                })?;

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "project.exec_config.update",
            project.project_id.as_str(),
            "ALLOW",
            "Updated",
            &format!(
                "agent={} test={}",
                updated.agent_executable.as_deref().unwrap_or("<none>"),
                updated.test_executable.as_deref().unwrap_or("<none>")
            ),
        );
        Ok(updated)
    }

    fn require_human_decider(
        actor: &ActorRef,
        _requested_by: &str,
        _allow_self_approval: bool,
    ) -> AppResult<String> {
        match actor {
            // Human operators (CLI/Desktop) are authorized deciders; automated/system actors are blocked below.
            ActorRef::CliUser | ActorRef::GuiUser => Ok(Self::actor_label(actor)),
            ActorRef::SystemRecovery => Err(AppError::PolicyViolation {
                rule: "SELF_OR_SYSTEM_APPROVAL_FORBIDDEN".to_string(),
                message: "automated or system actors cannot approve source execution or commits"
                    .to_string(),
            }),
        }
    }

    pub(crate) fn verify_source_approval_live_binding(
        &self,
        approval: &SourceApprovalRecord,
    ) -> AppResult<()> {
        if approval.status != ApprovalRequestStatus::Approved {
            return Err(AppError::ApprovalError {
                message: format!(
                    "source approval '{}' status is {:?}, expected Approved",
                    approval.approval_id, approval.status
                ),
            });
        }
        let expires = UtcTimestamp::parse_rfc3339(&approval.expires_at)?;
        if UtcTimestamp::now() > expires {
            return Err(AppError::ApprovalError {
                message: format!("source approval '{}' has expired", approval.approval_id),
            });
        }
        let project =
            self.require_active_available_project(&approval.project_id, "verify approval")?;
        if project.root_path != approval.canonical_project_root {
            return Err(AppError::Conflict {
                kind: "APPROVAL_DRIFT_DETECTED".to_string(),
                message: format!(
                    "project root changed since approval '{}' (expected {}, found {})",
                    approval.approval_id, approval.canonical_project_root, project.root_path
                ),
            });
        }
        let git_info = self.inspect_project_git_or_non_git(&project.root_path)?;
        let current_head = if git_info.is_git_repo {
            git_info.head_sha
        } else {
            "NON_GIT".to_string()
        };
        if current_head != approval.base_git_head {
            return Err(AppError::Conflict {
                kind: "APPROVAL_DRIFT_DETECTED".to_string(),
                message: format!(
                    "Git HEAD changed since approval '{}' (expected {}, found {})",
                    approval.approval_id, approval.base_git_head, current_head
                ),
            });
        }
        if approval.approval_kind == SourceApprovalKind::GitCommit {
            let git = self.require_git_port()?;
            let status = git.status(&project.project_id, &project.root_path)?;
            let mut live_staged: Vec<String> = status
                .entries
                .into_iter()
                .filter(|e| e.staged)
                .map(|e| e.path)
                .collect();
            live_staged.sort();
            let mut expected_files = approval.selected_files.clone();
            expected_files.sort();
            if live_staged != expected_files {
                return Err(AppError::Conflict {
                    kind: "STAGED_FILES_DRIFT_DETECTED".to_string(),
                    message: format!(
                        "staged file set drifted after commit approval '{}' (expected {:?}, found {:?})",
                        approval.approval_id, expected_files, live_staged
                    ),
                });
            }
            let diff = git.diff(
                &project.project_id,
                &project.root_path,
                true,
                &approval.selected_files,
            )?;
            if diff.diff_digest != approval.diff_or_op_digest {
                return Err(AppError::Conflict {
                    kind: "STAGED_DIFF_DRIFT_DETECTED".to_string(),
                    message: format!(
                        "staged diff digest drifted after commit approval '{}' (expected {}, found {})",
                        approval.approval_id, approval.diff_or_op_digest, diff.diff_digest
                    ),
                });
            }
        }
        Ok(())
    }

    pub(crate) fn list_source_approvals_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        self.storage.list_source_approvals(project_id, mission_id)
    }

    pub(crate) fn get_source_approval_impl(
        &self,
        _ctx: &RequestContext,
        approval_id: &str,
    ) -> AppResult<SourceApprovalRecord> {
        self.storage
            .get_source_approval(approval_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "SourceApproval".to_string(),
                id: approval_id.to_string(),
            })
    }

    pub(crate) fn approve_source_operation_impl(
        &self,
        ctx: &RequestContext,
        req: ApproveSourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        let approval = self.get_source_approval_impl(ctx, &req.approval_id)?;
        let project =
            self.require_active_available_project(&approval.project_id, "approve operation")?;
        let cfg = self.ensure_project_execution_config_impl(&project)?;
        let decider = Self::require_human_decider(
            &ctx.actor,
            &approval.requested_by,
            cfg.allow_self_approval,
        )?;
        if approval.status != ApprovalRequestStatus::Pending {
            return Err(AppError::Conflict {
                kind: "SOURCE_APPROVAL_NOT_PENDING".to_string(),
                message: format!(
                    "source approval '{}' is already {:?}",
                    approval.approval_id, approval.status
                ),
            });
        }
        let expires = UtcTimestamp::parse_rfc3339(&approval.expires_at)?;
        if UtcTimestamp::now() > expires {
            return Err(AppError::ApprovalError {
                message: format!(
                    "source approval '{}' expired before decision",
                    approval.approval_id
                ),
            });
        }
        if req.expected_digest.trim() != approval.diff_or_op_digest {
            return Err(AppError::Conflict {
                kind: "APPROVAL_DIGEST_MISMATCH".to_string(),
                message: format!(
                    "expected digest '{}' does not match bound digest '{}'",
                    req.expected_digest.trim(),
                    approval.diff_or_op_digest
                ),
            });
        }

        // Check live root & HEAD (plus live staged diff for GitCommit) before granting approval.
        let synthetic_approved = SourceApprovalRecord {
            status: ApprovalRequestStatus::Approved,
            ..approval.clone()
        };
        self.verify_source_approval_live_binding(&synthetic_approved)?;

        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let updated = self.storage.decide_source_approval(
            &approval.approval_id,
            ApprovalRequestStatus::Approved,
            &decider,
            req.rationale.trim(),
            &now_utc,
        )?;

        if updated.approval_kind == SourceApprovalKind::TaskExecution {
            if let Some(ref exec_id) = updated.exec_id {
                if let Some(seq_run) = self.storage.get_sequential_task_run(exec_id)? {
                    if seq_run.status == SequentialTaskRunStatus::WaitingApproval {
                        let _ =
                            self.storage
                                .update_sequential_task_run(&SequentialTaskRunPatch {
                                    exec_id: exec_id.clone(),
                                    status: SequentialTaskRunStatus::Approved,
                                    is_active: Some(true),
                                    approval_id: None,
                                    commit_approval_id: None,
                                    agent_exec_id: None,
                                    test_exec_id: None,
                                    post_agent_validation_status: None,
                                    post_agent_validation_digest: None,
                                    commit_sha: None,
                                    error_code: None,
                                    error_message: None,
                                    finished_at: None,
                                    now_utc: now_utc.clone(),
                                })?;
                    }
                }
            }
        }

        self.record_audit(
            ctx,
            Some(&updated.project_id),
            "source_approval.grant",
            &updated.approval_id,
            "ALLOW",
            "Approved",
            updated.approval_kind.as_str(),
        );
        self.emit_event(
            ctx,
            Some(&updated.project_id),
            "Approval",
            "SourceOperationApproved",
            &updated.approval_id,
            &json!({
                "approval_id": updated.approval_id,
                "kind": updated.approval_kind,
                "digest": updated.diff_or_op_digest,
                "exec_id": updated.exec_id,
            }),
        );
        Ok(updated)
    }

    pub(crate) fn deny_source_operation_impl(
        &self,
        ctx: &RequestContext,
        req: DenySourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        let approval = self.get_source_approval_impl(ctx, &req.approval_id)?;
        let project = self.require_project(&approval.project_id)?;
        let cfg = self.ensure_project_execution_config_impl(&project)?;
        let decider = Self::require_human_decider(
            &ctx.actor,
            &approval.requested_by,
            cfg.allow_self_approval,
        )?;
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let updated = self.storage.decide_source_approval(
            &approval.approval_id,
            ApprovalRequestStatus::Rejected,
            &decider,
            req.rationale.trim(),
            &now_utc,
        )?;

        if updated.approval_kind == SourceApprovalKind::TaskExecution {
            if let Some(ref exec_id) = updated.exec_id {
                if let Some(seq_run) = self.storage.get_sequential_task_run(exec_id)? {
                    if !seq_run.status.is_terminal() {
                        let _ =
                            self.storage
                                .update_sequential_task_run(&SequentialTaskRunPatch {
                                    exec_id: exec_id.clone(),
                                    status: SequentialTaskRunStatus::Cancelled,
                                    is_active: Some(false),
                                    approval_id: None,
                                    commit_approval_id: None,
                                    agent_exec_id: None,
                                    test_exec_id: None,
                                    post_agent_validation_status: None,
                                    post_agent_validation_digest: None,
                                    commit_sha: None,
                                    error_code: Some(Some("APPROVAL_DENIED".to_string())),
                                    error_message: Some(Some(req.rationale.trim().to_string())),
                                    finished_at: Some(Some(now_utc.clone())),
                                    now_utc: now_utc.clone(),
                                })?;
                    }
                }
            }
            if let Some(ref task_id) = updated.task_id {
                if let Ok(task) = self.require_task(task_id) {
                    if !task.status.is_terminal() {
                        let _ = self.transition_task_status(
                            &task,
                            TaskStatus::Cancelled,
                            TaskStatePatch {
                                task_id: task.task_id.clone(),
                                status: TaskStatus::Cancelled,
                                attempt_count: None,
                                latest_run_id: None,
                                latest_evaluation_id: None,
                                latest_validation_report_id: None,
                                blocked_reason: Some(Some(
                                    "Approval denied by operator".to_string(),
                                )),
                                last_error_code: Some(Some("APPROVAL_DENIED".to_string())),
                                last_error_message: Some(Some(req.rationale.trim().to_string())),
                                now_utc: now_utc.clone(),
                            },
                        );
                    }
                }
            }
        }

        self.record_audit(
            ctx,
            Some(&updated.project_id),
            "source_approval.deny",
            &updated.approval_id,
            "DENY",
            "Rejected",
            updated.approval_kind.as_str(),
        );
        self.emit_event(
            ctx,
            Some(&updated.project_id),
            "Approval",
            "SourceOperationDenied",
            &updated.approval_id,
            &json!({
                "approval_id": updated.approval_id,
                "kind": updated.approval_kind,
                "exec_id": updated.exec_id,
            }),
        );
        Ok(updated)
    }

    pub(crate) fn list_sequential_task_runs_impl(
        &self,
        _ctx: &RequestContext,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        self.storage.list_sequential_task_runs(mission_id, task_id)
    }

    pub(crate) fn get_sequential_task_run_impl(
        &self,
        _ctx: &RequestContext,
        exec_id: &SequentialExecId,
    ) -> AppResult<SequentialTaskRunRecord> {
        self.storage
            .get_sequential_task_run(exec_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "SequentialTaskRun".to_string(),
                id: exec_id.to_string(),
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_supervised_process_internal(
        &self,
        ctx: &RequestContext,
        project: &ProjectRecord,
        kind: ProcessExecutionKind,
        spec: ProcessRunSpec,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
        exec_id: Option<&SequentialExecId>,
        job_id: Option<&AsyncJobId>,
        cancel: Arc<AtomicBool>,
        on_output: Option<ProcessOutputCallback>,
    ) -> AppResult<ProcessExecutionRecord> {
        let executor = self.require_process_executor()?;
        let _agent_guard = if kind == ProcessExecutionKind::Agent {
            Some(AgentActiveGuard::try_acquire(&self.active_agent_exec)?)
        } else {
            None
        };

        let proc_id = ProcessExecutionId::new();
        let started_at = UtcTimestamp::now().to_rfc3339_utc();
        let args_json = serde_json::to_string(&spec.args).unwrap_or_else(|_| "[]".to_string());
        let _ = self
            .storage
            .insert_process_execution(&NewProcessExecutionRow {
                proc_id: proc_id.clone(),
                project_id: project.project_id.clone(),
                mission_id: mission_id.cloned(),
                task_id: task_id.cloned(),
                exec_id: exec_id.cloned(),
                job_id: job_id.cloned(),
                kind,
                executable: spec.executable.clone(),
                args_json,
                working_dir: spec.working_dir.clone(),
                started_at: started_at.clone(),
            })?;

        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Loop",
            "ProcessExecutionStarted",
            proc_id.as_str(),
            &json!({
                "proc_id": proc_id,
                "kind": kind,
                "executable": spec.executable,
                "mission_id": mission_id,
                "task_id": task_id,
                "exec_id": exec_id,
            }),
        );

        let outcome_res = executor.run_process(&spec, cancel, on_output);
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let updated = match outcome_res {
            Ok(outcome) => self
                .storage
                .update_process_execution(&ProcessExecutionPatch {
                    proc_id: proc_id.clone(),
                    status: outcome.status,
                    exit_code: Some(outcome.exit_code),
                    stdout_redacted: outcome.stdout_redacted,
                    stderr_redacted: outcome.stderr_redacted,
                    output_truncated: outcome.output_truncated,
                    failure_reason: Some(outcome.failure_reason),
                    finished_at: Some(outcome.finished_at),
                    duration_ms: Some(outcome.duration_ms),
                    now_utc,
                })?,
            Err(err) => {
                let reason = err.to_string();
                let _ = self
                    .storage
                    .update_process_execution(&ProcessExecutionPatch {
                        proc_id: proc_id.clone(),
                        status: ProcessExecutionStatus::Failed,
                        exit_code: Some(None),
                        stdout_redacted: String::new(),
                        stderr_redacted: String::new(),
                        output_truncated: false,
                        failure_reason: Some(Some(reason.clone())),
                        finished_at: Some(now_utc.clone()),
                        duration_ms: Some(0),
                        now_utc,
                    })?;
                return Err(err);
            }
        };

        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Loop",
            "ProcessExecutionFinished",
            updated.proc_id.as_str(),
            &json!({
                "proc_id": updated.proc_id,
                "kind": updated.kind,
                "status": updated.status,
                "exit_code": updated.exit_code,
                "duration_ms": updated.duration_ms,
            }),
        );
        self.record_audit(
            ctx,
            Some(&project.project_id),
            if kind == ProcessExecutionKind::Agent {
                "process.agent"
            } else {
                "process.test"
            },
            updated.proc_id.as_str(),
            if updated.status == ProcessExecutionStatus::Succeeded {
                "ALLOW"
            } else {
                "DENY"
            },
            updated.status.as_str(),
            updated.failure_reason.as_deref().unwrap_or("completed"),
        );

        Ok(updated)
    }

    pub(crate) fn run_agent_process_impl(
        &self,
        ctx: &RequestContext,
        req: RunProcessRequest,
        cancel: Arc<AtomicBool>,
        on_output: Option<ProcessOutputCallback>,
    ) -> AppResult<ProcessExecutionRecord> {
        let project =
            self.require_active_available_project(&req.project_id, "run agent process")?;
        let cfg = self.ensure_project_execution_config_impl(&project)?;
        let approval_id = req
            .approval_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::ApprovalError {
                message:
                    "running local Agent process requires an explicit approved source approval_id"
                        .to_string(),
            })?;
        let approval = self.get_source_approval_impl(ctx, approval_id)?;
        if approval.approval_kind != SourceApprovalKind::TaskExecution
            || approval.project_id != project.project_id
        {
            return Err(AppError::ApprovalError {
                message: format!(
                    "approval '{approval_id}' does not authorize TaskExecution for project {}",
                    project.project_id
                ),
            });
        }
        self.verify_source_approval_live_binding(&approval)?;

        let executable = cfg
            .agent_executable
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Configuration {
                message: format!(
                    "AGENT_NOT_CONFIGURED: project {} has no configured agent_executable",
                    project.project_id
                ),
            })?;
        let mut args = cfg.agent_args.clone();
        args.extend(req.prompt_or_extra_args.clone());
        let mut extra_env = BTreeMap::new();
        extra_env.insert(
            "GANTRY_PROJECT_ID".to_string(),
            project.project_id.to_string(),
        );
        if let Some(ref m) = req.mission_id {
            extra_env.insert("GANTRY_MISSION_ID".to_string(), m.to_string());
        }
        if let Some(ref t) = req.task_id {
            extra_env.insert("GANTRY_TASK_ID".to_string(), t.to_string());
        }
        if let Some(ref e) = req.exec_id {
            extra_env.insert("GANTRY_EXEC_ID".to_string(), e.to_string());
        }
        let spec = ProcessRunSpec {
            executable,
            args,
            working_dir: project.root_path.clone(),
            timeout_secs: cfg.agent_timeout_secs,
            extra_env,
        };
        self.execute_supervised_process_internal(
            ctx,
            &project,
            ProcessExecutionKind::Agent,
            spec,
            req.mission_id.as_ref(),
            req.task_id.as_ref(),
            req.exec_id.as_ref(),
            req.job_id.as_ref(),
            cancel,
            on_output,
        )
    }

    pub(crate) fn run_test_command_impl(
        &self,
        ctx: &RequestContext,
        req: RunProcessRequest,
        cancel: Arc<AtomicBool>,
        on_output: Option<ProcessOutputCallback>,
    ) -> AppResult<ProcessExecutionRecord> {
        let project = self.require_active_available_project(&req.project_id, "run test command")?;
        let cfg = self.ensure_project_execution_config_impl(&project)?;
        if let Some(ref exec_id) = req.exec_id {
            let seq = self.get_sequential_task_run_impl(ctx, exec_id)?;
            if let Some(ref appr_id) = seq.approval_id {
                let approval = self.get_source_approval_impl(ctx, appr_id)?;
                if approval.status != ApprovalRequestStatus::Approved {
                    return Err(AppError::ApprovalError {
                        message: format!(
                            "sequential run '{}' lacks approved execution gate",
                            exec_id
                        ),
                    });
                }
            }
        } else if let Some(ref appr_id) = req.approval_id {
            let approval = self.get_source_approval_impl(ctx, appr_id)?;
            self.verify_source_approval_live_binding(&approval)?;
        }

        let executable = cfg
            .test_executable
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Configuration {
                message: format!(
                    "TEST_COMMAND_NOT_CONFIGURED: project {} has no configured test_executable",
                    project.project_id
                ),
            })?;
        let mut args = cfg.test_args.clone();
        args.extend(req.prompt_or_extra_args.clone());
        let mut extra_env = BTreeMap::new();
        extra_env.insert(
            "GANTRY_PROJECT_ID".to_string(),
            project.project_id.to_string(),
        );
        if let Some(ref m) = req.mission_id {
            extra_env.insert("GANTRY_MISSION_ID".to_string(), m.to_string());
        }
        if let Some(ref t) = req.task_id {
            extra_env.insert("GANTRY_TASK_ID".to_string(), t.to_string());
        }
        let spec = ProcessRunSpec {
            executable,
            args,
            working_dir: project.root_path.clone(),
            timeout_secs: cfg.test_timeout_secs,
            extra_env,
        };
        self.execute_supervised_process_internal(
            ctx,
            &project,
            ProcessExecutionKind::Test,
            spec,
            req.mission_id.as_ref(),
            req.task_id.as_ref(),
            req.exec_id.as_ref(),
            req.job_id.as_ref(),
            cancel,
            on_output,
        )
    }

    pub(crate) fn list_process_executions_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        self.storage
            .list_process_executions(project_id, mission_id, task_id)
    }

    pub(crate) fn get_process_execution_impl(
        &self,
        _ctx: &RequestContext,
        proc_id: &ProcessExecutionId,
    ) -> AppResult<ProcessExecutionRecord> {
        self.storage
            .get_process_execution(proc_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ProcessExecution".to_string(),
                id: proc_id.to_string(),
            })
    }

    pub(crate) fn git_inspect_repo_impl(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<GitRepoInfo> {
        let project = self.require_active_available_project(project_id, "inspect git repo")?;
        self.require_git_port()?.inspect_repo(&project.root_path)
    }

    pub(crate) fn git_status_impl(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<GitStatusReport> {
        let project = self.require_active_available_project(project_id, "git status")?;
        self.require_git_port()?
            .status(&project.project_id, &project.root_path)
    }

    pub(crate) fn git_diff_impl(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
        staged: bool,
        files: Vec<String>,
    ) -> AppResult<GitDiffReport> {
        let project = self.require_active_available_project(project_id, "git diff")?;
        self.require_git_port()?
            .diff(&project.project_id, &project.root_path, staged, &files)
    }

    pub(crate) fn git_stage_files_impl(
        &self,
        ctx: &RequestContext,
        req: GitStageFilesInput,
    ) -> AppResult<(GitStatusReport, GitDiffReport)> {
        let project = self.require_active_available_project(&req.project_id, "git stage")?;
        let (status, diff) = self.require_git_port()?.stage_files(
            &project.project_id,
            &project.root_path,
            &req.files,
        )?;
        self.record_audit(
            ctx,
            Some(&project.project_id),
            "git.stage",
            project.project_id.as_str(),
            "ALLOW",
            "Staged",
            &format!(
                "files={:?} digest={}",
                diff.selected_files, diff.diff_digest
            ),
        );
        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Harness",
            "GitFilesStaged",
            project.project_id.as_str(),
            &json!({
                "project_id": project.project_id,
                "files": diff.selected_files,
                "staged_diff_digest": diff.diff_digest,
            }),
        );
        Ok((status, diff))
    }

    pub(crate) fn request_git_commit_approval_impl(
        &self,
        ctx: &RequestContext,
        req: RequestGitCommitApprovalInput,
    ) -> AppResult<SourceApprovalRecord> {
        if req.commit_message.trim().is_empty() {
            return Err(AppError::ValidationFailed {
                message: "commit_message must not be empty".to_string(),
                diagnostics: vec![],
            });
        }
        let project =
            self.require_active_available_project(&req.project_id, "request commit approval")?;
        let git = self.require_git_port()?;
        let status = git.status(&project.project_id, &project.root_path)?;
        let mut live_staged: Vec<String> = status
            .entries
            .into_iter()
            .filter(|e| e.staged)
            .map(|e| e.path)
            .collect();
        live_staged.sort();
        if live_staged.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "no files are currently staged in Git index; stage explicit files first"
                    .to_string(),
                diagnostics: vec![],
            });
        }
        let mut expected = req
            .selected_files
            .iter()
            .map(|s| s.trim().replace('\\', "/"))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        expected.sort();
        if expected != live_staged {
            return Err(AppError::Conflict {
                kind: "STAGED_FILES_MISMATCH".to_string(),
                message: format!(
                    "selected commit files {:?} do not match currently staged files {:?}",
                    expected, live_staged
                ),
            });
        }

        let staged_diff = git.diff(&project.project_id, &project.root_path, true, &live_staged)?;
        let now = UtcTimestamp::now();
        let expires = UtcTimestamp::from_datetime(
            now.as_datetime() + Duration::minutes(SOURCE_APPROVAL_TTL_MINUTES),
        );
        let approval_id = format!(
            "sap_{}",
            ProcessExecutionId::new()
                .as_str()
                .trim_start_matches("prc_")
        );
        let rec = self.storage.insert_source_approval(&NewSourceApprovalRow {
            approval_id,
            project_id: project.project_id.clone(),
            mission_id: req.mission_id,
            task_id: req.task_id,
            exec_id: req.exec_id,
            approval_kind: SourceApprovalKind::GitCommit,
            canonical_project_root: project.root_path.clone(),
            base_git_head: status.repo.head_sha,
            selected_files_json: serde_json::to_string(&live_staged)
                .unwrap_or_else(|_| "[]".to_string()),
            diff_or_op_digest: staged_diff.diff_digest.clone(),
            summary: format!("Git commit: {}", req.commit_message.trim()),
            requested_by: Self::actor_label(&ctx.actor),
            expires_at: expires.to_rfc3339_utc(),
            created_at: now.to_rfc3339_utc(),
        })?;

        if let Some(ref eid) = rec.exec_id {
            if let Some(seq_run) = self.storage.get_sequential_task_run(eid)? {
                let _ = self
                    .storage
                    .update_sequential_task_run(&SequentialTaskRunPatch {
                        exec_id: eid.clone(),
                        status: seq_run.status,
                        is_active: Some(seq_run.is_active),
                        approval_id: None,
                        commit_approval_id: Some(Some(rec.approval_id.clone())),
                        agent_exec_id: None,
                        test_exec_id: None,
                        post_agent_validation_status: None,
                        post_agent_validation_digest: None,
                        commit_sha: None,
                        error_code: None,
                        error_message: None,
                        finished_at: None,
                        now_utc: now.to_rfc3339_utc(),
                    })?;
            }
        }

        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Approval",
            "GitCommitApprovalRequested",
            &rec.approval_id,
            &json!({
                "approval_id": rec.approval_id,
                "files": rec.selected_files,
                "digest": rec.diff_or_op_digest,
            }),
        );
        Ok(rec)
    }

    pub(crate) fn execute_approved_git_commit_impl(
        &self,
        ctx: &RequestContext,
        req: ExecuteApprovedGitCommitInput,
    ) -> AppResult<GitCommitRecord> {
        let msg = req.commit_message.trim();
        if msg.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "commit_message must not be empty".to_string(),
                diagnostics: vec![],
            });
        }
        let approval = self.get_source_approval_impl(ctx, &req.approval_id)?;
        if approval.approval_kind != SourceApprovalKind::GitCommit
            || approval.project_id != req.project_id
        {
            return Err(AppError::ApprovalError {
                message: format!(
                    "approval '{}' is not a valid GitCommit approval for project {}",
                    req.approval_id, req.project_id
                ),
            });
        }
        self.verify_source_approval_live_binding(&approval)?;

        let project = self.require_active_available_project(&req.project_id, "git commit")?;
        let (branch_name, commit_sha) = self
            .require_git_port()?
            .commit_staged(&project.root_path, msg)?;
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let rec = self.storage.insert_git_commit_record(&NewGitCommitRow {
            commit_record_id: GitCommitRecordId::new(),
            project_id: project.project_id.clone(),
            mission_id: approval.mission_id.clone(),
            task_id: approval.task_id.clone(),
            exec_id: approval.exec_id.clone(),
            approval_id: approval.approval_id.clone(),
            branch_name,
            base_head_sha: approval.base_git_head.clone(),
            commit_sha: commit_sha.clone(),
            commit_message: msg.to_string(),
            staged_files_json: serde_json::to_string(&approval.selected_files)
                .unwrap_or_else(|_| "[]".to_string()),
            staged_diff_digest: approval.diff_or_op_digest.clone(),
            created_by: Self::actor_label(&ctx.actor),
            created_at: now_utc.clone(),
        })?;

        if let Some(ref eid) = approval.exec_id {
            if let Some(seq_run) = self.storage.get_sequential_task_run(eid)? {
                let _ = self
                    .storage
                    .update_sequential_task_run(&SequentialTaskRunPatch {
                        exec_id: eid.clone(),
                        status: seq_run.status,
                        is_active: Some(seq_run.is_active),
                        approval_id: None,
                        commit_approval_id: Some(Some(approval.approval_id.clone())),
                        agent_exec_id: None,
                        test_exec_id: None,
                        post_agent_validation_status: None,
                        post_agent_validation_digest: None,
                        commit_sha: Some(Some(commit_sha.clone())),
                        error_code: None,
                        error_message: None,
                        finished_at: None,
                        now_utc: now_utc.clone(),
                    })?;
            }
        }

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "git.commit",
            rec.commit_record_id.as_str(),
            "ALLOW",
            "Committed",
            &format!("sha={} approval={}", rec.commit_sha, rec.approval_id),
        );
        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Harness",
            "GitCommitCreated",
            rec.commit_record_id.as_str(),
            &json!({
                "commit_record_id": rec.commit_record_id,
                "commit_sha": rec.commit_sha,
                "branch": rec.branch_name,
                "approval_id": rec.approval_id,
            }),
        );
        Ok(rec)
    }

    pub(crate) fn list_git_commits_impl(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GitCommitRecord>> {
        self.storage.list_git_commit_records(project_id)
    }

    pub(crate) fn prepare_sequential_task_approval(
        &self,
        ctx: &RequestContext,
        mission: &mut MissionSummary,
        task: &TaskRecord,
        attempt_no: u32,
    ) -> AppResult<SequentialTaskRunRecord> {
        let project =
            self.require_active_available_project(&mission.project_id, "prepare sequential task")?;
        let _ = self.require_process_executor()?;
        let cfg = self.ensure_project_execution_config_impl(&project)?;
        let _agent_exe = cfg
            .agent_executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::Configuration {
                message: format!(
                    "Project {} must configure agent_executable before running sequential Task '{}'",
                    project.project_id, task.title
                ),
            })?;
        let _test_exe = cfg
            .test_executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::Configuration {
                message: format!(
                    "Project {} must configure test_executable before running sequential Task '{}'",
                    project.project_id, task.title
                ),
            })?;
        let git_repo = self.inspect_project_git_or_non_git(&project.root_path)?;
        let base_git_head = if git_repo.is_git_repo {
            git_repo.head_sha
        } else {
            "NON_GIT".to_string()
        };

        let digest_input = serde_json::json!({
            "project_id": project.project_id.as_str(),
            "root_path": project.root_path,
            "base_git_head": base_git_head,
            "mission_id": mission.mission_id.as_str(),
            "task_id": task.task_id.as_str(),
            "attempt_no": attempt_no,
            "agent_executable": cfg.agent_executable,
            "agent_args": cfg.agent_args,
            "test_executable": cfg.test_executable,
            "test_args": cfg.test_args,
        });
        let diff_or_op_digest = format!(
            "sha256:{}",
            sha256_bytes(digest_input.to_string().as_bytes())
        );

        let now = UtcTimestamp::now();
        let expires = UtcTimestamp::from_datetime(
            now.as_datetime() + Duration::minutes(SOURCE_APPROVAL_TTL_MINUTES),
        );
        let exec_id = SequentialExecId::new();
        let approval_id = format!(
            "sap_{}",
            ProcessExecutionId::new()
                .as_str()
                .trim_start_matches("prc_")
        );

        let _ = self.storage.insert_source_approval(&NewSourceApprovalRow {
            approval_id: approval_id.clone(),
            project_id: project.project_id.clone(),
            mission_id: Some(mission.mission_id.clone()),
            task_id: Some(task.task_id.clone()),
            exec_id: Some(exec_id.clone()),
            approval_kind: SourceApprovalKind::TaskExecution,
            canonical_project_root: project.root_path.clone(),
            base_git_head: base_git_head.clone(),
            selected_files_json: "[]".to_string(),
            diff_or_op_digest: diff_or_op_digest.clone(),
            summary: format!(
                "Execute Task #{} '{}': {}",
                task.seq_no, task.title, task.acceptance_criteria
            ),
            requested_by: Self::actor_label(&ctx.actor),
            expires_at: expires.to_rfc3339_utc(),
            created_at: now.to_rfc3339_utc(),
        })?;

        let seq_run = self
            .storage
            .insert_sequential_task_run(&NewSequentialTaskRunRow {
                exec_id: exec_id.clone(),
                mission_id: mission.mission_id.clone(),
                task_id: task.task_id.clone(),
                project_id: project.project_id.clone(),
                attempt_no,
                status: SequentialTaskRunStatus::WaitingApproval,
                base_git_head,
                approval_id: Some(approval_id.clone()),
                started_at: now.to_rfc3339_utc(),
            })?;

        let mut task_cur = task.clone();
        if task_cur.status == TaskStatus::Pending || task_cur.status == TaskStatus::Retrying {
            task_cur = self.transition_task_status(
                &task_cur,
                TaskStatus::Queued,
                TaskStatePatch {
                    task_id: task_cur.task_id.clone(),
                    status: TaskStatus::Queued,
                    attempt_count: Some(attempt_no),
                    latest_run_id: None,
                    latest_evaluation_id: None,
                    latest_validation_report_id: None,
                    blocked_reason: Some(None),
                    last_error_code: Some(None),
                    last_error_message: Some(None),
                    now_utc: now.to_rfc3339_utc(),
                },
            )?;
        }
        let reason = format!(
            "Task '{}' requires explicit source approval '{}' before Agent execution",
            task_cur.task_id, approval_id
        );
        let _ = self.transition_task_status(
            &task_cur,
            TaskStatus::Blocked,
            TaskStatePatch {
                task_id: task_cur.task_id.clone(),
                status: TaskStatus::Blocked,
                attempt_count: Some(attempt_no),
                latest_run_id: None,
                latest_evaluation_id: None,
                latest_validation_report_id: None,
                blocked_reason: Some(Some(reason.clone())),
                last_error_code: None,
                last_error_message: None,
                now_utc: now.to_rfc3339_utc(),
            },
        )?;
        *mission = self.transition_mission_status(
            ctx,
            mission,
            MissionStatus::Blocked,
            Some(&reason),
            MissionStatePatch {
                mission_id: mission.mission_id.clone(),
                expected_version: Some(mission.version),
                status: MissionStatus::Blocked,
                plan_hash: None,
                plan_frozen_at: None,
                retries_used: None,
                active_task_id: Some(Some(task_cur.task_id.clone())),
                pause_requested: None,
                paused_from_status: None,
                blocked_reason: Some(Some(reason.clone())),
                last_error_code: Some(Some("WAITING_TASK_APPROVAL".to_string())),
                last_error_message: None,
                fencing_token: None,
                started_at: None,
                completed_at: None,
                now_utc: now.to_rfc3339_utc(),
            },
        )?;

        self.emit_loop_event(
            ctx,
            &project.project_id,
            "SequentialTaskWaitingApproval",
            seq_run.exec_id.as_str(),
            &json!({
                "mission_id": mission.mission_id,
                "task_id": task.task_id,
                "exec_id": seq_run.exec_id,
                "approval_id": approval_id,
                "digest": diff_or_op_digest,
            }),
        );
        Ok(seq_run)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute_approved_sequential_run(
        &self,
        ctx: &RequestContext,
        mission: &mut MissionSummary,
        task: &TaskRecord,
        seq_run: SequentialTaskRunRecord,
        remaining_after_this: bool,
        cancel: Option<Arc<AtomicBool>>,
        on_output: Option<ProcessOutputCallback>,
    ) -> AppResult<bool> {
        let project =
            self.require_active_available_project(&mission.project_id, "execute sequential task")?;
        let cfg = self.ensure_project_execution_config_impl(&project)?;
        let approval_id = seq_run
            .approval_id
            .clone()
            .ok_or_else(|| AppError::ApprovalError {
                message: format!(
                    "sequential run '{}' has no bound TaskExecution approval",
                    seq_run.exec_id
                ),
            })?;
        let approval = self.get_source_approval_impl(ctx, &approval_id)?;
        if let Err(err) = self.verify_source_approval_live_binding(&approval) {
            let now_utc = UtcTimestamp::now().to_rfc3339_utc();
            let _ = self
                .storage
                .update_sequential_task_run(&SequentialTaskRunPatch {
                    exec_id: seq_run.exec_id.clone(),
                    status: SequentialTaskRunStatus::NeedsIntervention,
                    is_active: Some(false),
                    approval_id: None,
                    commit_approval_id: None,
                    agent_exec_id: None,
                    test_exec_id: None,
                    post_agent_validation_status: None,
                    post_agent_validation_digest: None,
                    commit_sha: None,
                    error_code: Some(Some("APPROVAL_DRIFT_DETECTED".to_string())),
                    error_message: Some(Some(err.to_string())),
                    finished_at: Some(Some(now_utc.clone())),
                    now_utc: now_utc.clone(),
                })?;
            self.record_seq_failure(
                ctx,
                mission,
                task,
                seq_run.attempt_no,
                "APPROVAL_DRIFT_DETECTED",
                &err.to_string(),
                false,
                None,
                None,
            )?;
            return Ok(false);
        }

        let agent_exe = cfg
            .agent_executable
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Configuration {
                message: format!(
                    "AGENT_NOT_CONFIGURED: configure agent_executable on project {} before sequential Agent execution",
                    project.project_id
                ),
            })?;

        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let mut task_cur = task.clone();
        if task_cur.status != TaskStatus::Running {
            task_cur = self.transition_task_status(
                &task_cur,
                TaskStatus::Running,
                TaskStatePatch {
                    task_id: task_cur.task_id.clone(),
                    status: TaskStatus::Running,
                    attempt_count: Some(seq_run.attempt_no),
                    latest_run_id: None,
                    latest_evaluation_id: None,
                    latest_validation_report_id: None,
                    blocked_reason: Some(None),
                    last_error_code: Some(None),
                    last_error_message: Some(None),
                    now_utc: now_utc.clone(),
                },
            )?;
        }
        let _ = self
            .storage
            .update_sequential_task_run(&SequentialTaskRunPatch {
                exec_id: seq_run.exec_id.clone(),
                status: SequentialTaskRunStatus::RunningAgent,
                is_active: Some(true),
                approval_id: None,
                commit_approval_id: None,
                agent_exec_id: None,
                test_exec_id: None,
                post_agent_validation_status: None,
                post_agent_validation_digest: None,
                commit_sha: None,
                error_code: None,
                error_message: None,
                finished_at: None,
                now_utc: now_utc.clone(),
            })?;

        let cancel_flag = cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let mut agent_env = BTreeMap::new();
        agent_env.insert(
            "GANTRY_PROJECT_ID".to_string(),
            project.project_id.to_string(),
        );
        agent_env.insert(
            "GANTRY_MISSION_ID".to_string(),
            mission.mission_id.to_string(),
        );
        agent_env.insert("GANTRY_TASK_ID".to_string(), task_cur.task_id.to_string());
        agent_env.insert("GANTRY_TASK_TITLE".to_string(), task_cur.title.clone());
        agent_env.insert(
            "GANTRY_TASK_ACCEPTANCE".to_string(),
            task_cur.acceptance_criteria.clone(),
        );
        agent_env.insert("GANTRY_EXEC_ID".to_string(), seq_run.exec_id.to_string());

        let agent_proc = self.execute_supervised_process_internal(
            ctx,
            &project,
            ProcessExecutionKind::Agent,
            ProcessRunSpec {
                executable: agent_exe,
                args: cfg.agent_args.clone(),
                working_dir: project.root_path.clone(),
                timeout_secs: cfg.agent_timeout_secs,
                extra_env: agent_env,
            },
            Some(&mission.mission_id),
            Some(&task_cur.task_id),
            Some(&seq_run.exec_id),
            None,
            Arc::clone(&cancel_flag),
            on_output.clone(),
        )?;

        let ts_after_agent = UtcTimestamp::now().to_rfc3339_utc();
        if agent_proc.status != ProcessExecutionStatus::Succeeded {
            let final_seq_status = match agent_proc.status {
                ProcessExecutionStatus::Cancelled => SequentialTaskRunStatus::Cancelled,
                ProcessExecutionStatus::TimedOut => SequentialTaskRunStatus::NeedsIntervention,
                _ => SequentialTaskRunStatus::Failed,
            };
            let code = match agent_proc.status {
                ProcessExecutionStatus::Cancelled => "AGENT_PROCESS_CANCELLED",
                ProcessExecutionStatus::TimedOut => "AGENT_PROCESS_TIMED_OUT",
                _ => "AGENT_PROCESS_FAILED",
            };
            let msg = agent_proc
                .failure_reason
                .clone()
                .unwrap_or_else(|| "Agent process failed".to_string());
            let _ = self
                .storage
                .update_sequential_task_run(&SequentialTaskRunPatch {
                    exec_id: seq_run.exec_id.clone(),
                    status: final_seq_status,
                    is_active: Some(false),
                    approval_id: None,
                    commit_approval_id: None,
                    agent_exec_id: Some(Some(agent_proc.proc_id.clone())),
                    test_exec_id: None,
                    post_agent_validation_status: None,
                    post_agent_validation_digest: None,
                    commit_sha: None,
                    error_code: Some(Some(code.to_string())),
                    error_message: Some(Some(msg.clone())),
                    finished_at: Some(Some(ts_after_agent.clone())),
                    now_utc: ts_after_agent,
                })?;
            let retryable = agent_proc.status == ProcessExecutionStatus::Failed
                && seq_run.attempt_no < task_cur.max_attempts
                && mission.retries_used < mission.retry_budget;
            self.record_seq_failure(
                ctx,
                mission,
                &task_cur,
                seq_run.attempt_no,
                code,
                &msg,
                retryable,
                None,
                None,
            )?;
            return Ok(false);
        }

        // Post-Agent Mandatory Harness Scan & Validation
        let ts_val = UtcTimestamp::now().to_rfc3339_utc();
        task_cur = self.transition_task_status(
            &task_cur,
            TaskStatus::Validating,
            TaskStatePatch {
                task_id: task_cur.task_id.clone(),
                status: TaskStatus::Validating,
                attempt_count: None,
                latest_run_id: None,
                latest_evaluation_id: None,
                latest_validation_report_id: None,
                blocked_reason: None,
                last_error_code: None,
                last_error_message: None,
                now_utc: ts_val.clone(),
            },
        )?;
        let _ = self
            .storage
            .update_sequential_task_run(&SequentialTaskRunPatch {
                exec_id: seq_run.exec_id.clone(),
                status: SequentialTaskRunStatus::ValidatingHarness,
                is_active: Some(true),
                approval_id: None,
                commit_approval_id: None,
                agent_exec_id: Some(Some(agent_proc.proc_id.clone())),
                test_exec_id: None,
                post_agent_validation_status: None,
                post_agent_validation_digest: None,
                commit_sha: None,
                error_code: None,
                error_message: None,
                finished_at: None,
                now_utc: ts_val,
            })?;

        let _ = self.scan_project_harness(ctx, &project.project_id)?;
        let val_res = self.validate_harness(ctx, &project.project_id)?;
        if val_res.status == ValidationStatus::Fail {
            let ts_fail = UtcTimestamp::now().to_rfc3339_utc();
            let msg = format!(
                "HARNESS_POST_AGENT_VALIDATION_FAILED: {} diagnostic error(s) after Agent execution",
                val_res.diagnostics.len()
            );
            let _ = self
                .storage
                .update_sequential_task_run(&SequentialTaskRunPatch {
                    exec_id: seq_run.exec_id.clone(),
                    status: SequentialTaskRunStatus::Failed,
                    is_active: Some(false),
                    approval_id: None,
                    commit_approval_id: None,
                    agent_exec_id: Some(Some(agent_proc.proc_id.clone())),
                    test_exec_id: None,
                    post_agent_validation_status: Some(Some(val_res.status)),
                    post_agent_validation_digest: Some(Some(val_res.content_digest.clone())),
                    commit_sha: None,
                    error_code: Some(Some("HARNESS_POST_AGENT_VALIDATION_FAILED".to_string())),
                    error_message: Some(Some(msg.clone())),
                    finished_at: Some(Some(ts_fail.clone())),
                    now_utc: ts_fail,
                })?;
            self.record_seq_failure(
                ctx,
                mission,
                &task_cur,
                seq_run.attempt_no,
                "HARNESS_POST_AGENT_VALIDATION_FAILED",
                &msg,
                false,
                Some(val_res.status),
                Some(val_res.content_digest),
            )?;
            return Ok(false);
        }

        // Post-Agent Project Test Command Execution (MUST actually run; never fabricated from validator)
        let test_exe = cfg
            .test_executable
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Configuration {
                message: format!(
                    "TEST_COMMAND_NOT_CONFIGURED: configure test_executable on project {} before completing sequential Task",
                    project.project_id
                ),
            })?;

        let ts_test = UtcTimestamp::now().to_rfc3339_utc();
        let _ = self
            .storage
            .update_sequential_task_run(&SequentialTaskRunPatch {
                exec_id: seq_run.exec_id.clone(),
                status: SequentialTaskRunStatus::RunningTest,
                is_active: Some(true),
                approval_id: None,
                commit_approval_id: None,
                agent_exec_id: Some(Some(agent_proc.proc_id.clone())),
                test_exec_id: None,
                post_agent_validation_status: Some(Some(val_res.status)),
                post_agent_validation_digest: Some(Some(val_res.content_digest.clone())),
                commit_sha: None,
                error_code: None,
                error_message: None,
                finished_at: None,
                now_utc: ts_test,
            })?;

        let mut test_env = BTreeMap::new();
        test_env.insert(
            "GANTRY_PROJECT_ID".to_string(),
            project.project_id.to_string(),
        );
        test_env.insert(
            "GANTRY_MISSION_ID".to_string(),
            mission.mission_id.to_string(),
        );
        test_env.insert("GANTRY_TASK_ID".to_string(), task_cur.task_id.to_string());
        test_env.insert("GANTRY_EXEC_ID".to_string(), seq_run.exec_id.to_string());

        let test_proc = self.execute_supervised_process_internal(
            ctx,
            &project,
            ProcessExecutionKind::Test,
            ProcessRunSpec {
                executable: test_exe,
                args: cfg.test_args.clone(),
                working_dir: project.root_path.clone(),
                timeout_secs: cfg.test_timeout_secs,
                extra_env: test_env,
            },
            Some(&mission.mission_id),
            Some(&task_cur.task_id),
            Some(&seq_run.exec_id),
            None,
            cancel_flag,
            on_output,
        )?;

        let ts_done = UtcTimestamp::now().to_rfc3339_utc();
        if test_proc.status != ProcessExecutionStatus::Succeeded {
            let final_seq_status = match test_proc.status {
                ProcessExecutionStatus::Cancelled => SequentialTaskRunStatus::Cancelled,
                ProcessExecutionStatus::TimedOut => SequentialTaskRunStatus::NeedsIntervention,
                _ => SequentialTaskRunStatus::Failed,
            };
            let code = match test_proc.status {
                ProcessExecutionStatus::Cancelled => "TEST_PROCESS_CANCELLED",
                ProcessExecutionStatus::TimedOut => "TEST_PROCESS_TIMED_OUT",
                _ => "TEST_PROCESS_FAILED",
            };
            let msg = test_proc
                .failure_reason
                .clone()
                .unwrap_or_else(|| "Project test command failed".to_string());
            let _ = self
                .storage
                .update_sequential_task_run(&SequentialTaskRunPatch {
                    exec_id: seq_run.exec_id.clone(),
                    status: final_seq_status,
                    is_active: Some(false),
                    approval_id: None,
                    commit_approval_id: None,
                    agent_exec_id: Some(Some(agent_proc.proc_id.clone())),
                    test_exec_id: Some(Some(test_proc.proc_id.clone())),
                    post_agent_validation_status: Some(Some(val_res.status)),
                    post_agent_validation_digest: Some(Some(val_res.content_digest.clone())),
                    commit_sha: None,
                    error_code: Some(Some(code.to_string())),
                    error_message: Some(Some(msg.clone())),
                    finished_at: Some(Some(ts_done.clone())),
                    now_utc: ts_done,
                })?;
            let retryable = test_proc.status == ProcessExecutionStatus::Failed
                && seq_run.attempt_no < task_cur.max_attempts
                && mission.retries_used < mission.retry_budget;
            self.record_seq_failure(
                ctx,
                mission,
                &task_cur,
                seq_run.attempt_no,
                code,
                &msg,
                retryable,
                Some(val_res.status),
                Some(val_res.content_digest),
            )?;
            return Ok(false);
        }

        // Complete sequential run + evaluation + Task
        let eval_id = EvaluationId::new();
        let next_mission_status = if remaining_after_this {
            MissionStatus::Executing
        } else {
            MissionStatus::Completed
        };
        let _ = self.storage.insert_loop_evaluation(&NewLoopEvaluationRow {
            evaluation_id: eval_id.clone(),
            mission_id: mission.mission_id.clone(),
            task_id: Some(task_cur.task_id.clone()),
            attempt_no: seq_run.attempt_no,
            verdict: EvaluationVerdict::Pass,
            summary: format!(
                "Sequential Task #{} '{}' passed Agent, Harness validation, and Test command",
                task_cur.seq_no, task_cur.title
            ),
            evidence_json: json!({
                "exec_id": seq_run.exec_id,
                "agent_proc_id": agent_proc.proc_id,
                "test_proc_id": test_proc.proc_id,
                "harness_validation_digest": val_res.content_digest,
            })
            .to_string(),
            evaluated_at: ts_done.clone(),
            run_id: None,
            attempt_id: None,
            validation_report_id: None,
            validation_status: Some(val_res.status),
            validation_digest: Some(val_res.content_digest.clone()),
            retry_safety_decision: RetrySafetyDecision::NotRetryable,
            retry_allowed: false,
            retry_reason: "Sequential Task completed cleanly".to_string(),
            reason_code: "SEQUENTIAL_TASK_PASSED".to_string(),
            stage: "Completed".to_string(),
            next_mission_status,
            next_task_status: TaskStatus::Completed,
        })?;

        let _ = self
            .storage
            .update_sequential_task_run(&SequentialTaskRunPatch {
                exec_id: seq_run.exec_id.clone(),
                status: SequentialTaskRunStatus::Completed,
                is_active: Some(false),
                approval_id: None,
                commit_approval_id: None,
                agent_exec_id: Some(Some(agent_proc.proc_id)),
                test_exec_id: Some(Some(test_proc.proc_id)),
                post_agent_validation_status: Some(Some(val_res.status)),
                post_agent_validation_digest: Some(Some(val_res.content_digest)),
                commit_sha: None,
                error_code: None,
                error_message: None,
                finished_at: Some(Some(ts_done.clone())),
                now_utc: ts_done.clone(),
            })?;

        let _ = self.transition_task_status(
            &task_cur,
            TaskStatus::Completed,
            TaskStatePatch {
                task_id: task_cur.task_id.clone(),
                status: TaskStatus::Completed,
                attempt_count: Some(seq_run.attempt_no),
                latest_run_id: None,
                latest_evaluation_id: Some(Some(eval_id)),
                latest_validation_report_id: None,
                blocked_reason: Some(None),
                last_error_code: Some(None),
                last_error_message: Some(None),
                now_utc: ts_done.clone(),
            },
        )?;

        if matches!(
            mission.status,
            MissionStatus::Executing | MissionStatus::Validating
        ) {
            *mission = self.transition_mission_status(
                ctx,
                mission,
                MissionStatus::Evaluating,
                Some("Evaluating completed sequential Task"),
                MissionStatePatch {
                    mission_id: mission.mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Evaluating,
                    plan_hash: None,
                    plan_frozen_at: None,
                    retries_used: None,
                    active_task_id: None,
                    pause_requested: None,
                    paused_from_status: None,
                    blocked_reason: None,
                    last_error_code: None,
                    last_error_message: None,
                    fencing_token: None,
                    started_at: None,
                    completed_at: None,
                    now_utc: ts_done.clone(),
                },
            )?;
        }
        if remaining_after_this && mission.status == MissionStatus::Evaluating {
            *mission = self.transition_mission_status(
                ctx,
                mission,
                MissionStatus::Executing,
                Some("Proceeding to next ordered sequential Task"),
                MissionStatePatch {
                    mission_id: mission.mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Executing,
                    plan_hash: None,
                    plan_frozen_at: None,
                    retries_used: None,
                    active_task_id: Some(None),
                    pause_requested: None,
                    paused_from_status: None,
                    blocked_reason: None,
                    last_error_code: None,
                    last_error_message: None,
                    fencing_token: None,
                    started_at: None,
                    completed_at: None,
                    now_utc: ts_done,
                },
            )?;
        }

        self.emit_loop_event(
            ctx,
            &project.project_id,
            "SequentialTaskCompleted",
            task_cur.task_id.as_str(),
            &json!({
                "mission_id": mission.mission_id,
                "task_id": task_cur.task_id,
                "exec_id": seq_run.exec_id,
            }),
        );

        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_seq_failure(
        &self,
        ctx: &RequestContext,
        mission: &mut MissionSummary,
        task: &TaskRecord,
        attempt_no: u32,
        code: &str,
        message: &str,
        retryable: bool,
        val_status: Option<ValidationStatus>,
        val_digest: Option<String>,
    ) -> AppResult<()> {
        let ts = UtcTimestamp::now().to_rfc3339_utc();
        let next_task_status = if retryable {
            TaskStatus::Retrying
        } else if code == "AGENT_PROCESS_CANCELLED" || code == "TEST_PROCESS_CANCELLED" {
            TaskStatus::Cancelled
        } else {
            TaskStatus::Blocked
        };
        let next_mission_status = if next_task_status == TaskStatus::Cancelled {
            MissionStatus::Cancelled
        } else {
            MissionStatus::Blocked
        };
        let eval_id = EvaluationId::new();
        let _ = self.storage.insert_loop_evaluation(&NewLoopEvaluationRow {
            evaluation_id: eval_id.clone(),
            mission_id: mission.mission_id.clone(),
            task_id: Some(task.task_id.clone()),
            attempt_no,
            verdict: if retryable {
                EvaluationVerdict::RetryableFailure
            } else {
                EvaluationVerdict::EscalationRequired
            },
            summary: message.to_string(),
            evidence_json: json!({ "code": code, "retryable": retryable }).to_string(),
            evaluated_at: ts.clone(),
            run_id: None,
            attempt_id: None,
            validation_report_id: None,
            validation_status: val_status,
            validation_digest: val_digest,
            retry_safety_decision: if retryable {
                RetrySafetyDecision::SafeToRetry
            } else {
                RetrySafetyDecision::RequiresIntervention
            },
            retry_allowed: retryable,
            retry_reason: message.to_string(),
            reason_code: code.to_string(),
            stage: "Executing".to_string(),
            next_mission_status,
            next_task_status,
        })?;

        let mut cur_task = task.clone();
        if cur_task.status == TaskStatus::Pending {
            cur_task = self.transition_task_status(
                &cur_task,
                TaskStatus::Queued,
                TaskStatePatch {
                    task_id: cur_task.task_id.clone(),
                    status: TaskStatus::Queued,
                    attempt_count: Some(attempt_no),
                    latest_run_id: None,
                    latest_evaluation_id: None,
                    latest_validation_report_id: None,
                    blocked_reason: None,
                    last_error_code: None,
                    last_error_message: None,
                    now_utc: ts.clone(),
                },
            )?;
        }
        let _ = self.transition_task_status(
            &cur_task,
            next_task_status,
            TaskStatePatch {
                task_id: cur_task.task_id.clone(),
                status: next_task_status,
                attempt_count: Some(attempt_no),
                latest_run_id: None,
                latest_evaluation_id: Some(Some(eval_id)),
                latest_validation_report_id: None,
                blocked_reason: Some(Some(message.to_string())),
                last_error_code: Some(Some(code.to_string())),
                last_error_message: Some(Some(message.to_string())),
                now_utc: ts.clone(),
            },
        )?;
        *mission = self.transition_mission_status(
            ctx,
            mission,
            next_mission_status,
            Some(message),
            MissionStatePatch {
                mission_id: mission.mission_id.clone(),
                expected_version: Some(mission.version),
                status: next_mission_status,
                plan_hash: None,
                plan_frozen_at: None,
                retries_used: if retryable {
                    Some(mission.retries_used + 1)
                } else {
                    None
                },
                active_task_id: Some(Some(task.task_id.clone())),
                pause_requested: None,
                paused_from_status: None,
                blocked_reason: Some(Some(message.to_string())),
                last_error_code: Some(Some(code.to_string())),
                last_error_message: Some(Some(message.to_string())),
                fencing_token: None,
                started_at: None,
                completed_at: if next_mission_status.is_terminal() {
                    Some(Some(ts.clone()))
                } else {
                    None
                },
                now_utc: ts,
            },
        )?;
        Ok(())
    }

    pub(crate) fn start_async_job_impl(
        &self,
        ctx: &RequestContext,
        req: StartAsyncJobInput,
    ) -> AppResult<AsyncJobRecord> {
        let op = req.operation.trim().to_string();
        if op == "git_push" || op == "push" {
            return Err(AppError::PolicyViolation {
                rule: "GIT_PUSH_DISABLED".to_string(),
                message: "Git push is disabled in Gantry Personal MVP".to_string(),
            });
        }
        let supported = matches!(
            op.as_str(),
            "start_mission"
                | "advance_mission"
                | "resume_mission"
                | "recover_mission"
                | "request_task_retry"
                | "start_graph_run"
                | "resume_graph_run"
                | "recover_graph_run"
                | "run_agent_process"
                | "run_test_command"
                | "execute_approved_git_commit"
        );
        if !supported {
            return Err(AppError::ValidationFailed {
                message: format!("unsupported async job operation '{op}'"),
                diagnostics: vec![],
            });
        }

        let job_id = AsyncJobId::new();
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let payload_json =
            serde_json::to_string(&req.params_json).unwrap_or_else(|_| "{}".to_string());
        let inserted = self.storage.insert_async_job(&NewAsyncJobRow {
            job_id: job_id.clone(),
            project_id: req.project_id.clone(),
            mission_id: req.mission_id.clone(),
            task_id: req.task_id.clone(),
            operation: op.clone(),
            actor: Self::actor_label(&ctx.actor),
            correlation_id: ctx.correlation_id.to_string(),
            idempotency_key: ctx.idempotency_key.clone(),
            payload_json: payload_json.clone(),
            created_at: now_utc,
        })?;

        let cancel_flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut map) = self.active_job_cancels.lock() {
            map.insert(job_id.as_str().to_string(), Arc::clone(&cancel_flag));
        }

        let app = self.as_detached_app();
        let worker_ctx = ctx.clone();
        let worker_job_id = job_id.clone();
        let tail_buf = Arc::new(Mutex::new(String::new()));
        let tail_cb_buf = Arc::clone(&tail_buf);
        let tail_app = self.as_detached_app();
        let tail_job_id = job_id.clone();

        thread::spawn(move || {
            let started_utc = UtcTimestamp::now().to_rfc3339_utc();
            let _ = app.storage.update_async_job(&AsyncJobPatch {
                job_id: worker_job_id.clone(),
                status: AsyncJobStatus::Running,
                result_json: None,
                output_tail: None,
                error_code: None,
                error_message: None,
                started_at: Some(Some(started_utc.clone())),
                finished_at: None,
                now_utc: started_utc,
            });

            let on_output: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |chunk: &str| {
                let snapshot = if let Ok(mut g) = tail_cb_buf.lock() {
                    g.push_str(chunk);
                    if g.len() > ASYNC_JOB_TAIL_LIMIT_BYTES {
                        let start = g.len() - ASYNC_JOB_TAIL_LIMIT_BYTES;
                        let safe_start = g
                            .char_indices()
                            .find(|(idx, _)| *idx >= start)
                            .map(|(idx, _)| idx)
                            .unwrap_or(0);
                        *g = g[safe_start..].to_string();
                    }
                    g.clone()
                } else {
                    String::new()
                };
                let _ = tail_app.storage.update_async_job(&AsyncJobPatch {
                    job_id: tail_job_id.clone(),
                    status: AsyncJobStatus::Running,
                    result_json: None,
                    output_tail: Some(snapshot),
                    error_code: None,
                    error_message: None,
                    started_at: None,
                    finished_at: None,
                    now_utc: UtcTimestamp::now().to_rfc3339_utc(),
                });
            });

            let exec_res = app.execute_async_job_operation(
                &worker_ctx,
                &worker_job_id,
                &op,
                &req.params_json,
                Arc::clone(&cancel_flag),
                Some(on_output),
            );

            let final_tail = tail_buf.lock().map(|g| g.clone()).unwrap_or_default();
            let finished_utc = UtcTimestamp::now().to_rfc3339_utc();
            match exec_res {
                Ok(val) => {
                    let result_str =
                        serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
                    let status = if cancel_flag.load(Ordering::SeqCst) {
                        AsyncJobStatus::Cancelled
                    } else {
                        AsyncJobStatus::Succeeded
                    };
                    let _ = app.storage.update_async_job(&AsyncJobPatch {
                        job_id: worker_job_id.clone(),
                        status,
                        result_json: Some(Some(result_str)),
                        output_tail: Some(final_tail),
                        error_code: None,
                        error_message: None,
                        started_at: None,
                        finished_at: Some(Some(finished_utc.clone())),
                        now_utc: finished_utc,
                    });
                }
                Err(err) => {
                    let status = if cancel_flag.load(Ordering::SeqCst) {
                        AsyncJobStatus::Cancelled
                    } else {
                        AsyncJobStatus::Failed
                    };
                    let err_code = match &err {
                        AppError::Conflict { kind, .. } => kind.clone(),
                        AppError::PolicyViolation { rule, .. } => rule.clone(),
                        AppError::ApprovalError { .. } => "APPROVAL_ERROR".to_string(),
                        AppError::ValidationFailed { .. } => "VALIDATION_FAILED".to_string(),
                        AppError::NotFound { .. } => "NOT_FOUND".to_string(),
                        AppError::Configuration { .. } => "CONFIGURATION_ERROR".to_string(),
                        AppError::Filesystem { operation, .. } => operation.clone(),
                        AppError::Storage { operation, .. } => operation.clone(),
                        AppError::Domain { .. } => "DOMAIN_ERROR".to_string(),
                    };
                    let _ = app.storage.update_async_job(&AsyncJobPatch {
                        job_id: worker_job_id.clone(),
                        status,
                        result_json: None,
                        output_tail: Some(final_tail),
                        error_code: Some(Some(err_code)),
                        error_message: Some(Some(err.to_string())),
                        started_at: None,
                        finished_at: Some(Some(finished_utc.clone())),
                        now_utc: finished_utc,
                    });
                }
            }

            if let Ok(mut map) = app.active_job_cancels.lock() {
                map.remove(worker_job_id.as_str());
            }
        });

        Ok(inserted)
    }

    fn execute_async_job_operation(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
        op: &str,
        params: &Value,
        cancel: Arc<AtomicBool>,
        on_output: Option<ProcessOutputCallback>,
    ) -> AppResult<Value> {
        use crate::graph_dto::{ResumeGraphRunInput, StartGraphRunInput};
        use crate::service::PlatformApi;

        let parse_err = |e: serde_json::Error| AppError::ValidationFailed {
            message: format!("invalid async job payload for '{op}': {e}"),
            diagnostics: vec![],
        };

        match op {
            "start_mission" => {
                #[derive(serde::Deserialize)]
                struct P {
                    mission_id: MissionId,
                }
                let p: P = serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.start_mission(ctx, &p.mission_id)?).map_err(parse_err)
            }
            "advance_mission" => {
                let p: AdvanceMissionInput =
                    serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.advance_mission(ctx, p)?).map_err(parse_err)
            }
            "resume_mission" => {
                #[derive(serde::Deserialize)]
                struct P {
                    mission_id: MissionId,
                }
                let p: P = serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.resume_mission(ctx, &p.mission_id)?).map_err(parse_err)
            }
            "recover_mission" => {
                #[derive(serde::Deserialize)]
                struct P {
                    mission_id: MissionId,
                }
                let p: P = serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.recover_mission(ctx, &p.mission_id)?).map_err(parse_err)
            }
            "request_task_retry" => {
                let p: RequestTaskRetryInput =
                    serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.request_task_retry(ctx, p)?).map_err(parse_err)
            }
            "start_graph_run" => {
                let p: StartGraphRunInput =
                    serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.start_graph_run(ctx, p)?).map_err(parse_err)
            }
            "resume_graph_run" => {
                let p: ResumeGraphRunInput =
                    serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.resume_graph_run(ctx, p)?).map_err(parse_err)
            }
            "recover_graph_run" => {
                #[derive(serde::Deserialize)]
                struct P {
                    run_id: gantry_domain::GraphRunId,
                    #[serde(default)]
                    granted_permissions: Vec<String>,
                }
                let p: P = serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.recover_graph_run(
                    ctx,
                    &p.run_id,
                    p.granted_permissions,
                )?)
                .map_err(parse_err)
            }
            "run_agent_process" => {
                let mut p: RunProcessRequest =
                    serde_json::from_value(params.clone()).map_err(parse_err)?;
                p.job_id = Some(job_id.clone());
                serde_json::to_value(self.run_agent_process_impl(ctx, p, cancel, on_output)?)
                    .map_err(parse_err)
            }
            "run_test_command" => {
                let mut p: RunProcessRequest =
                    serde_json::from_value(params.clone()).map_err(parse_err)?;
                p.job_id = Some(job_id.clone());
                serde_json::to_value(self.run_test_command_impl(ctx, p, cancel, on_output)?)
                    .map_err(parse_err)
            }
            "execute_approved_git_commit" => {
                let p: ExecuteApprovedGitCommitInput =
                    serde_json::from_value(params.clone()).map_err(parse_err)?;
                serde_json::to_value(self.execute_approved_git_commit_impl(ctx, p)?)
                    .map_err(parse_err)
            }
            _ => Err(AppError::ValidationFailed {
                message: format!("unsupported async job operation '{op}'"),
                diagnostics: vec![],
            }),
        }
    }

    pub(crate) fn get_async_job_impl(
        &self,
        _ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        self.storage
            .get_async_job(job_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "AsyncJob".to_string(),
                id: job_id.to_string(),
            })
    }

    pub(crate) fn list_async_jobs_impl(
        &self,
        _ctx: &RequestContext,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<AsyncJobRecord>> {
        self.storage.list_async_jobs(mission_id)
    }

    pub(crate) fn read_async_job_output_impl(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobOutputView> {
        let job = self.get_async_job_impl(ctx, job_id)?;
        Ok(AsyncJobOutputView {
            job_id: job.job_id,
            status: job.status,
            output_tail: job.output_tail,
            result_json: job.result_json,
            error_code: job.error_code,
            error_message: job.error_message,
            updated_at: job.updated_at,
        })
    }

    pub(crate) fn cancel_async_job_impl(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        let job = self.get_async_job_impl(ctx, job_id)?;
        if job.status.is_terminal() {
            return Ok(job);
        }
        if let Ok(map) = self.active_job_cancels.lock() {
            if let Some(flag) = map.get(job_id.as_str()) {
                flag.store(true, Ordering::SeqCst);
            }
        }
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        if job.status == AsyncJobStatus::Queued {
            return self.storage.update_async_job(&AsyncJobPatch {
                job_id: job_id.clone(),
                status: AsyncJobStatus::Cancelled,
                result_json: None,
                output_tail: None,
                error_code: Some(Some("JOB_CANCELLED".to_string())),
                error_message: Some(Some("cancelled before execution started".to_string())),
                started_at: None,
                finished_at: Some(Some(now_utc.clone())),
                now_utc,
            });
        }
        Ok(job)
    }
}
