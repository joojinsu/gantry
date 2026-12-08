use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::Duration;
use gantry_domain::{
    ApprovalRequestStatus, CorrelationId, EvaluationId, EvaluationVerdict, GraphRunId,
    GraphRunStatus, HarnessDiagnostic, MissionId, MissionStatus, ProjectId, ProjectStatus,
    SequentialTaskRunStatus, TaskAttemptId, TaskId, TaskStatus, UtcTimestamp, ValidationFileInput,
    ValidationReportId, ValidationStatus,
};
use gantry_graph::{canonicalize_json_value, sha256_prefixed, CheckpointPayload};
use gantry_loop::{
    assess_retry_safety, build_and_validate_mission_plan, evaluate_task_attempt, EvaluationInput,
    FrozenMissionPlan, LoopValidatingRunner, LoopValidationInput, NodeSideEffectEvidence,
    PlannedTaskSpec, RetrySafetyAssessment, RetrySafetyDecision, RetrySafetyEvidence,
    ToolInvocationEvidence,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::commands::RequestContext;
use crate::dto::ProjectRecord;
use crate::error::{AppError, AppResult};
use crate::graph_dto::{
    GraphRunDetail, GraphRunSummary, ResumeGraphRunInput, StartGraphRunInput, ValidateGraphInput,
};
use crate::loop_dto::{
    AdvanceMissionInput, BindTaskGraphInput, CreateMissionInput, CreateTaskInput,
    LoopEvaluationRecord, LoopStatusSummary, MissionDetail, MissionPlanValidationResult,
    MissionRecoveryCandidate, MissionRecoveryInspection, MissionSummary, ReorderTasksInput,
    RequestTaskRetryInput, RetrySafetyInspection, TaskAttemptRecord, TaskRecord,
    UpdateMissionInput, UpdateTaskInput,
};
use crate::ports::{
    BindTaskGraphRow, IdempotencyCheckOutcome, MissionStatePatch, NewLoopEvaluationRow,
    NewMissionRow, NewRunValidationReportRow, NewTaskAttemptRow, NewTaskRow,
    SequentialTaskRunPatch, StoragePort, TaskAttemptPatch, TaskStatePatch,
};
#[cfg(feature = "test-fault-injection")]
use crate::ports::{LoopFaultHook, LoopFaultPoint};
use crate::service::PlatformApp;

const MISSION_LOCK_TTL_SECONDS: i64 = 120;
const GRAPH_LOCK_TTL_SECONDS: i64 = 120;
const IDEMPOTENCY_TTL_HOURS: i64 = 24;
const DEFAULT_MAX_ADVANCE_STEPS: u32 = 32;

struct MissionLockGuard<'a> {
    storage: &'a dyn StoragePort,
    resource_key: String,
    owner_id: String,
    fencing_token: i64,
}

impl<'a> MissionLockGuard<'a> {
    fn acquire(
        storage: &'a dyn StoragePort,
        project_id: &ProjectId,
        mission_id: &MissionId,
        owner_id: &str,
    ) -> AppResult<Self> {
        let resource_key = format!("mission:{mission_id}");
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let fencing_token = storage.acquire_execution_lock(
            &resource_key,
            Some(project_id),
            owner_id,
            MISSION_LOCK_TTL_SECONDS,
            &now_str,
        )?;
        Ok(Self {
            storage,
            resource_key,
            owner_id: owner_id.to_string(),
            fencing_token,
        })
    }

    fn verify(&self) -> AppResult<()> {
        self.storage.verify_execution_lock_fencing(
            &self.resource_key,
            &self.owner_id,
            self.fencing_token,
        )
    }
}

impl Drop for MissionLockGuard<'_> {
    fn drop(&mut self) {
        let _ = self
            .storage
            .release_execution_lock(&self.resource_key, &self.owner_id);
    }
}

struct GraphRunLockGuard<'a> {
    storage: &'a dyn StoragePort,
    resource_key: String,
    owner_id: String,
    fencing_token: i64,
    released: bool,
}

impl<'a> GraphRunLockGuard<'a> {
    fn acquire(
        storage: &'a dyn StoragePort,
        project_id: &ProjectId,
        run_id: &GraphRunId,
        owner_id: &str,
    ) -> AppResult<Self> {
        let resource_key = format!("run:{run_id}");
        if let Some(info) = storage.get_execution_lock_info(&resource_key)? {
            if UtcTimestamp::parse_rfc3339(&info.expires_at).is_err() {
                return Err(AppError::Conflict {
                    kind: "MALFORMED_EXECUTION_LOCK".to_string(),
                    message: format!(
                        "execution lock '{resource_key}' has malformed expires_at '{}'",
                        info.expires_at
                    ),
                });
            }
        }
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let fencing_token = storage.acquire_execution_lock(
            &resource_key,
            Some(project_id),
            owner_id,
            GRAPH_LOCK_TTL_SECONDS,
            &now_str,
        )?;
        let guard = Self {
            storage,
            resource_key,
            owner_id: owner_id.to_string(),
            fencing_token,
            released: false,
        };
        guard.verify()?;
        Ok(guard)
    }

    fn verify(&self) -> AppResult<()> {
        self.storage.verify_execution_lock_fencing(
            &self.resource_key,
            &self.owner_id,
            self.fencing_token,
        )?;
        let info = self
            .storage
            .get_execution_lock_info(&self.resource_key)?
            .ok_or_else(|| AppError::Conflict {
                kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                message: format!(
                    "execution lock '{}' missing after fencing check",
                    self.resource_key
                ),
            })?;
        let valid_expiry = UtcTimestamp::parse_rfc3339(&info.expires_at)
            .map(|exp| exp > UtcTimestamp::now())
            .unwrap_or(false);
        if info.owner_id != self.owner_id
            || info.fencing_token != self.fencing_token
            || !valid_expiry
        {
            return Err(AppError::Conflict {
                kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                message: format!(
                    "execution lock '{}' ownership uncertain (owner='{}', expires_at='{}')",
                    self.resource_key, info.owner_id, info.expires_at
                ),
            });
        }
        Ok(())
    }

    fn release(mut self) -> AppResult<()> {
        let verify_res = self.verify();
        let rel_res = self
            .storage
            .release_execution_lock(&self.resource_key, &self.owner_id);
        self.released = true;
        verify_res?;
        rel_res
    }
}

impl Drop for GraphRunLockGuard<'_> {
    fn drop(&mut self) {
        if !self.released {
            let _ = self
                .storage
                .release_execution_lock(&self.resource_key, &self.owner_id);
            self.released = true;
        }
    }
}

fn release_all_run_guards(guards: BTreeMap<String, GraphRunLockGuard<'_>>) -> AppResult<()> {
    let mut first_err: Option<AppError> = None;
    for (_, guard) in guards {
        if let Err(err) = guard.release() {
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

impl PlatformApp {
    // ========================================================================
    // Helpers
    // ========================================================================

    pub(crate) fn require_mission(&self, mission_id: &MissionId) -> AppResult<MissionSummary> {
        self.storage
            .get_mission(mission_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Mission".to_string(),
                id: mission_id.to_string(),
            })
    }

    pub(crate) fn require_task(&self, task_id: &TaskId) -> AppResult<TaskRecord> {
        self.storage
            .get_task(task_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Task".to_string(),
                id: task_id.to_string(),
            })
    }

    pub(crate) fn require_active_available_project(
        &self,
        project_id: &ProjectId,
        action_label: &str,
    ) -> AppResult<ProjectRecord> {
        let project = self.require_project(project_id)?;
        if project.status != ProjectStatus::Active {
            return Err(AppError::PolicyViolation {
                rule: "PROJECT_ARCHIVED".to_string(),
                message: format!(
                    "cannot {action_label} on archived project {}",
                    project.project_id
                ),
            });
        }
        if !project.root_available || !self.fs.is_root_available(&project.root_path) {
            return Err(AppError::PolicyViolation {
                rule: "PROJECT_ROOT_UNAVAILABLE".to_string(),
                message: format!(
                    "cannot {action_label}: project {} root '{}' is unavailable",
                    project.project_id, project.display_root_path
                ),
            });
        }
        Ok(project)
    }

    pub(crate) fn emit_loop_event(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        event_type: &str,
        entity_ref: &str,
        payload: &Value,
    ) {
        self.emit_event(
            ctx,
            Some(project_id),
            "Loop",
            event_type,
            entity_ref,
            payload,
        );
    }

    pub(crate) fn transition_mission_status(
        &self,
        ctx: &RequestContext,
        mission: &MissionSummary,
        next: MissionStatus,
        reason: Option<&str>,
        mut patch: MissionStatePatch,
    ) -> AppResult<MissionSummary> {
        if mission.status != next {
            mission.status.transition_to(next)?;
        }
        patch.status = next;
        let updated = self.storage.update_mission_runtime_state(&patch)?;
        if mission.status != next {
            self.emit_loop_event(
                ctx,
                &updated.project_id,
                "LoopPhaseChanged",
                updated.mission_id.as_str(),
                &json!({
                    "mission_id": updated.mission_id,
                    "from": mission.status.as_str(),
                    "to": next.as_str(),
                    "reason": reason,
                }),
            );
        }
        Ok(updated)
    }

    pub(crate) fn transition_task_status(
        &self,
        task: &TaskRecord,
        next: TaskStatus,
        mut patch: TaskStatePatch,
    ) -> AppResult<TaskRecord> {
        if task.status != next {
            task.status.transition_to(next)?;
        }
        patch.status = next;
        self.storage.update_task_runtime_state(&patch)
    }

    fn execute_idempotent<T, F>(
        &self,
        ctx: &RequestContext,
        command_name: &str,
        req_hash_payload: &str,
        f: F,
    ) -> AppResult<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> AppResult<T>,
    {
        let Some(ref key) = ctx.idempotency_key else {
            return f();
        };

        let now = UtcTimestamp::now();
        let now_str = now.to_rfc3339_utc();
        let exp_str =
            UtcTimestamp::from_datetime(now.as_datetime() + Duration::hours(IDEMPOTENCY_TTL_HOURS))
                .to_rfc3339_utc();
        let req_hash = sha256_prefixed(req_hash_payload.as_bytes());

        match self.storage.check_or_begin_idempotency(
            key,
            command_name,
            &req_hash,
            &now_str,
            &exp_str,
        )? {
            IdempotencyCheckOutcome::Acquired => {}
            IdempotencyCheckOutcome::AlreadyCompleted { response_json } => {
                if let Some(json_str) = response_json {
                    if let Ok(cached) = serde_json::from_str::<T>(&json_str) {
                        return Ok(cached);
                    }
                }
                return Err(AppError::Conflict {
                    kind: "IDEMPOTENCY_REPLAY_UNAVAILABLE".to_string(),
                    message: format!("idempotency key '{key}' completed without cached payload"),
                });
            }
            IdempotencyCheckOutcome::InProgress => {
                return Err(AppError::Conflict {
                    kind: "IDEMPOTENCY_IN_PROGRESS".to_string(),
                    message: format!("command '{command_name}' with key '{key}' is in progress"),
                });
            }
        }

        let res = f();
        match &res {
            Ok(val) => {
                let stored = serde_json::to_string(val).ok();
                let _ = self
                    .storage
                    .complete_idempotency(key, "Completed", stored.as_deref());
            }
            Err(_) => {
                let _ = self.storage.complete_idempotency(key, "Failed", None);
            }
        }
        res
    }

    fn find_orphan_graph_run_for_mission(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Option<(TaskRecord, GraphRunSummary)>> {
        let tasks = self.storage.list_tasks_for_mission(mission_id)?;
        for t in tasks {
            let orphans = self.storage.list_orphan_graph_runs_for_task(&t.task_id)?;
            if let Some(first) = orphans.into_iter().next() {
                return Ok(Some((t, first)));
            }
        }
        Ok(None)
    }

    fn orphan_diagnostic_reason(
        mission_id: &MissionId,
        task_id: &TaskId,
        orphan_run: &GraphRunSummary,
    ) -> String {
        format!(
            "Orphan GraphRun '{}' (status={:?}) exists for Mission '{}' / Task '{}' without a matching TaskAttempt; manual intervention required before advancing or retrying",
            orphan_run.run_id, orphan_run.status, mission_id, task_id
        )
    }

    fn block_mission_on_orphan_graph_run(
        &self,
        ctx: &RequestContext,
        mission: &MissionSummary,
        orphan_task: &TaskRecord,
        orphan_run: &GraphRunSummary,
        lock: &MissionLockGuard<'_>,
    ) -> AppResult<MissionSummary> {
        lock.verify()?;
        let ts = UtcTimestamp::now().to_rfc3339_utc();
        let reason =
            Self::orphan_diagnostic_reason(&mission.mission_id, &orphan_task.task_id, orphan_run);
        let err_code = "ORPHAN_GRAPH_RUN_REQUIRES_INTERVENTION".to_string();

        let mut task_cur = orphan_task.clone();
        if !task_cur.status.is_terminal() {
            if task_cur.status == TaskStatus::Pending {
                task_cur = self.transition_task_status(
                    &task_cur,
                    TaskStatus::Queued,
                    TaskStatePatch {
                        task_id: task_cur.task_id.clone(),
                        status: TaskStatus::Queued,
                        attempt_count: None,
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
            let task_patch = TaskStatePatch {
                task_id: task_cur.task_id.clone(),
                status: TaskStatus::Blocked,
                attempt_count: None,
                latest_run_id: Some(Some(orphan_run.run_id.clone())),
                latest_evaluation_id: None,
                latest_validation_report_id: None,
                blocked_reason: Some(Some(reason.clone())),
                last_error_code: Some(Some(err_code.clone())),
                last_error_message: Some(Some(reason.clone())),
                now_utc: ts.clone(),
            };
            if task_cur.status != TaskStatus::Blocked {
                let _ = self.transition_task_status(&task_cur, TaskStatus::Blocked, task_patch)?;
            } else {
                let _ = self.storage.update_task_runtime_state(&task_patch)?;
            }
        }

        let updated_mission = if !mission.status.is_terminal() {
            let mission_patch = MissionStatePatch {
                mission_id: mission.mission_id.clone(),
                expected_version: Some(mission.version),
                status: MissionStatus::Blocked,
                plan_hash: None,
                plan_frozen_at: None,
                retries_used: None,
                active_task_id: Some(Some(orphan_task.task_id.clone())),
                pause_requested: None,
                paused_from_status: None,
                blocked_reason: Some(Some(reason.clone())),
                last_error_code: Some(Some(err_code.clone())),
                last_error_message: Some(Some(reason.clone())),
                fencing_token: Some(lock.fencing_token),
                started_at: None,
                completed_at: None,
                now_utc: ts,
            };
            if mission.status != MissionStatus::Blocked {
                self.transition_mission_status(
                    ctx,
                    mission,
                    MissionStatus::Blocked,
                    Some(&reason),
                    mission_patch,
                )?
            } else {
                self.storage.update_mission_runtime_state(&mission_patch)?
            }
        } else {
            mission.clone()
        };

        self.emit_loop_event(
            ctx,
            &mission.project_id,
            "RecoveryRequiredDetected",
            mission.mission_id.as_str(),
            &json!({
                "mission_id": mission.mission_id,
                "task_id": orphan_task.task_id,
                "run_id": orphan_run.run_id,
                "code": err_code,
                "reason": reason,
            }),
        );
        self.record_audit(
            ctx,
            Some(&mission.project_id),
            "loop.recovery.orphan_detected",
            orphan_run.run_id.as_str(),
            "DENY",
            "NeedsIntervention",
            &reason,
        );
        Ok(updated_mission)
    }

    #[allow(dead_code)]
    fn is_graph_run_lock_active(&self, run_id: &GraphRunId) -> AppResult<bool> {
        let lock_key = format!("run:{run_id}");
        let now = UtcTimestamp::now();
        Ok(self
            .storage
            .get_execution_lock_info(&lock_key)?
            .map(|info| {
                UtcTimestamp::parse_rfc3339(&info.expires_at)
                    .map(|exp| exp > now)
                    .unwrap_or(true)
            })
            .unwrap_or(false))
    }

    fn escalate_uncertain_orphan_cancel(
        &self,
        ctx: &RequestContext,
        mission: &MissionSummary,
        orphan_task: &TaskRecord,
        orphan_run: &GraphRunSummary,
        detail: &str,
        lock: &MissionLockGuard<'_>,
    ) -> AppError {
        let reason = format!(
            "Failed to confirm cancellation of orphan GraphRun '{}' (status={:?}) for Mission '{}' / Task '{}': {detail}",
            orphan_run.run_id, orphan_run.status, mission.mission_id, orphan_task.task_id
        );
        let err_code = "ORPHAN_GRAPH_CANCEL_INCOMPLETE".to_string();
        let ts = UtcTimestamp::now().to_rfc3339_utc();

        if !mission.status.is_terminal() && mission.status != MissionStatus::Requested {
            let _ = lock.verify();
            let mut task_cur = orphan_task.clone();
            if !task_cur.status.is_terminal() {
                if task_cur.status == TaskStatus::Pending {
                    if let Ok(queued) = self.transition_task_status(
                        &task_cur,
                        TaskStatus::Queued,
                        TaskStatePatch {
                            task_id: task_cur.task_id.clone(),
                            status: TaskStatus::Queued,
                            attempt_count: None,
                            latest_run_id: None,
                            latest_evaluation_id: None,
                            latest_validation_report_id: None,
                            blocked_reason: None,
                            last_error_code: None,
                            last_error_message: None,
                            now_utc: ts.clone(),
                        },
                    ) {
                        task_cur = queued;
                    }
                }
                let task_patch = TaskStatePatch {
                    task_id: task_cur.task_id.clone(),
                    status: TaskStatus::Blocked,
                    attempt_count: None,
                    latest_run_id: Some(Some(orphan_run.run_id.clone())),
                    latest_evaluation_id: None,
                    latest_validation_report_id: None,
                    blocked_reason: Some(Some(reason.clone())),
                    last_error_code: Some(Some(err_code.clone())),
                    last_error_message: Some(Some(reason.clone())),
                    now_utc: ts.clone(),
                };
                if task_cur.status != TaskStatus::Blocked {
                    let _ = self.transition_task_status(&task_cur, TaskStatus::Blocked, task_patch);
                } else {
                    let _ = self.storage.update_task_runtime_state(&task_patch);
                }
            }

            let mission_patch = MissionStatePatch {
                mission_id: mission.mission_id.clone(),
                expected_version: Some(mission.version),
                status: MissionStatus::Blocked,
                plan_hash: None,
                plan_frozen_at: None,
                retries_used: None,
                active_task_id: Some(Some(orphan_task.task_id.clone())),
                pause_requested: None,
                paused_from_status: None,
                blocked_reason: Some(Some(reason.clone())),
                last_error_code: Some(Some(err_code.clone())),
                last_error_message: Some(Some(reason.clone())),
                fencing_token: Some(lock.fencing_token),
                started_at: None,
                completed_at: None,
                now_utc: ts,
            };
            if mission.status != MissionStatus::Blocked {
                let _ = self.transition_mission_status(
                    ctx,
                    mission,
                    MissionStatus::Blocked,
                    Some(&reason),
                    mission_patch,
                );
            } else {
                let _ = self.storage.update_mission_runtime_state(&mission_patch);
            }
        }

        self.emit_loop_event(
            ctx,
            &mission.project_id,
            "RecoveryRequiredDetected",
            mission.mission_id.as_str(),
            &json!({
                "mission_id": mission.mission_id,
                "task_id": orphan_task.task_id,
                "run_id": orphan_run.run_id,
                "code": err_code,
                "reason": reason,
            }),
        );
        self.record_audit(
            ctx,
            Some(&mission.project_id),
            "loop.cancel.orphan_failed",
            orphan_run.run_id.as_str(),
            "DENY",
            "NeedsIntervention",
            &reason,
        );

        AppError::Conflict {
            kind: err_code,
            message: reason,
        }
    }

    fn is_retry_already_charged_for_task(
        &self,
        mission: &MissionSummary,
        task: &TaskRecord,
        attempts: &[TaskAttemptRecord],
    ) -> AppResult<bool> {
        if task.status != TaskStatus::Retrying || mission.retries_used == 0 {
            return Ok(false);
        }
        let Some(latest_att) = attempts.last() else {
            return Ok(false);
        };
        if latest_att.is_active {
            return Ok(false);
        }

        let evals = self.storage.list_loop_evaluations(&mission.mission_id)?;
        let eval_charged = evals.iter().rev().any(|ev| {
            let matches_eval = task
                .latest_evaluation_id
                .as_ref()
                .map(|id| id == &ev.evaluation_id)
                .unwrap_or_else(|| {
                    ev.task_id.as_ref() == Some(&task.task_id)
                        && ev.attempt_no == latest_att.attempt_no
                        && ev.run_id.as_ref() == Some(&latest_att.run_id)
                });
            matches_eval
                && ev.verdict == EvaluationVerdict::RetryableFailure
                && ev.retry_allowed
                && ev.next_task_status == TaskStatus::Retrying
        });

        Ok(eval_charged
            || (latest_att.status == "RetryableFailure"
                && task.attempt_count == latest_att.attempt_no))
    }

    // ========================================================================
    // Mission & Task CRUD + Plan Freezing
    // ========================================================================

    pub(crate) fn create_mission_impl(
        &self,
        ctx: &RequestContext,
        req: CreateMissionInput,
    ) -> AppResult<MissionSummary> {
        let canonical_req = canonicalize_json_value(&json!({
            "project_id": req.project_id.as_str(),
            "snapshot_id": req.snapshot_id.as_ref().map(|s| s.as_str()),
            "title": req.title.trim(),
            "goal": req.goal.trim(),
            "retry_budget": req.retry_budget,
            "default_validator_id": req.default_validator_id.trim(),
            "plan_origin": req.plan_origin.as_str(),
            "execution_policy": &req.execution_policy,
        }))
        .to_string();

        self.execute_idempotent(ctx, "create_mission", &canonical_req, || {
            let project =
                self.require_active_available_project(&req.project_id, "create mission")?;
            if req.title.trim().is_empty() {
                return Err(AppError::ValidationFailed {
                    message: "mission title must not be empty".to_string(),
                    diagnostics: vec![],
                });
            }
            if req.default_validator_id.trim().is_empty() {
                return Err(AppError::ValidationFailed {
                    message: "default_validator_id must not be empty".to_string(),
                    diagnostics: vec![],
                });
            }

            let snapshot = match req.snapshot_id {
                Some(ref sid) => {
                    self.storage
                        .get_snapshot_by_id(sid)?
                        .ok_or_else(|| AppError::NotFound {
                            entity: "HarnessSnapshot".to_string(),
                            id: sid.to_string(),
                        })?
                }
                None => self
                    .storage
                    .get_latest_snapshot(&project.project_id)?
                    .ok_or_else(|| AppError::PolicyViolation {
                        rule: "PROJECT_NOT_ONBOARDED".to_string(),
                        message: format!(
                            "PROJECT_NOT_ONBOARDED (HARNESS_ONBOARDING_REQUIRED): project {} has no scanned Harness snapshot; onboard harness first",
                            project.project_id
                        ),
                    })?,
            };
            if snapshot.project_id != project.project_id {
                return Err(AppError::PolicyViolation {
                    rule: "SNAPSHOT_PROJECT_MISMATCH".to_string(),
                    message: format!(
                        "Harness snapshot {} belongs to project {}, not {}",
                        snapshot.snapshot_id, snapshot.project_id, project.project_id
                    ),
                });
            }

            let mission_id = MissionId::new();
            let now_str = UtcTimestamp::now().to_rfc3339_utc();
            let policy_json =
                serde_json::to_string(&req.execution_policy).unwrap_or_else(|_| "{}".to_string());

            let created = self.storage.insert_mission(&NewMissionRow {
                mission_id: mission_id.clone(),
                project_id: project.project_id.clone(),
                snapshot_id: snapshot.snapshot_id.clone(),
                title: req.title.trim().to_string(),
                goal: req.goal.trim().to_string(),
                retry_budget: req.retry_budget,
                default_validator_id: req.default_validator_id.trim().to_string(),
                plan_origin: req.plan_origin,
                execution_policy_json: policy_json,
                created_by: Self::actor_label(&ctx.actor),
                idempotency_key: ctx.idempotency_key.clone(),
                now_utc: now_str,
            })?;

            self.record_audit(
                ctx,
                Some(&project.project_id),
                "mission.create",
                created.mission_id.as_str(),
                "ALLOW",
                "Requested",
                snapshot.snapshot_id.as_str(),
            );
            self.emit_loop_event(
                ctx,
                &project.project_id,
                "MissionCreated",
                created.mission_id.as_str(),
                &json!({
                    "mission_id": created.mission_id,
                    "project_id": created.project_id,
                    "snapshot_id": created.snapshot_id,
                    "title": created.title,
                }),
            );

            Ok(created)
        })
    }

    pub(crate) fn list_missions_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<MissionSummary>> {
        self.storage.list_missions(project_id)
    }

    pub(crate) fn get_mission_impl(
        &self,
        _ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        let mission = self.require_mission(mission_id)?;
        let tasks = self.storage.list_tasks_for_mission(mission_id)?;
        let attempts = self.storage.list_task_attempts_for_mission(mission_id)?;
        let evaluations = self.storage.list_loop_evaluations(mission_id)?;
        let graph_runs = self.storage.list_graph_runs_for_mission(mission_id)?;
        let validation_reports = self
            .storage
            .list_run_validation_reports_for_mission(mission_id)?;
        let audit_events = self
            .storage
            .list_audit_events(Some(&mission.project_id), 100)?;
        let (recent_events, _) =
            self.storage
                .poll_event_stream(Some(&mission.project_id), 0, 100)?;

        Ok(MissionDetail {
            mission,
            tasks,
            attempts,
            evaluations,
            graph_runs,
            validation_reports,
            audit_events,
            recent_events,
        })
    }

    pub(crate) fn update_mission_impl(
        &self,
        ctx: &RequestContext,
        req: UpdateMissionInput,
    ) -> AppResult<MissionSummary> {
        let mission = self.require_mission(&req.mission_id)?;
        self.require_active_available_project(&mission.project_id, "update mission")?;
        if mission.status != MissionStatus::Requested || mission.plan_frozen_at.is_some() {
            return Err(AppError::Conflict {
                kind: "MISSION_PLAN_FROZEN".to_string(),
                message: format!(
                    "Mission {} cannot be edited after leaving Requested ({:?})",
                    mission.mission_id, mission.status
                ),
            });
        }
        let policy_json = req
            .execution_policy
            .as_ref()
            .and_then(|p| serde_json::to_string(p).ok());
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let updated = self.storage.update_mission_metadata(
            &mission.mission_id,
            req.expected_version,
            req.title.as_deref().map(str::trim),
            req.goal.as_deref().map(str::trim),
            req.retry_budget,
            req.default_validator_id.as_deref().map(str::trim),
            policy_json.as_deref(),
            &now_str,
        )?;
        self.record_audit(
            ctx,
            Some(&updated.project_id),
            "mission.update",
            updated.mission_id.as_str(),
            "ALLOW",
            "Updated",
            &format!("v{}", updated.version),
        );
        Ok(updated)
    }

    pub(crate) fn create_task_impl(
        &self,
        ctx: &RequestContext,
        req: CreateTaskInput,
    ) -> AppResult<TaskRecord> {
        let norm_inputs = if req.graph_inputs.is_null() {
            json!({})
        } else {
            req.graph_inputs.clone()
        };
        let norm_val_payload = if req.validation_payload.is_null() {
            json!({})
        } else {
            req.validation_payload.clone()
        };
        let norm_validator = req
            .validator_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let norm_graph_path = req
            .graph_relative_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let canonical_req = canonicalize_json_value(&json!({
            "mission_id": req.mission_id.as_str(),
            "seq_no": req.seq_no,
            "title": req.title.trim(),
            "acceptance_criteria": req.acceptance_criteria.trim(),
            "max_attempts": req.max_attempts,
            "validator_id": &norm_validator,
            "validation_payload": &norm_val_payload,
            "graph_relative_path": &norm_graph_path,
            "graph_inputs": &norm_inputs,
            "granted_permissions": &req.granted_permissions,
        }))
        .to_string();

        self.execute_idempotent(ctx, "create_task", &canonical_req, || {
            let mission = self.require_mission(&req.mission_id)?;
            self.require_active_available_project(&mission.project_id, "create task")?;
            if mission.status != MissionStatus::Requested || mission.plan_frozen_at.is_some() {
                return Err(AppError::Conflict {
                    kind: "MISSION_PLAN_FROZEN".to_string(),
                    message: format!(
                        "cannot add tasks to Mission {} after start (status {:?})",
                        mission.mission_id, mission.status
                    ),
                });
            }
            if req.title.trim().is_empty() {
                return Err(AppError::ValidationFailed {
                    message: "task title must not be empty".to_string(),
                    diagnostics: vec![],
                });
            }
            if req.max_attempts == 0 {
                return Err(AppError::ValidationFailed {
                    message: "task max_attempts must be >= 1".to_string(),
                    diagnostics: vec![],
                });
            }

            let existing = self.storage.list_tasks_for_mission(&mission.mission_id)?;
            let seq_no = req
                .seq_no
                .unwrap_or_else(|| existing.iter().map(|t| t.seq_no).max().unwrap_or(0) + 1);
            if seq_no == 0 {
                return Err(AppError::ValidationFailed {
                    message: "task seq_no must be >= 1".to_string(),
                    diagnostics: vec![],
                });
            }

            let validator_id = norm_validator
                .clone()
                .unwrap_or_else(|| mission.default_validator_id.clone());

            let (
                assigned_graph_ref,
                graph_path,
                graph_id,
                graph_version,
                graph_definition_digest,
                graph_inputs_json,
            ) = if let Some(ref rel_path) = norm_graph_path {
                let compiled = self.validate_graph_definition_impl(
                    ctx,
                    ValidateGraphInput {
                        project_id: mission.project_id.clone(),
                        relative_path: Some(rel_path.clone()),
                        raw_json: None,
                        enforce_catalog: true,
                    },
                )?;
                if compiled.status == ValidationStatus::Fail {
                    return Err(AppError::ValidationFailed {
                        message: format!("graph '{rel_path}' failed static compilation"),
                        diagnostics: compiled.diagnostics,
                    });
                }
                let plan = compiled.plan.ok_or_else(|| AppError::ValidationFailed {
                    message: "compiled graph missing plan".to_string(),
                    diagnostics: vec![],
                })?;
                (
                    Some(format!("{}@{}", plan.graph_id, plan.graph_version)),
                    compiled.source_path,
                    Some(plan.graph_id),
                    Some(plan.graph_version),
                    Some(plan.definition_digest),
                    norm_inputs.to_string(),
                )
            } else {
                (None, None, None, None, None, norm_inputs.to_string())
            };

            let task_id = TaskId::new();
            let now_str = UtcTimestamp::now().to_rfc3339_utc();
            let created = self.storage.insert_task(&NewTaskRow {
                task_id: task_id.clone(),
                mission_id: mission.mission_id.clone(),
                seq_no,
                title: req.title.trim().to_string(),
                acceptance_criteria: req.acceptance_criteria.trim().to_string(),
                assigned_graph_ref,
                max_attempts: req.max_attempts,
                validator_id,
                validation_payload_json: norm_val_payload.to_string(),
                graph_path,
                graph_id,
                graph_version,
                graph_definition_digest,
                graph_inputs_json,
                granted_permissions_json: serde_json::to_string(&req.granted_permissions)
                    .unwrap_or_else(|_| "[]".to_string()),
                idempotency_key: ctx.idempotency_key.clone(),
                now_utc: now_str,
            })?;

            self.record_audit(
                ctx,
                Some(&mission.project_id),
                "task.create",
                created.task_id.as_str(),
                "ALLOW",
                "Pending",
                &format!("seq={}", created.seq_no),
            );
            self.emit_loop_event(
                ctx,
                &mission.project_id,
                "TaskCreated",
                created.task_id.as_str(),
                &json!({
                    "mission_id": created.mission_id,
                    "task_id": created.task_id,
                    "seq_no": created.seq_no,
                    "title": created.title,
                }),
            );
            Ok(created)
        })
    }

    pub(crate) fn list_tasks_impl(
        &self,
        _ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskRecord>> {
        self.require_mission(mission_id)?;
        self.storage.list_tasks_for_mission(mission_id)
    }

    pub(crate) fn get_task_impl(
        &self,
        _ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<TaskRecord> {
        self.require_task(task_id)
    }

    pub(crate) fn update_task_impl(
        &self,
        ctx: &RequestContext,
        req: UpdateTaskInput,
    ) -> AppResult<TaskRecord> {
        let task = self.require_task(&req.task_id)?;
        let mission = self.require_mission(&task.mission_id)?;
        self.require_active_available_project(&mission.project_id, "update task")?;
        if mission.status != MissionStatus::Requested || mission.plan_frozen_at.is_some() {
            return Err(AppError::Conflict {
                kind: "MISSION_PLAN_FROZEN".to_string(),
                message: format!(
                    "cannot update task {} once Mission {} plan is frozen ({:?})",
                    task.task_id, mission.mission_id, mission.status
                ),
            });
        }
        if let Some(m) = req.max_attempts {
            if m == 0 {
                return Err(AppError::ValidationFailed {
                    message: "task max_attempts must be >= 1".to_string(),
                    diagnostics: vec![],
                });
            }
        }
        let payload_str = req.validation_payload.as_ref().map(|v| {
            if v.is_null() {
                "{}".to_string()
            } else {
                v.to_string()
            }
        });
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let updated = self.storage.update_task_metadata(
            &task.task_id,
            req.expected_version,
            req.title.as_deref().map(str::trim),
            req.acceptance_criteria.as_deref().map(str::trim),
            req.max_attempts,
            req.validator_id.as_deref().map(str::trim),
            payload_str.as_deref(),
            &now_str,
        )?;
        self.record_audit(
            ctx,
            Some(&mission.project_id),
            "task.update",
            updated.task_id.as_str(),
            "ALLOW",
            "Updated",
            &format!("v{}", updated.version),
        );
        Ok(updated)
    }

    pub(crate) fn reorder_tasks_impl(
        &self,
        ctx: &RequestContext,
        req: ReorderTasksInput,
    ) -> AppResult<Vec<TaskRecord>> {
        let mission = self.require_mission(&req.mission_id)?;
        self.require_active_available_project(&mission.project_id, "reorder tasks")?;
        if mission.status != MissionStatus::Requested || mission.plan_frozen_at.is_some() {
            return Err(AppError::Conflict {
                kind: "MISSION_PLAN_FROZEN".to_string(),
                message: format!(
                    "cannot reorder tasks after Mission {} execution started ({:?})",
                    mission.mission_id, mission.status
                ),
            });
        }
        let existing = self.storage.list_tasks_for_mission(&mission.mission_id)?;
        let existing_set: HashSet<&TaskId> = existing.iter().map(|t| &t.task_id).collect();
        let requested_set: HashSet<&TaskId> = req.ordered_task_ids.iter().collect();
        if existing.len() != req.ordered_task_ids.len() || existing_set != requested_set {
            return Err(AppError::ValidationFailed {
                message: "ordered_task_ids must contain the exact permutation of Mission tasks"
                    .to_string(),
                diagnostics: vec![],
            });
        }

        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let reordered = self.storage.reorder_mission_tasks(
            &mission.mission_id,
            req.expected_mission_version,
            &req.ordered_task_ids,
            &now_str,
        )?;
        self.record_audit(
            ctx,
            Some(&mission.project_id),
            "task.reorder",
            mission.mission_id.as_str(),
            "ALLOW",
            "Reordered",
            &format!("count={}", reordered.len()),
        );
        Ok(reordered)
    }

    pub(crate) fn bind_task_graph_impl(
        &self,
        ctx: &RequestContext,
        req: BindTaskGraphInput,
    ) -> AppResult<TaskRecord> {
        let task = self.require_task(&req.task_id)?;
        let mission = self.require_mission(&task.mission_id)?;
        self.require_active_available_project(&mission.project_id, "bind task graph")?;
        if mission.status != MissionStatus::Requested || mission.plan_frozen_at.is_some() {
            return Err(AppError::Conflict {
                kind: "MISSION_PLAN_FROZEN".to_string(),
                message: format!(
                    "cannot bind graph to task {} after Mission {} plan is frozen ({:?})",
                    task.task_id, mission.mission_id, mission.status
                ),
            });
        }
        let rel_path = req
            .relative_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::ValidationFailed {
                message: "relative_path under .gantry/graphs/*.json is required when binding a Task graph (SQLite never duplicates authoritative Graph JSON)".to_string(),
                diagnostics: vec![],
            })?;

        let compiled = self.validate_graph_definition_impl(
            ctx,
            ValidateGraphInput {
                project_id: mission.project_id.clone(),
                relative_path: Some(rel_path.to_string()),
                raw_json: req.raw_json.clone(),
                enforce_catalog: true,
            },
        )?;
        if compiled.status == ValidationStatus::Fail {
            return Err(AppError::ValidationFailed {
                message: format!("graph '{rel_path}' failed static compilation"),
                diagnostics: compiled.diagnostics,
            });
        }
        let plan = compiled.plan.ok_or_else(|| AppError::ValidationFailed {
            message: "compiled graph missing plan".to_string(),
            diagnostics: vec![],
        })?;
        let inputs_val = if req.inputs.is_null() {
            json!({})
        } else {
            req.inputs
        };
        let payload_str = req.validation_payload.as_ref().map(|v| {
            if v.is_null() {
                "{}".to_string()
            } else {
                v.to_string()
            }
        });
        let now_str = UtcTimestamp::now().to_rfc3339_utc();

        let bound = self.storage.bind_task_graph_row(&BindTaskGraphRow {
            task_id: task.task_id.clone(),
            expected_version: req.expected_version,
            assigned_graph_ref: format!("{}@{}", plan.graph_id, plan.graph_version),
            graph_path: compiled.source_path,
            graph_id: plan.graph_id,
            graph_version: plan.graph_version,
            graph_definition_digest: plan.definition_digest,
            graph_inputs_json: inputs_val.to_string(),
            granted_permissions_json: serde_json::to_string(&req.granted_permissions)
                .unwrap_or_else(|_| "[]".to_string()),
            validator_id: req
                .validator_id
                .as_deref()
                .map(str::trim)
                .map(ToString::to_string),
            validation_payload_json: payload_str,
            now_utc: now_str,
        })?;
        self.record_audit(
            ctx,
            Some(&mission.project_id),
            "task.bind_graph",
            bound.task_id.as_str(),
            "ALLOW",
            "Bound",
            bound.graph_definition_digest.as_deref().unwrap_or(""),
        );
        Ok(bound)
    }

    pub(crate) fn validate_mission_plan_impl(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionPlanValidationResult> {
        let mission = self.require_mission(mission_id)?;
        let frozen = self.build_frozen_plan_for_mission(ctx, &mission)?;
        Ok(MissionPlanValidationResult {
            mission_id: mission.mission_id,
            status: frozen.status,
            plan_hash: frozen.plan_hash,
            ordered_task_ids: frozen.ordered_task_ids,
            diagnostics: frozen.diagnostics,
        })
    }

    fn build_frozen_plan_for_mission(
        &self,
        ctx: &RequestContext,
        mission: &MissionSummary,
    ) -> AppResult<FrozenMissionPlan> {
        let snapshot = self
            .storage
            .get_snapshot_by_id(&mission.snapshot_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "HarnessSnapshot".to_string(),
                id: mission.snapshot_id.to_string(),
            })?;
        if snapshot.project_id != mission.project_id {
            return Err(AppError::PolicyViolation {
                rule: "SNAPSHOT_PROJECT_MISMATCH".to_string(),
                message: format!(
                    "Mission {} pinned snapshot {} does not belong to project {}",
                    mission.mission_id, mission.snapshot_id, mission.project_id
                ),
            });
        }

        let tasks = self.storage.list_tasks_for_mission(&mission.mission_id)?;
        let mut planned_specs = Vec::with_capacity(tasks.len());
        let mut runtime_diags: Vec<HarnessDiagnostic> = Vec::new();

        for t in &tasks {
            if let Some(ref gp) = t.graph_path {
                match self.validate_graph_definition_impl(
                    ctx,
                    ValidateGraphInput {
                        project_id: mission.project_id.clone(),
                        relative_path: Some(gp.clone()),
                        raw_json: None,
                        enforce_catalog: true,
                    },
                ) {
                    Ok(v) if v.status == ValidationStatus::Fail => {
                        runtime_diags.extend(v.diagnostics);
                    }
                    Ok(v) => {
                        if let (Some(pinned), Some(plan)) = (&t.graph_definition_digest, &v.plan) {
                            if pinned != &plan.definition_digest {
                                runtime_diags.push(HarnessDiagnostic {
                                    code: "TASK_GRAPH_DIGEST_DRIFT".to_string(),
                                    severity: gantry_domain::DiagnosticSeverity::Error,
                                    path: Some(gp.clone()),
                                    line: None,
                                    column: None,
                                    message: format!(
                                        "Task {} bound graph '{}' changed on disk since bind (expected {}, found {})",
                                        t.task_id, gp, pinned, plan.definition_digest
                                    ),
                                });
                            }
                        }
                    }
                    Err(e) => {
                        runtime_diags.push(HarnessDiagnostic {
                            code: "TASK_GRAPH_UNREADABLE".to_string(),
                            severity: gantry_domain::DiagnosticSeverity::Error,
                            path: Some(gp.clone()),
                            line: None,
                            column: None,
                            message: e.to_string(),
                        });
                    }
                }
            }
            planned_specs.push(PlannedTaskSpec {
                task_id: t.task_id.clone(),
                seq_no: t.seq_no,
                title: t.title.clone(),
                graph_ref: t.graph_path.clone(),
                graph_digest: t.graph_definition_digest.clone(),
                validator_id: t.validator_id.clone(),
                max_attempts: t.max_attempts,
            });
        }

        let mut frozen = build_and_validate_mission_plan(
            &mission.mission_id,
            &mission.project_id,
            &mission.snapshot_id,
            mission.plan_origin,
            &planned_specs,
        );
        if !runtime_diags.is_empty() {
            frozen.diagnostics.extend(runtime_diags);
            frozen.status = ValidationStatus::Fail;
        }
        Ok(frozen)
    }

    // ========================================================================
    // Orchestration: Start, Advance, Pause, Resume, Cancel, Retry, Recover
    // ========================================================================

    pub(crate) fn start_mission_impl(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        #[cfg(feature = "test-fault-injection")]
        {
            self.start_mission_inner(ctx, mission_id, None)
        }
        #[cfg(not(feature = "test-fault-injection"))]
        {
            self.start_mission_inner(ctx, mission_id)
        }
    }

    #[cfg(feature = "test-fault-injection")]
    pub fn start_mission_with_fault_hook(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
        fault_hook: &dyn LoopFaultHook,
    ) -> AppResult<MissionDetail> {
        self.start_mission_inner(ctx, mission_id, Some(fault_hook))
    }

    fn start_mission_inner(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
        #[cfg(feature = "test-fault-injection")] fault_hook: Option<&dyn LoopFaultHook>,
    ) -> AppResult<MissionDetail> {
        let req_payload = format!("start_mission:{}", mission_id);
        self.execute_idempotent(ctx, "start_mission", &req_payload, || {
            let mut mission = self.require_mission(mission_id)?;
            self.require_active_available_project(&mission.project_id, "start mission")?;
            if self
                .storage
                .get_snapshot_by_id(&mission.snapshot_id)?
                .is_none()
                || self
                    .storage
                    .get_latest_snapshot(&mission.project_id)?
                    .is_none()
            {
                return Err(AppError::PolicyViolation {
                    rule: "PROJECT_NOT_ONBOARDED".to_string(),
                    message: format!(
                        "PROJECT_NOT_ONBOARDED: project {} must complete Harness onboarding before starting Mission {}",
                        mission.project_id, mission.mission_id
                    ),
                });
            }

            if mission.status != MissionStatus::Requested {
                return Err(AppError::Conflict {
                    kind: "MISSION_ALREADY_STARTED".to_string(),
                    message: format!(
                        "Mission {mission_id} cannot be started from state {:?}",
                        mission.status
                    ),
                });
            }

            let owner_id = format!("loop:{}", ctx.correlation_id);
            let lock = MissionLockGuard::acquire(
                &*self.storage,
                &mission.project_id,
                mission_id,
                &owner_id,
            )?;

            if let Some((orphan_task, orphan_run)) =
                self.find_orphan_graph_run_for_mission(mission_id)?
            {
                let reason =
                    Self::orphan_diagnostic_reason(mission_id, &orphan_task.task_id, &orphan_run);
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "RecoveryRequiredDetected",
                    mission.mission_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": orphan_task.task_id,
                        "run_id": orphan_run.run_id,
                        "code": "ORPHAN_GRAPH_RUN_REQUIRES_INTERVENTION",
                        "reason": reason,
                    }),
                );
                self.record_audit(
                    ctx,
                    Some(&mission.project_id),
                    "loop.recovery.orphan_detected",
                    orphan_run.run_id.as_str(),
                    "DENY",
                    "NeedsIntervention",
                    &reason,
                );
                return Err(AppError::Conflict {
                    kind: "NEEDS_INTERVENTION".to_string(),
                    message: reason,
                });
            }

            // Phase: Requested -> Analyzing
            let now_str = UtcTimestamp::now().to_rfc3339_utc();
            mission = self.transition_mission_status(
                ctx,
                &mission,
                MissionStatus::Analyzing,
                Some("Analyzing pinned snapshot, tasks, and graph bindings"),
                MissionStatePatch {
                    mission_id: mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Analyzing,
                    plan_hash: None,
                    plan_frozen_at: None,
                    retries_used: None,
                    active_task_id: None,
                    pause_requested: Some(false),
                    paused_from_status: Some(None),
                    blocked_reason: Some(None),
                    last_error_code: Some(None),
                    last_error_message: Some(None),
                    fencing_token: Some(lock.fencing_token),
                    started_at: Some(Some(now_str.clone())),
                    completed_at: None,
                    now_utc: now_str.clone(),
                },
            )?;

            // Validate deterministic plan & graph bindings BEFORE entering Executing
            let frozen = self.build_frozen_plan_for_mission(ctx, &mission)?;
            if frozen.status == ValidationStatus::Fail {
                let err_msg = frozen
                    .diagnostics
                    .iter()
                    .map(|d| format!("[{}] {}", d.code, d.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                let _ = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Failed,
                    Some("Mission analysis/plan validation failed"),
                    MissionStatePatch {
                        mission_id: mission_id.clone(),
                        expected_version: None,
                        status: MissionStatus::Failed,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: None,
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: Some(Some("MISSION_PLAN_INVALID".to_string())),
                        last_error_message: Some(Some(err_msg)),
                        fencing_token: None,
                        started_at: None,
                        completed_at: Some(Some(ts.clone())),
                        now_utc: ts,
                    },
                );
                return Err(AppError::ValidationFailed {
                    message: format!("Mission {mission_id} failed preflight plan validation"),
                    diagnostics: frozen.diagnostics,
                });
            }

            // Phase: Analyzing -> Planning (freeze deterministic plan_hash)
            lock.verify()?;
            let plan_ts = UtcTimestamp::now().to_rfc3339_utc();
            mission = self.transition_mission_status(
                ctx,
                &mission,
                MissionStatus::Planning,
                Some("Freezing deterministic Task plan"),
                MissionStatePatch {
                    mission_id: mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Planning,
                    plan_hash: Some(Some(frozen.plan_hash.clone())),
                    plan_frozen_at: Some(Some(plan_ts.clone())),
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
                    now_utc: plan_ts,
                },
            )?;

            // Phase: Planning -> Executing
            lock.verify()?;
            let exec_ts = UtcTimestamp::now().to_rfc3339_utc();
            mission = self.transition_mission_status(
                ctx,
                &mission,
                MissionStatus::Executing,
                Some("Mission started"),
                MissionStatePatch {
                    mission_id: mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Executing,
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
                    now_utc: exec_ts,
                },
            )?;

            self.record_audit(
                ctx,
                Some(&mission.project_id),
                "mission.start",
                mission.mission_id.as_str(),
                "ALLOW",
                "Executing",
                mission.plan_hash.as_deref().unwrap_or(""),
            );
            self.emit_loop_event(
                ctx,
                &mission.project_id,
                "MissionStarted",
                mission.mission_id.as_str(),
                &json!({
                    "mission_id": mission.mission_id,
                    "plan_hash": mission.plan_hash,
                    "snapshot_id": mission.snapshot_id,
                }),
            );

            self.advance_mission_locked(
                ctx,
                mission_id,
                DEFAULT_MAX_ADVANCE_STEPS,
                &lock,
                #[cfg(feature = "test-fault-injection")]
                fault_hook,
            )
        })
    }

    pub(crate) fn advance_mission_impl(
        &self,
        ctx: &RequestContext,
        req: AdvanceMissionInput,
    ) -> AppResult<MissionDetail> {
        let payload = serde_json::to_string(&req).unwrap_or_default();
        self.execute_idempotent(ctx, "advance_mission", &payload, || {
            let mission = self.require_mission(&req.mission_id)?;
            if mission.status.is_terminal() {
                return self.get_mission_impl(ctx, &mission.mission_id);
            }
            if matches!(
                mission.status,
                MissionStatus::Paused | MissionStatus::Blocked
            ) {
                return Err(AppError::Conflict {
                    kind: "MISSION_NOT_ACTIVE".to_string(),
                    message: format!(
                        "Mission {} is in state {:?}; use resume or recovery instead of advance",
                        mission.mission_id, mission.status
                    ),
                });
            }
            if mission.status == MissionStatus::Requested {
                return Err(AppError::Conflict {
                    kind: "MISSION_NOT_STARTED".to_string(),
                    message: format!(
                        "Mission {} has not started yet; call mission start first",
                        mission.mission_id
                    ),
                });
            }
            self.require_active_available_project(&mission.project_id, "advance mission")?;

            let owner_id = format!("loop:{}", ctx.correlation_id);
            let lock = MissionLockGuard::acquire(
                &*self.storage,
                &mission.project_id,
                &mission.mission_id,
                &owner_id,
            )?;
            let ts = UtcTimestamp::now().to_rfc3339_utc();
            let _ = self
                .storage
                .update_mission_runtime_state(&MissionStatePatch {
                    mission_id: mission.mission_id.clone(),
                    expected_version: None,
                    status: mission.status,
                    plan_hash: None,
                    plan_frozen_at: None,
                    retries_used: None,
                    active_task_id: None,
                    pause_requested: None,
                    paused_from_status: None,
                    blocked_reason: None,
                    last_error_code: None,
                    last_error_message: None,
                    fencing_token: Some(lock.fencing_token),
                    started_at: None,
                    completed_at: None,
                    now_utc: ts,
                })?;

            let steps = req
                .max_steps
                .unwrap_or(DEFAULT_MAX_ADVANCE_STEPS)
                .clamp(1, 64);
            self.advance_mission_locked(
                ctx,
                &mission.mission_id,
                steps,
                &lock,
                #[cfg(feature = "test-fault-injection")]
                None,
            )
        })
    }

    fn advance_mission_locked(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
        max_steps: u32,
        lock: &MissionLockGuard<'_>,
        #[cfg(feature = "test-fault-injection")] fault_hook: Option<&dyn LoopFaultHook>,
    ) -> AppResult<MissionDetail> {
        for _step in 0..max_steps {
            lock.verify()?;
            let mut mission = self.require_mission(mission_id)?;
            if mission.status.is_terminal()
                || matches!(
                    mission.status,
                    MissionStatus::Paused | MissionStatus::Blocked
                )
            {
                break;
            }

            if mission.pause_requested {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                let prev = mission.status;
                self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Paused,
                    Some("Cooperative pause checkpoint reached"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Paused,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: None,
                        pause_requested: Some(false),
                        paused_from_status: Some(Some(prev)),
                        blocked_reason: None,
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "MissionPaused",
                    mission.mission_id.as_str(),
                    &json!({ "mission_id": mission.mission_id, "paused_from": prev.as_str() }),
                );
                break;
            }

            // Fail closed if ANY task on this Mission already has an unlinked orphan GraphRun.
            if let Some((orphan_task, orphan_run)) =
                self.find_orphan_graph_run_for_mission(mission_id)?
            {
                let _ = self.block_mission_on_orphan_graph_run(
                    ctx,
                    &mission,
                    &orphan_task,
                    &orphan_run,
                    lock,
                )?;
                break;
            }

            let tasks = self.storage.list_tasks_for_mission(mission_id)?;
            let next_task = tasks.iter().find(|t| !t.status.is_terminal());
            let Some(task) = next_task.cloned() else {
                // Every task has reached a terminal state.
                if matches!(
                    mission.status,
                    MissionStatus::Executing | MissionStatus::Validating
                ) {
                    let eval_ts = UtcTimestamp::now().to_rfc3339_utc();
                    mission = self.transition_mission_status(
                        ctx,
                        &mission,
                        MissionStatus::Evaluating,
                        Some("Evaluating final Mission outcome"),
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
                            now_utc: eval_ts,
                        },
                    )?;
                }
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                let all_completed =
                    !tasks.is_empty() && tasks.iter().all(|t| t.status == TaskStatus::Completed);
                if all_completed {
                    let _ = self.transition_mission_status(
                        ctx,
                        &mission,
                        MissionStatus::Completed,
                        Some("All ordered Tasks completed and validated"),
                        MissionStatePatch {
                            mission_id: mission.mission_id.clone(),
                            expected_version: Some(mission.version),
                            status: MissionStatus::Completed,
                            plan_hash: None,
                            plan_frozen_at: None,
                            retries_used: None,
                            active_task_id: Some(None),
                            pause_requested: None,
                            paused_from_status: None,
                            blocked_reason: Some(None),
                            last_error_code: Some(None),
                            last_error_message: Some(None),
                            fencing_token: None,
                            started_at: None,
                            completed_at: Some(Some(ts.clone())),
                            now_utc: ts,
                        },
                    )?;
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "MissionCompleted",
                        mission.mission_id.as_str(),
                        &json!({ "mission_id": mission.mission_id, "task_count": tasks.len() }),
                    );
                } else {
                    let any_cancelled = tasks.iter().any(|t| t.status == TaskStatus::Cancelled);
                    let terminal = if any_cancelled {
                        MissionStatus::Cancelled
                    } else {
                        MissionStatus::Failed
                    };
                    let _ = self.transition_mission_status(
                        ctx,
                        &mission,
                        terminal,
                        Some("Mission halted on non-completing task"),
                        MissionStatePatch {
                            mission_id: mission.mission_id.clone(),
                            expected_version: Some(mission.version),
                            status: terminal,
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
                            completed_at: Some(Some(ts.clone())),
                            now_utc: ts,
                        },
                    )?;
                }
                break;
            };

            let remaining_after_this = tasks
                .iter()
                .any(|t| t.task_id != task.task_id && !t.status.is_terminal());

            // Personal MVP sequential run gate: handle active Graph-free sequential task runs first.
            let seq_runs =
                self.list_sequential_task_runs_if_ready(Some(mission_id), Some(&task.task_id))?;
            if let Some(active_seq) = seq_runs.into_iter().find(|r| r.is_active) {
                match active_seq.status {
                    SequentialTaskRunStatus::Approved => {
                        let should_continue = self.execute_approved_sequential_run(
                            ctx,
                            &mut mission,
                            &task,
                            active_seq,
                            remaining_after_this,
                            None,
                            None,
                        )?;
                        if !should_continue {
                            break;
                        }
                        continue;
                    }
                    SequentialTaskRunStatus::Queued
                    | SequentialTaskRunStatus::WaitingApproval
                    | SequentialTaskRunStatus::NeedsIntervention => {
                        if mission.status != MissionStatus::Blocked {
                            let ts = UtcTimestamp::now().to_rfc3339_utc();
                            let reason = format!(
                                "Sequential Task '{}' execution '{}' is in state {:?}",
                                task.task_id, active_seq.exec_id, active_seq.status
                            );
                            if !task.status.is_terminal() && task.status != TaskStatus::Blocked {
                                let _ = self.transition_task_status(
                                    &task,
                                    TaskStatus::Blocked,
                                    TaskStatePatch {
                                        task_id: task.task_id.clone(),
                                        status: TaskStatus::Blocked,
                                        attempt_count: None,
                                        latest_run_id: None,
                                        latest_evaluation_id: None,
                                        latest_validation_report_id: None,
                                        blocked_reason: Some(Some(reason.clone())),
                                        last_error_code: None,
                                        last_error_message: None,
                                        now_utc: ts.clone(),
                                    },
                                )?;
                            }
                            let _ = self.transition_mission_status(
                                ctx,
                                &mission,
                                MissionStatus::Blocked,
                                Some(&reason),
                                MissionStatePatch {
                                    mission_id: mission.mission_id.clone(),
                                    expected_version: Some(mission.version),
                                    status: MissionStatus::Blocked,
                                    plan_hash: None,
                                    plan_frozen_at: None,
                                    retries_used: None,
                                    active_task_id: Some(Some(task.task_id.clone())),
                                    pause_requested: None,
                                    paused_from_status: None,
                                    blocked_reason: Some(Some(reason.clone())),
                                    last_error_code: None,
                                    last_error_message: None,
                                    fencing_token: None,
                                    started_at: None,
                                    completed_at: None,
                                    now_utc: ts,
                                },
                            )?;
                        }
                        break;
                    }
                    SequentialTaskRunStatus::RunningAgent
                    | SequentialTaskRunStatus::ValidatingHarness
                    | SequentialTaskRunStatus::RunningTest
                    | SequentialTaskRunStatus::WaitingCommitApproval
                    | SequentialTaskRunStatus::Committing => {
                        let ts = UtcTimestamp::now().to_rfc3339_utc();
                        let reason = format!(
                            "Active sequential run {} is in state {:?}; run recovery before advancing",
                            active_seq.exec_id, active_seq.status
                        );
                        if !task.status.is_terminal() && task.status != TaskStatus::Blocked {
                            let _ = self.transition_task_status(
                                &task,
                                TaskStatus::Blocked,
                                TaskStatePatch {
                                    task_id: task.task_id.clone(),
                                    status: TaskStatus::Blocked,
                                    attempt_count: None,
                                    latest_run_id: None,
                                    latest_evaluation_id: None,
                                    latest_validation_report_id: None,
                                    blocked_reason: Some(Some(reason.clone())),
                                    last_error_code: None,
                                    last_error_message: None,
                                    now_utc: ts.clone(),
                                },
                            )?;
                        }
                        if mission.status != MissionStatus::Blocked {
                            let _ = self.transition_mission_status(
                                ctx,
                                &mission,
                                MissionStatus::Blocked,
                                Some(&reason),
                                MissionStatePatch {
                                    mission_id: mission.mission_id.clone(),
                                    expected_version: Some(mission.version),
                                    status: MissionStatus::Blocked,
                                    plan_hash: None,
                                    plan_frozen_at: None,
                                    retries_used: None,
                                    active_task_id: Some(Some(task.task_id.clone())),
                                    pause_requested: None,
                                    paused_from_status: None,
                                    blocked_reason: Some(Some(reason.clone())),
                                    last_error_code: None,
                                    last_error_message: None,
                                    fencing_token: None,
                                    started_at: None,
                                    completed_at: None,
                                    now_utc: ts,
                                },
                            )?;
                        }
                        self.emit_loop_event(
                            ctx,
                            &mission.project_id,
                            "RecoveryRequiredDetected",
                            mission.mission_id.as_str(),
                            &json!({
                                "mission_id": mission.mission_id,
                                "task_id": task.task_id,
                                "exec_id": active_seq.exec_id,
                                "reason": reason,
                            }),
                        );
                        break;
                    }
                    SequentialTaskRunStatus::Completed
                    | SequentialTaskRunStatus::Failed
                    | SequentialTaskRunStatus::Cancelled => {}
                }
            }

            // Check if an active attempt already exists on this task (crash / approval wait / anti-duplication guard).
            let attempts = self.storage.list_task_attempts_for_task(&task.task_id)?;
            if let Some(active_attempt) = attempts.iter().find(|a| a.is_active) {
                let run_detail = self.get_graph_run_impl(ctx, &active_attempt.run_id)?;
                if matches!(
                    run_detail.run.status,
                    GraphRunStatus::Succeeded
                        | GraphRunStatus::Failed
                        | GraphRunStatus::WaitingApproval
                        | GraphRunStatus::NeedsIntervention
                        | GraphRunStatus::Cancelled
                ) {
                    let should_continue = self.finalize_and_evaluate_attempt(
                        ctx,
                        &mut mission,
                        &task,
                        active_attempt,
                        &run_detail,
                        remaining_after_this,
                        lock,
                    )?;
                    if !should_continue {
                        break;
                    }
                    continue;
                } else {
                    // Active attempt's GraphRun was interrupted or is in progress; block cleanly without creating a 2nd attempt.
                    let ts = UtcTimestamp::now().to_rfc3339_utc();
                    let reason = format!(
                        "Active attempt {} GraphRun {} is in state {:?}; run recovery before advancing",
                        active_attempt.attempt_no, active_attempt.run_id, run_detail.run.status
                    );
                    let _ = self.transition_task_status(
                        &task,
                        TaskStatus::Blocked,
                        TaskStatePatch {
                            task_id: task.task_id.clone(),
                            status: TaskStatus::Blocked,
                            attempt_count: None,
                            latest_run_id: Some(Some(active_attempt.run_id.clone())),
                            latest_evaluation_id: None,
                            latest_validation_report_id: None,
                            blocked_reason: Some(Some(reason.clone())),
                            last_error_code: None,
                            last_error_message: None,
                            now_utc: ts.clone(),
                        },
                    )?;
                    let _ = self.transition_mission_status(
                        ctx,
                        &mission,
                        MissionStatus::Blocked,
                        Some(&reason),
                        MissionStatePatch {
                            mission_id: mission.mission_id.clone(),
                            expected_version: Some(mission.version),
                            status: MissionStatus::Blocked,
                            plan_hash: None,
                            plan_frozen_at: None,
                            retries_used: None,
                            active_task_id: Some(Some(task.task_id.clone())),
                            pause_requested: None,
                            paused_from_status: None,
                            blocked_reason: Some(Some(reason.clone())),
                            last_error_code: None,
                            last_error_message: None,
                            fencing_token: None,
                            started_at: None,
                            completed_at: None,
                            now_utc: ts,
                        },
                    )?;
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "RecoveryRequiredDetected",
                        mission.mission_id.as_str(),
                        &json!({
                            "mission_id": mission.mission_id,
                            "task_id": task.task_id,
                            "run_id": active_attempt.run_id,
                            "reason": reason,
                        }),
                    );
                    break;
                }
            }

            // Ensure Mission is in Executing before launching a new attempt.
            if mission.status != MissionStatus::Executing {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                mission = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Executing,
                    Some("Dispatching next Task attempt"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Executing,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(Some(task.task_id.clone())),
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: Some(None),
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
            } else {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                mission = self
                    .storage
                    .update_mission_runtime_state(&MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: mission.status,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(Some(task.task_id.clone())),
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    })?;
            }

            let Some(graph_path) = task.graph_path.clone() else {
                let next_attempt_no = task.attempt_count + 1;
                if next_attempt_no > task.max_attempts {
                    let ts = UtcTimestamp::now().to_rfc3339_utc();
                    let msg = format!(
                        "Task {} exceeded max_attempts ({}/{})",
                        task.task_id, task.attempt_count, task.max_attempts
                    );
                    let _ = self.transition_task_status(
                        &task,
                        TaskStatus::Failed,
                        TaskStatePatch {
                            task_id: task.task_id.clone(),
                            status: TaskStatus::Failed,
                            attempt_count: None,
                            latest_run_id: None,
                            latest_evaluation_id: None,
                            latest_validation_report_id: None,
                            blocked_reason: None,
                            last_error_code: Some(Some("RETRY_BUDGET_EXHAUSTED".to_string())),
                            last_error_message: Some(Some(msg.clone())),
                            now_utc: ts.clone(),
                        },
                    )?;
                    let _ = self.transition_mission_status(
                        ctx,
                        &mission,
                        MissionStatus::Failed,
                        Some(&msg),
                        MissionStatePatch {
                            mission_id: mission.mission_id.clone(),
                            expected_version: Some(mission.version),
                            status: MissionStatus::Failed,
                            plan_hash: None,
                            plan_frozen_at: None,
                            retries_used: None,
                            active_task_id: Some(None),
                            pause_requested: None,
                            paused_from_status: None,
                            blocked_reason: None,
                            last_error_code: Some(Some("RETRY_BUDGET_EXHAUSTED".to_string())),
                            last_error_message: Some(Some(msg.clone())),
                            fencing_token: None,
                            started_at: None,
                            completed_at: Some(Some(ts.clone())),
                            now_utc: ts,
                        },
                    )?;
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "TaskFailed",
                        task.task_id.as_str(),
                        &json!({
                            "mission_id": mission.mission_id,
                            "task_id": task.task_id,
                            "reason": msg,
                        }),
                    );
                    break;
                }
                let _ = self.prepare_sequential_task_approval(
                    ctx,
                    &mut mission,
                    &task,
                    next_attempt_no,
                )?;
                break;
            };

            // Re-verify graph digest against bound pin before executing.
            let pre_check = self.validate_graph_definition_impl(
                ctx,
                ValidateGraphInput {
                    project_id: mission.project_id.clone(),
                    relative_path: Some(graph_path.clone()),
                    raw_json: None,
                    enforce_catalog: true,
                },
            )?;
            if pre_check.status == ValidationStatus::Fail {
                let msg = pre_check
                    .diagnostics
                    .iter()
                    .map(|d| format!("[{}] {}", d.code, d.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                let code = pre_check
                    .diagnostics
                    .first()
                    .map(|d| d.code.clone())
                    .unwrap_or_else(|| "GRAPH_VALIDATION_FAILED".to_string());
                self.record_pre_run_failure(ctx, &mission, &task, &code, &msg)?;
                break;
            }
            if let (Some(pinned), Some(plan)) = (&task.graph_definition_digest, &pre_check.plan) {
                if pinned != &plan.definition_digest {
                    self.record_pre_run_failure(
                        ctx,
                        &mission,
                        &task,
                        "TASK_GRAPH_DIGEST_DRIFT",
                        &format!(
                            "Bound graph '{}' changed on disk (pinned {}, current {})",
                            graph_path, pinned, plan.definition_digest
                        ),
                    )?;
                    break;
                }
            }

            let next_attempt_no = task.attempt_count + 1;
            if next_attempt_no > task.max_attempts {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                let msg = format!(
                    "Task {} exceeded max_attempts ({}/{})",
                    task.task_id, task.attempt_count, task.max_attempts
                );
                let _ = self.transition_task_status(
                    &task,
                    TaskStatus::Failed,
                    TaskStatePatch {
                        task_id: task.task_id.clone(),
                        status: TaskStatus::Failed,
                        attempt_count: None,
                        latest_run_id: None,
                        latest_evaluation_id: None,
                        latest_validation_report_id: None,
                        blocked_reason: None,
                        last_error_code: Some(Some("RETRY_BUDGET_EXHAUSTED".to_string())),
                        last_error_message: Some(Some(msg.clone())),
                        now_utc: ts.clone(),
                    },
                )?;
                let _ = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Failed,
                    Some(&msg),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Failed,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(None),
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: Some(Some("RETRY_BUDGET_EXHAUSTED".to_string())),
                        last_error_message: Some(Some(msg.clone())),
                        fencing_token: None,
                        started_at: None,
                        completed_at: Some(Some(ts.clone())),
                        now_utc: ts,
                    },
                )?;
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "TaskFailed",
                    task.task_id.as_str(),
                    &json!({ "task_id": task.task_id, "reason": "RETRY_BUDGET_EXHAUSTED" }),
                );
                break;
            }

            // Transition Task Pending|Retrying|Blocked -> Queued -> Running (short DB writes before external GraphRun).
            let mut task_cur = task.clone();
            if task_cur.status == TaskStatus::Pending
                || task_cur.status == TaskStatus::Retrying
                || task_cur.status == TaskStatus::Blocked
            {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                task_cur = self.transition_task_status(
                    &task_cur,
                    TaskStatus::Queued,
                    TaskStatePatch {
                        task_id: task_cur.task_id.clone(),
                        status: TaskStatus::Queued,
                        attempt_count: Some(next_attempt_no),
                        latest_run_id: None,
                        latest_evaluation_id: None,
                        latest_validation_report_id: None,
                        blocked_reason: Some(None),
                        last_error_code: Some(None),
                        last_error_message: Some(None),
                        now_utc: ts,
                    },
                )?;
            }
            let ts_run = UtcTimestamp::now().to_rfc3339_utc();
            task_cur = self.transition_task_status(
                &task_cur,
                TaskStatus::Running,
                TaskStatePatch {
                    task_id: task_cur.task_id.clone(),
                    status: TaskStatus::Running,
                    attempt_count: Some(next_attempt_no),
                    latest_run_id: None,
                    latest_evaluation_id: None,
                    latest_validation_report_id: None,
                    blocked_reason: None,
                    last_error_code: None,
                    last_error_message: None,
                    now_utc: ts_run,
                },
            )?;

            self.emit_loop_event(
                ctx,
                &mission.project_id,
                "TaskStarted",
                task_cur.task_id.as_str(),
                &json!({
                    "mission_id": mission.mission_id,
                    "task_id": task_cur.task_id,
                    "attempt_no": next_attempt_no,
                    "graph_path": graph_path,
                }),
            );

            // Dispatch individual GraphRun through the existing Graph Runtime (NO DB write transaction held!).
            let graph_ctx = RequestContext {
                actor: ctx.actor.clone(),
                client_id: ctx.client_id.clone(),
                correlation_id: CorrelationId::new(),
                idempotency_key: Some(format!(
                    "loop:{}:{}:att:{}",
                    mission.mission_id, task_cur.task_id, next_attempt_no
                )),
            };
            let run_res = self.start_graph_run_impl(
                &graph_ctx,
                StartGraphRunInput {
                    project_id: mission.project_id.clone(),
                    task_id: Some(task_cur.task_id.clone()),
                    relative_path: Some(graph_path),
                    raw_json: None,
                    inputs: task_cur.graph_inputs.clone(),
                    granted_permissions: task_cur.granted_permissions.clone(),
                },
            );

            match run_res {
                Ok(run_detail) => {
                    #[cfg(feature = "test-fault-injection")]
                    if let Some(hook) = fault_hook {
                        hook.check(LoopFaultPoint::AfterGraphRunBeforeInsertTaskAttempt)?;
                    }
                    let link_ts = UtcTimestamp::now().to_rfc3339_utc();
                    let attempt_id = TaskAttemptId::new();
                    let attempt = self.storage.insert_task_attempt(&NewTaskAttemptRow {
                        attempt_id,
                        mission_id: mission.mission_id.clone(),
                        task_id: task_cur.task_id.clone(),
                        attempt_no: next_attempt_no,
                        run_id: run_detail.run.run_id.clone(),
                        status: "Running".to_string(),
                        now_utc: link_ts.clone(),
                    })?;
                    task_cur = self.storage.update_task_runtime_state(&TaskStatePatch {
                        task_id: task_cur.task_id.clone(),
                        status: task_cur.status,
                        attempt_count: Some(next_attempt_no),
                        latest_run_id: Some(Some(run_detail.run.run_id.clone())),
                        latest_evaluation_id: None,
                        latest_validation_report_id: None,
                        blocked_reason: None,
                        last_error_code: None,
                        last_error_message: None,
                        now_utc: link_ts,
                    })?;
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "GraphRunLinked",
                        run_detail.run.run_id.as_str(),
                        &json!({
                            "mission_id": mission.mission_id,
                            "task_id": task_cur.task_id,
                            "attempt_id": attempt.attempt_id,
                            "attempt_no": next_attempt_no,
                            "run_id": run_detail.run.run_id,
                        }),
                    );

                    let should_continue = self.finalize_and_evaluate_attempt(
                        ctx,
                        &mut mission,
                        &task_cur,
                        &attempt,
                        &run_detail,
                        remaining_after_this,
                        lock,
                    )?;
                    if !should_continue {
                        break;
                    }
                }
                Err(err) => {
                    if let Some(orphan_run) = self
                        .storage
                        .list_orphan_graph_runs_for_task(&task_cur.task_id)?
                        .into_iter()
                        .next()
                    {
                        let _ = self.block_mission_on_orphan_graph_run(
                            ctx,
                            &mission,
                            &task_cur,
                            &orphan_run,
                            lock,
                        )?;
                        break;
                    }
                    // Graph Runtime rejected launch before creating a GraphRun row (e.g. ValidationFailed).
                    let code = match &err {
                        AppError::ValidationFailed { diagnostics, .. } => diagnostics
                            .first()
                            .map(|d| d.code.clone())
                            .unwrap_or_else(|| "GRAPH_START_VALIDATION_FAILED".to_string()),
                        AppError::PolicyViolation { rule, .. } => rule.clone(),
                        AppError::Conflict { kind, .. } => kind.clone(),
                        _ => "GRAPH_START_FAILED".to_string(),
                    };
                    self.record_pre_run_failure(ctx, &mission, &task_cur, &code, &err.to_string())?;
                    break;
                }
            }
        }

        self.get_mission_impl(ctx, mission_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_and_evaluate_attempt(
        &self,
        ctx: &RequestContext,
        mission: &mut MissionSummary,
        task: &TaskRecord,
        attempt: &TaskAttemptRecord,
        run_detail: &GraphRunDetail,
        has_remaining_tasks: bool,
        lock: &MissionLockGuard<'_>,
    ) -> AppResult<bool> {
        lock.verify()?;
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let mut task_cur = task.clone();
        if run_detail.run.status == GraphRunStatus::WaitingApproval {
            let reason = "Waiting for explicit GraphRun approval".to_string();
            let _ = self.storage.update_task_attempt(&TaskAttemptPatch {
                attempt_id: attempt.attempt_id.clone(),
                status: "WaitingApproval".to_string(),
                is_active: Some(true),
                validation_report_id: None,
                validation_status: None,
                validation_digest: None,
                evaluation_id: None,
                retry_safety_decision: None,
                retry_safety_reason: None,
                retry_safety_evidence_json: None,
                error_code: None,
                error_message: None,
                finished_at: Some(None),
                now_utc: now_str.clone(),
            })?;
            let task_patch = TaskStatePatch {
                task_id: task_cur.task_id.clone(),
                status: TaskStatus::Blocked,
                attempt_count: None,
                latest_run_id: Some(Some(run_detail.run.run_id.clone())),
                latest_evaluation_id: None,
                latest_validation_report_id: None,
                blocked_reason: Some(Some(reason.clone())),
                last_error_code: None,
                last_error_message: None,
                now_utc: now_str.clone(),
            };
            task_cur = if task_cur.status != TaskStatus::Blocked {
                self.transition_task_status(&task_cur, TaskStatus::Blocked, task_patch)?
            } else {
                self.storage.update_task_runtime_state(&task_patch)?
            };
            let mission_patch = MissionStatePatch {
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
                last_error_code: None,
                last_error_message: None,
                fencing_token: None,
                started_at: None,
                completed_at: None,
                now_utc: now_str,
            };
            *mission = if mission.status != MissionStatus::Blocked {
                self.transition_mission_status(
                    ctx,
                    mission,
                    MissionStatus::Blocked,
                    Some(&reason),
                    mission_patch,
                )?
            } else {
                self.storage.update_mission_runtime_state(&mission_patch)?
            };
            self.emit_loop_event(
                ctx,
                &mission.project_id,
                "ApprovalWaiting",
                run_detail.run.run_id.as_str(),
                &json!({
                    "mission_id": mission.mission_id,
                    "task_id": task_cur.task_id,
                    "run_id": run_detail.run.run_id,
                }),
            );
            self.emit_loop_event(
                ctx,
                &mission.project_id,
                "TaskBlocked",
                task_cur.task_id.as_str(),
                &json!({
                    "mission_id": mission.mission_id,
                    "task_id": task_cur.task_id,
                    "reason_code": "APPROVAL_WAITING",
                    "summary": reason,
                }),
            );
            return Ok(false);
        }

        if matches!(task_cur.status, TaskStatus::Blocked | TaskStatus::Queued) {
            task_cur = self.transition_task_status(
                &task_cur,
                TaskStatus::Running,
                TaskStatePatch {
                    task_id: task_cur.task_id.clone(),
                    status: TaskStatus::Running,
                    attempt_count: None,
                    latest_run_id: Some(Some(run_detail.run.run_id.clone())),
                    latest_evaluation_id: None,
                    latest_validation_report_id: None,
                    blocked_reason: Some(None),
                    last_error_code: None,
                    last_error_message: None,
                    now_utc: now_str.clone(),
                },
            )?;
        }

        match run_detail.run.status {
            GraphRunStatus::Succeeded => {
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "GraphRunCompleted",
                    run_detail.run.run_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": task_cur.task_id,
                        "run_id": run_detail.run.run_id,
                    }),
                );
            }
            GraphRunStatus::Failed => {
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "GraphRunFailed",
                    run_detail.run.run_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": task_cur.task_id,
                        "run_id": run_detail.run.run_id,
                        "error_code": run_detail.run.error_code,
                    }),
                );
            }
            _ => {}
        }

        // Validating phase (REV-01) when GraphRun Succeeded.
        let mut val_report_id: Option<ValidationReportId> = None;
        let mut val_status: Option<ValidationStatus> = None;
        let mut val_digest: Option<String> = None;
        let mut validation_error_note: Option<String> = None;

        if run_detail.run.status == GraphRunStatus::Succeeded {
            *mission = self.transition_mission_status(
                ctx,
                mission,
                MissionStatus::Validating,
                Some("Running authoritative ValidatorPort"),
                MissionStatePatch {
                    mission_id: mission.mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Validating,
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
                    now_utc: now_str.clone(),
                },
            )?;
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
                    now_utc: now_str.clone(),
                },
            )?;

            // Avoid duplicate identical validation if the GraphRun already ran the exact same validator_id (§7.1).
            let existing_reports = self
                .storage
                .list_run_validation_reports_for_run(&run_detail.run.run_id)?;
            if mission.execution_policy.skip_duplicate_same_validator {
                if let Some(reused) = existing_reports
                    .iter()
                    .find(|r| r.validator_id == task_cur.validator_id)
                {
                    val_report_id = Some(reused.report_id.clone());
                    val_status = Some(reused.status);
                    val_digest = Some(reused.report_digest.clone());
                }
            }

            if val_report_id.is_none() {
                let project = self.require_project(&mission.project_id)?;
                let target_files: Vec<ValidationFileInput> = self
                    .fs
                    .scan_harness_files(&project.root_path)?
                    .into_iter()
                    .map(|f| ValidationFileInput {
                        relative_path: f.relative_path,
                        bytes: f.bytes,
                    })
                    .collect();

                let mut subject_payload = task_cur.validation_payload.clone();
                if let Some(obj) = subject_payload.as_object_mut() {
                    if !obj.contains_key("data") {
                        let node_outputs: serde_json::Map<String, Value> = run_detail
                            .node_executions
                            .iter()
                            .filter_map(|ne| {
                                ne.output_json.clone().map(|out| (ne.node_id.clone(), out))
                            })
                            .collect();
                        obj.insert(
                            "data".to_string(),
                            json!({
                                "run_id": run_detail.run.run_id,
                                "nodes": node_outputs,
                            }),
                        );
                    }
                }

                match LoopValidatingRunner::execute_validating_phase(
                    self.validator.as_ref(),
                    &LoopValidationInput {
                        project_id: mission.project_id.clone(),
                        mission_id: mission.mission_id.clone(),
                        task_id: Some(task_cur.task_id.clone()),
                        correlation_id: ctx.correlation_id.clone(),
                        validator_id: task_cur.validator_id.clone(),
                        adapter_profile: project.adapter_profile,
                        target_files,
                        subject_payload,
                    },
                ) {
                    Ok(outcome) => {
                        let report_id = ValidationReportId::new();
                        let val_ts = UtcTimestamp::now().to_rfc3339_utc();
                        self.storage
                            .insert_run_validation_report(&NewRunValidationReportRow {
                                report_id: report_id.clone(),
                                project_id: mission.project_id.clone(),
                                run_id: run_detail.run.run_id.clone(),
                                validator_id: outcome.result.validator_id.clone(),
                                status: outcome.result.status,
                                violations_json: serde_json::to_string(&outcome.result.diagnostics)
                                    .unwrap_or_else(|_| "[]".to_string()),
                                report_digest: outcome.result.report_digest.clone(),
                                created_at: val_ts,
                            })?;
                        val_report_id = Some(report_id.clone());
                        val_status = Some(outcome.result.status);
                        val_digest = Some(outcome.result.report_digest.clone());
                        self.emit_loop_event(
                            ctx,
                            &mission.project_id,
                            "TaskValidated",
                            task_cur.task_id.as_str(),
                            &json!({
                                "mission_id": mission.mission_id,
                                "task_id": task_cur.task_id,
                                "run_id": run_detail.run.run_id,
                                "report_id": report_id,
                                "status": outcome.result.status.as_str(),
                                "report_digest": outcome.result.report_digest,
                            }),
                        );
                    }
                    Err(e) => {
                        validation_error_note = Some(e.to_string());
                    }
                }
            }
        }

        // Derive persisted RetrySafetyAssessment BEFORE evaluation.
        let evidence =
            build_retry_safety_evidence(run_detail, val_status == Some(ValidationStatus::Fail));
        let retry_safety = assess_retry_safety(&evidence);

        // Transition Mission -> Evaluating when applicable.
        if matches!(
            mission.status,
            MissionStatus::Executing | MissionStatus::Validating
        ) {
            let eval_ts = UtcTimestamp::now().to_rfc3339_utc();
            *mission = self.transition_mission_status(
                ctx,
                mission,
                MissionStatus::Evaluating,
                Some("Evaluating Task attempt outcome and retry safety"),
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
                    now_utc: eval_ts,
                },
            )?;
        }

        let decision = evaluate_task_attempt(&EvaluationInput {
            run_id: Some(run_detail.run.run_id.clone()),
            run_status: Some(run_detail.run.status),
            graph_error_code: run_detail.run.error_code.clone(),
            graph_error_message: validation_error_note
                .or_else(|| run_detail.run.error_message.clone()),
            validator_status: val_status,
            validator_report_digest: val_digest.clone(),
            task_id: task_cur.task_id.clone(),
            attempt_no: attempt.attempt_no,
            task_max_attempts: task_cur.max_attempts,
            mission_retry_budget: mission.retry_budget,
            mission_retries_used: mission.retries_used,
            has_remaining_tasks,
            retry_safety: retry_safety.clone(),
        });

        // Persist LoopEvaluation + LoopEvaluationDetails + update TaskAttempt.
        let evaluation_id = EvaluationId::new();
        let ev_ts = UtcTimestamp::now().to_rfc3339_utc();
        let combined_evidence = json!({
            "retry_safety": &retry_safety,
            "raw_evidence": &evidence,
            "validation_report_id": &val_report_id,
            "validation_status": val_status.map(|s| s.as_str()),
            "validation_digest": &val_digest,
        });
        let eval_rec = self.storage.insert_loop_evaluation(&NewLoopEvaluationRow {
            evaluation_id: evaluation_id.clone(),
            mission_id: mission.mission_id.clone(),
            task_id: Some(task_cur.task_id.clone()),
            attempt_no: attempt.attempt_no,
            verdict: decision.verdict,
            summary: decision.summary.clone(),
            evidence_json: combined_evidence.to_string(),
            evaluated_at: ev_ts.clone(),
            run_id: Some(run_detail.run.run_id.clone()),
            attempt_id: Some(attempt.attempt_id.clone()),
            validation_report_id: val_report_id.clone(),
            validation_status: val_status,
            validation_digest: val_digest.clone(),
            retry_safety_decision: retry_safety.decision,
            retry_allowed: decision.retry_allowed,
            retry_reason: decision.retry_reason.clone(),
            reason_code: decision.reason_code.clone(),
            stage: decision.stage.clone(),
            next_mission_status: decision.next_mission_status,
            next_task_status: decision.next_task_status,
        })?;

        let keep_attempt_active = matches!(
            run_detail.run.status,
            GraphRunStatus::WaitingApproval | GraphRunStatus::NeedsIntervention
        );
        let attempt_status = match run_detail.run.status {
            GraphRunStatus::WaitingApproval => "WaitingApproval",
            GraphRunStatus::NeedsIntervention => "NeedsIntervention",
            GraphRunStatus::Cancelled => "Cancelled",
            _ if decision.verdict == EvaluationVerdict::Pass => "Completed",
            _ if decision.verdict == EvaluationVerdict::RetryableFailure => "RetryableFailure",
            _ if decision.verdict == EvaluationVerdict::EscalationRequired => "Blocked",
            _ => "Failed",
        };
        let _ = self.storage.update_task_attempt(&TaskAttemptPatch {
            attempt_id: attempt.attempt_id.clone(),
            status: attempt_status.to_string(),
            is_active: Some(keep_attempt_active),
            validation_report_id: Some(val_report_id.clone()),
            validation_status: Some(val_status),
            validation_digest: Some(val_digest.clone()),
            evaluation_id: Some(Some(eval_rec.evaluation_id.clone())),
            retry_safety_decision: Some(Some(retry_safety.decision)),
            retry_safety_reason: Some(Some(retry_safety.reason.clone())),
            retry_safety_evidence_json: Some(Some(
                serde_json::to_string(&evidence).unwrap_or_else(|_| "{}".to_string()),
            )),
            error_code: Some(Some(decision.reason_code.clone())),
            error_message: Some(Some(decision.summary.clone())),
            finished_at: if keep_attempt_active {
                Some(None)
            } else {
                Some(Some(ev_ts.clone()))
            },
            now_utc: ev_ts.clone(),
        })?;

        self.emit_loop_event(
            ctx,
            &mission.project_id,
            "TaskEvaluated",
            task_cur.task_id.as_str(),
            &json!({
                "mission_id": mission.mission_id,
                "task_id": task_cur.task_id,
                "attempt_no": attempt.attempt_no,
                "evaluation_id": eval_rec.evaluation_id,
                "verdict": eval_rec.verdict.as_str(),
                "reason_code": eval_rec.reason_code,
                "retry_safety": retry_safety.decision.as_str(),
                "retry_allowed": eval_rec.retry_allowed,
            }),
        );

        // Apply Task & Mission transition per EvaluationDecision.
        match decision.verdict {
            EvaluationVerdict::Pass => {
                let _ = self.transition_task_status(
                    &task_cur,
                    TaskStatus::Completed,
                    TaskStatePatch {
                        task_id: task_cur.task_id.clone(),
                        status: TaskStatus::Completed,
                        attempt_count: None,
                        latest_run_id: Some(Some(run_detail.run.run_id.clone())),
                        latest_evaluation_id: Some(Some(eval_rec.evaluation_id.clone())),
                        latest_validation_report_id: Some(val_report_id.clone()),
                        blocked_reason: Some(None),
                        last_error_code: Some(None),
                        last_error_message: Some(None),
                        now_utc: ev_ts.clone(),
                    },
                )?;
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "TaskCompleted",
                    task_cur.task_id.as_str(),
                    &json!({ "task_id": task_cur.task_id, "run_id": run_detail.run.run_id }),
                );
                if has_remaining_tasks {
                    *mission = self.transition_mission_status(
                        ctx,
                        mission,
                        MissionStatus::Executing,
                        Some("Proceeding to next ordered Task"),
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
                            now_utc: ev_ts,
                        },
                    )?;
                    Ok(true)
                } else {
                    *mission = self.transition_mission_status(
                        ctx,
                        mission,
                        MissionStatus::Completed,
                        Some("All Mission Tasks completed and validated"),
                        MissionStatePatch {
                            mission_id: mission.mission_id.clone(),
                            expected_version: Some(mission.version),
                            status: MissionStatus::Completed,
                            plan_hash: None,
                            plan_frozen_at: None,
                            retries_used: None,
                            active_task_id: Some(None),
                            pause_requested: None,
                            paused_from_status: None,
                            blocked_reason: Some(None),
                            last_error_code: Some(None),
                            last_error_message: Some(None),
                            fencing_token: None,
                            started_at: None,
                            completed_at: Some(Some(ev_ts.clone())),
                            now_utc: ev_ts,
                        },
                    )?;
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "MissionCompleted",
                        mission.mission_id.as_str(),
                        &json!({ "mission_id": mission.mission_id }),
                    );
                    self.record_audit(
                        ctx,
                        Some(&mission.project_id),
                        "mission.complete",
                        mission.mission_id.as_str(),
                        "ALLOW",
                        "Completed",
                        val_digest.as_deref().unwrap_or(""),
                    );
                    Ok(false)
                }
            }
            EvaluationVerdict::RetryableFailure => {
                let _ = self.transition_task_status(
                    &task_cur,
                    TaskStatus::Retrying,
                    TaskStatePatch {
                        task_id: task_cur.task_id.clone(),
                        status: TaskStatus::Retrying,
                        attempt_count: None,
                        latest_run_id: Some(Some(run_detail.run.run_id.clone())),
                        latest_evaluation_id: Some(Some(eval_rec.evaluation_id.clone())),
                        latest_validation_report_id: Some(val_report_id),
                        blocked_reason: None,
                        last_error_code: Some(Some(decision.reason_code.clone())),
                        last_error_message: Some(Some(decision.summary.clone())),
                        now_utc: ev_ts.clone(),
                    },
                )?;
                let next_retries_used = mission.retries_used + 1;
                *mission = self.transition_mission_status(
                    ctx,
                    mission,
                    MissionStatus::Retrying,
                    Some(&decision.retry_reason),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Retrying,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: Some(next_retries_used),
                        active_task_id: Some(Some(task_cur.task_id.clone())),
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: Some(Some(decision.reason_code.clone())),
                        last_error_message: Some(Some(decision.summary.clone())),
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ev_ts.clone(),
                    },
                )?;
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "TaskRetryScheduled",
                    task_cur.task_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": task_cur.task_id,
                        "next_attempt_no": attempt.attempt_no + 1,
                        "retries_used": next_retries_used,
                        "retry_safety": retry_safety.decision.as_str(),
                    }),
                );
                self.record_audit(
                    ctx,
                    Some(&mission.project_id),
                    "loop.retry.scheduled",
                    task_cur.task_id.as_str(),
                    "ALLOW",
                    "SafeToRetry",
                    &decision.reason_code,
                );

                // Respect cooperative pause request at retry boundary before starting next attempt.
                if mission.pause_requested {
                    return Ok(true);
                }
                *mission = self.transition_mission_status(
                    ctx,
                    mission,
                    MissionStatus::Executing,
                    Some("Dispatching scheduled Task retry attempt"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Executing,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(Some(task_cur.task_id.clone())),
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ev_ts,
                    },
                )?;
                Ok(true)
            }
            EvaluationVerdict::EscalationRequired => {
                let task_patch = TaskStatePatch {
                    task_id: task_cur.task_id.clone(),
                    status: TaskStatus::Blocked,
                    attempt_count: None,
                    latest_run_id: Some(Some(run_detail.run.run_id.clone())),
                    latest_evaluation_id: Some(Some(eval_rec.evaluation_id.clone())),
                    latest_validation_report_id: Some(val_report_id),
                    blocked_reason: Some(Some(decision.summary.clone())),
                    last_error_code: Some(Some(decision.reason_code.clone())),
                    last_error_message: Some(Some(decision.summary.clone())),
                    now_utc: ev_ts.clone(),
                };
                if task_cur.status != TaskStatus::Blocked {
                    let _ =
                        self.transition_task_status(&task_cur, TaskStatus::Blocked, task_patch)?;
                } else {
                    let _ = self.storage.update_task_runtime_state(&task_patch)?;
                }
                let mission_patch = MissionStatePatch {
                    mission_id: mission.mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Blocked,
                    plan_hash: None,
                    plan_frozen_at: None,
                    retries_used: None,
                    active_task_id: Some(Some(task_cur.task_id.clone())),
                    pause_requested: None,
                    paused_from_status: None,
                    blocked_reason: Some(Some(decision.summary.clone())),
                    last_error_code: Some(Some(decision.reason_code.clone())),
                    last_error_message: Some(Some(decision.summary.clone())),
                    fencing_token: None,
                    started_at: None,
                    completed_at: None,
                    now_utc: ev_ts,
                };
                *mission = if mission.status != MissionStatus::Blocked {
                    self.transition_mission_status(
                        ctx,
                        mission,
                        MissionStatus::Blocked,
                        Some(&decision.summary),
                        mission_patch,
                    )?
                } else {
                    self.storage.update_mission_runtime_state(&mission_patch)?
                };
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "RetryDenied",
                    task_cur.task_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": task_cur.task_id,
                        "decision": retry_safety.decision.as_str(),
                        "reason_code": retry_safety.reason_code,
                        "reason": retry_safety.reason,
                    }),
                );
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "RecoveryRequiredDetected",
                    mission.mission_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": task_cur.task_id,
                        "run_id": run_detail.run.run_id,
                        "reason": decision.summary,
                    }),
                );
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "TaskBlocked",
                    task_cur.task_id.as_str(),
                    &json!({
                        "task_id": task_cur.task_id,
                        "reason_code": decision.reason_code,
                        "reason": decision.summary,
                    }),
                );
                self.record_audit(
                    ctx,
                    Some(&mission.project_id),
                    "loop.retry.denied",
                    task_cur.task_id.as_str(),
                    "DENY",
                    retry_safety.decision.as_str(),
                    &retry_safety.reason_code,
                );
                Ok(false)
            }
            EvaluationVerdict::TerminalFailure => {
                let target_task = decision.next_task_status;
                let target_mission = decision.next_mission_status;
                let _ = self.transition_task_status(
                    &task_cur,
                    target_task,
                    TaskStatePatch {
                        task_id: task_cur.task_id.clone(),
                        status: target_task,
                        attempt_count: None,
                        latest_run_id: Some(Some(run_detail.run.run_id.clone())),
                        latest_evaluation_id: Some(Some(eval_rec.evaluation_id.clone())),
                        latest_validation_report_id: Some(val_report_id),
                        blocked_reason: None,
                        last_error_code: Some(Some(decision.reason_code.clone())),
                        last_error_message: Some(Some(decision.summary.clone())),
                        now_utc: ev_ts.clone(),
                    },
                )?;
                *mission = self.transition_mission_status(
                    ctx,
                    mission,
                    target_mission,
                    Some(&decision.summary),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: target_mission,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(None),
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: Some(Some(decision.reason_code.clone())),
                        last_error_message: Some(Some(decision.summary.clone())),
                        fencing_token: None,
                        started_at: None,
                        completed_at: Some(Some(ev_ts)),
                        now_utc: UtcTimestamp::now().to_rfc3339_utc(),
                    },
                )?;

                if run_detail.run.status == GraphRunStatus::Failed {
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "RetryDenied",
                        task_cur.task_id.as_str(),
                        &json!({
                            "mission_id": mission.mission_id,
                            "task_id": task_cur.task_id,
                            "decision": retry_safety.decision.as_str(),
                            "reason_code": retry_safety.reason_code,
                            "reason": decision.retry_reason,
                        }),
                    );
                    self.record_audit(
                        ctx,
                        Some(&mission.project_id),
                        "loop.retry.denied",
                        task_cur.task_id.as_str(),
                        "DENY",
                        decision.reason_code.as_str(),
                        &decision.retry_reason,
                    );
                }

                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "TaskFailed",
                    task_cur.task_id.as_str(),
                    &json!({
                        "task_id": task_cur.task_id,
                        "status": target_task.as_str(),
                        "reason_code": decision.reason_code,
                        "summary": decision.summary,
                    }),
                );
                let msn_ev = if target_mission == MissionStatus::Cancelled {
                    "MissionCancelled"
                } else {
                    "MissionFailed"
                };
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    msn_ev,
                    mission.mission_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "reason_code": decision.reason_code,
                        "summary": decision.summary,
                    }),
                );
                Ok(false)
            }
        }
    }

    fn record_pre_run_failure(
        &self,
        ctx: &RequestContext,
        mission: &MissionSummary,
        task: &TaskRecord,
        code: &str,
        message: &str,
    ) -> AppResult<()> {
        let ts = UtcTimestamp::now().to_rfc3339_utc();
        let retry_safety = RetrySafetyAssessment {
            decision: RetrySafetyDecision::NotRetryable,
            reason_code: "NOT_RETRYABLE_PRE_RUN_VALIDATION".to_string(),
            reason: format!("GraphRun launch rejected before start ({code})"),
            non_idempotent_effect_observed: false,
            incomplete_non_idempotent_intent_observed: false,
        };
        let eval_id = EvaluationId::new();
        let _ = self.storage.insert_loop_evaluation(&NewLoopEvaluationRow {
            evaluation_id: eval_id.clone(),
            mission_id: mission.mission_id.clone(),
            task_id: Some(task.task_id.clone()),
            attempt_no: (task.attempt_count + 1).max(1),
            verdict: EvaluationVerdict::TerminalFailure,
            summary: message.to_string(),
            evidence_json: json!({ "error_code": code, "message": message }).to_string(),
            evaluated_at: ts.clone(),
            run_id: None,
            attempt_id: None,
            validation_report_id: None,
            validation_status: None,
            validation_digest: None,
            retry_safety_decision: retry_safety.decision,
            retry_allowed: false,
            retry_reason: retry_safety.reason.clone(),
            reason_code: code.to_string(),
            stage: "Executing".to_string(),
            next_mission_status: MissionStatus::Failed,
            next_task_status: TaskStatus::Failed,
        })?;
        let _ = self.transition_task_status(
            task,
            TaskStatus::Failed,
            TaskStatePatch {
                task_id: task.task_id.clone(),
                status: TaskStatus::Failed,
                attempt_count: None,
                latest_run_id: None,
                latest_evaluation_id: Some(Some(eval_id)),
                latest_validation_report_id: None,
                blocked_reason: None,
                last_error_code: Some(Some(code.to_string())),
                last_error_message: Some(Some(message.to_string())),
                now_utc: ts.clone(),
            },
        )?;
        let _ = self.transition_mission_status(
            ctx,
            mission,
            MissionStatus::Failed,
            Some(message),
            MissionStatePatch {
                mission_id: mission.mission_id.clone(),
                expected_version: Some(mission.version),
                status: MissionStatus::Failed,
                plan_hash: None,
                plan_frozen_at: None,
                retries_used: None,
                active_task_id: Some(None),
                pause_requested: None,
                paused_from_status: None,
                blocked_reason: None,
                last_error_code: Some(Some(code.to_string())),
                last_error_message: Some(Some(message.to_string())),
                fencing_token: None,
                started_at: None,
                completed_at: Some(Some(ts.clone())),
                now_utc: ts,
            },
        )?;
        self.emit_loop_event(
            ctx,
            &mission.project_id,
            "RetryDenied",
            task.task_id.as_str(),
            &json!({
                "mission_id": mission.mission_id,
                "task_id": task.task_id,
                "decision": "NotRetryable",
                "reason_code": code,
                "reason": message,
            }),
        );
        self.emit_loop_event(
            ctx,
            &mission.project_id,
            "TaskFailed",
            task.task_id.as_str(),
            &json!({ "task_id": task.task_id, "reason_code": code, "summary": message }),
        );
        self.emit_loop_event(
            ctx,
            &mission.project_id,
            "MissionFailed",
            mission.mission_id.as_str(),
            &json!({ "mission_id": mission.mission_id, "reason_code": code, "summary": message }),
        );
        self.record_audit(
            ctx,
            Some(&mission.project_id),
            "loop.retry.denied",
            task.task_id.as_str(),
            "DENY",
            code,
            message,
        );
        Ok(())
    }

    pub(crate) fn pause_mission_impl(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionSummary> {
        let payload = format!("pause_mission:{mission_id}");
        self.execute_idempotent(ctx, "pause_mission", &payload, || {
            let mission = self.require_mission(mission_id)?;
            if mission.status == MissionStatus::Paused {
                return Ok(mission);
            }
            if mission.status.is_terminal() {
                return Err(AppError::Conflict {
                    kind: "MISSION_ALREADY_TERMINAL".to_string(),
                    message: format!(
                        "cannot pause Mission {mission_id} in terminal state {:?}",
                        mission.status
                    ),
                });
            }

            let ts = UtcTimestamp::now().to_rfc3339_utc();
            let lock_key = format!("mission:{mission_id}");
            let lock_active = self.storage.get_execution_lock_info(&lock_key)?.is_some();
            let updated = if !lock_active
                && matches!(
                    mission.status,
                    MissionStatus::Analyzing
                        | MissionStatus::Planning
                        | MissionStatus::Executing
                        | MissionStatus::Validating
                        | MissionStatus::Evaluating
                        | MissionStatus::Retrying
                        | MissionStatus::Blocked
                ) {
                let prev = mission.status;
                let res = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Paused,
                    Some("Paused cooperatively by operator"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Paused,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: None,
                        pause_requested: Some(false),
                        paused_from_status: Some(Some(prev)),
                        blocked_reason: None,
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
                self.emit_loop_event(
                    ctx,
                    &res.project_id,
                    "MissionPaused",
                    res.mission_id.as_str(),
                    &json!({ "mission_id": res.mission_id, "paused_from": prev.as_str() }),
                );
                res
            } else {
                self.storage
                    .update_mission_runtime_state(&MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: mission.status,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: None,
                        pause_requested: Some(true),
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    })?
            };

            self.record_audit(
                ctx,
                Some(&updated.project_id),
                "mission.pause",
                updated.mission_id.as_str(),
                "ALLOW",
                updated.status.as_str(),
                "cooperative pause",
            );
            Ok(updated)
        })
    }

    pub(crate) fn resume_mission_impl(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        let payload = format!("resume_mission:{mission_id}");
        self.execute_idempotent(ctx, "resume_mission", &payload, || {
            let mut mission = self.require_mission(mission_id)?;
            if mission.status.is_terminal() {
                return self.get_mission_impl(ctx, mission_id);
            }
            if mission.status == MissionStatus::Requested {
                return Err(AppError::Conflict {
                    kind: "MISSION_NOT_STARTED".to_string(),
                    message: format!("Mission {mission_id} is Requested; use start_mission instead"),
                });
            }
            self.require_active_available_project(&mission.project_id, "resume mission")?;

            let owner_id = format!("loop:{}", ctx.correlation_id);
            let lock = MissionLockGuard::acquire(
                &*self.storage,
                &mission.project_id,
                mission_id,
                &owner_id,
            )?;

            if let Some((orphan_task, orphan_run)) =
                self.find_orphan_graph_run_for_mission(mission_id)?
            {
                return Err(AppError::Conflict {
                    kind: "NEEDS_INTERVENTION".to_string(),
                    message: Self::orphan_diagnostic_reason(
                        mission_id,
                        &orphan_task.task_id,
                        &orphan_run,
                    ),
                });
            }

            // Check any active sequential task run before resuming.
            let active_seq = self
                .list_sequential_task_runs_if_ready(Some(mission_id), None)?
                .into_iter()
                .find(|r| r.is_active);
            if let Some(seq) = active_seq {
                let task = self.require_task(&seq.task_id)?;
                if seq.status == SequentialTaskRunStatus::WaitingApproval {
                    let approval_id = seq
                        .approval_id
                        .clone()
                        .ok_or_else(|| AppError::ApprovalError {
                            message: format!(
                                "Sequential run {} is WaitingApproval without a SourceApproval",
                                seq.exec_id
                            ),
                        })?;
                    let approval = self.get_source_approval_impl(ctx, &approval_id)?;
                    match approval.status {
                        ApprovalRequestStatus::Pending => {
                            return Err(AppError::ApprovalError {
                                message: format!(
                                    "SourceApproval {} for sequential run {} is Pending; explicit approval is required before resuming Mission {}",
                                    approval.approval_id, seq.exec_id, mission_id
                                ),
                            });
                        }
                        ApprovalRequestStatus::Approved => {
                            self.verify_source_approval_live_binding(&approval)?;
                            let ts = UtcTimestamp::now().to_rfc3339_utc();
                            let _ = self.storage.update_sequential_task_run(
                                &SequentialTaskRunPatch {
                                    exec_id: seq.exec_id.clone(),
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
                                    now_utc: ts,
                                },
                            )?;
                        }
                        ApprovalRequestStatus::Rejected
                        | ApprovalRequestStatus::Expired
                        | ApprovalRequestStatus::Cancelled => {
                            let ts = UtcTimestamp::now().to_rfc3339_utc();
                            let _ = self.storage.update_sequential_task_run(
                                &SequentialTaskRunPatch {
                                    exec_id: seq.exec_id.clone(),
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
                                    error_message: Some(Some(format!(
                                        "source approval {} is {:?}",
                                        approval.approval_id, approval.status
                                    ))),
                                    finished_at: Some(Some(ts.clone())),
                                    now_utc: ts,
                                },
                            )?;
                            self.record_seq_failure(
                                ctx,
                                &mut mission,
                                &task,
                                seq.attempt_no,
                                "APPROVAL_DENIED",
                                &format!("source approval '{}' was denied", approval.approval_id),
                                false,
                                None,
                                None,
                            )?;
                            return self.get_mission_impl(ctx, mission_id);
                        }
                    }
                } else if matches!(
                    seq.status,
                    SequentialTaskRunStatus::NeedsIntervention
                ) {
                    return Err(AppError::Conflict {
                        kind: "NEEDS_INTERVENTION".to_string(),
                        message: format!(
                            "Sequential run {} requires recovery or explicit retry before Mission {} can resume",
                            seq.exec_id, mission_id
                        ),
                    });
                }
            }

            // Check any active TaskAttempt before resuming.
            let attempts = self.storage.list_task_attempts_for_mission(mission_id)?;
            if let Some(active) = attempts.iter().find(|a| a.is_active).cloned() {
                let task = self.require_task(&active.task_id)?;
                let mut graph_detail = self.get_graph_run_impl(ctx, &active.run_id)?;

                if graph_detail.run.status == GraphRunStatus::WaitingApproval {
                    let (approval_id, approval_status) = {
                        let latest_approval = graph_detail
                            .approvals
                            .first()
                            .ok_or_else(|| AppError::ApprovalError {
                                message: format!(
                                    "GraphRun {} is WaitingApproval without an ApprovalRequest",
                                    active.run_id
                                ),
                            })?;
                        (latest_approval.approval_id.clone(), latest_approval.status)
                    };
                    match approval_status {
                        ApprovalRequestStatus::Pending => {
                            return Err(AppError::ApprovalError {
                                message: format!(
                                    "Approval {} for GraphRun {} is Pending; explicit GrantApproval is required before resuming Mission {}",
                                    approval_id, active.run_id, mission_id
                                ),
                            });
                        }
                        ApprovalRequestStatus::Approved => {
                            graph_detail = self.resume_graph_run_impl(
                                ctx,
                                ResumeGraphRunInput {
                                    run_id: active.run_id.clone(),
                                    granted_permissions: task.granted_permissions.clone(),
                                    intervention_resolution: None,
                                },
                            )?;
                            self.emit_loop_event(
                                ctx,
                                &mission.project_id,
                                "ApprovalGranted",
                                approval_id.as_str(),
                                &json!({
                                    "mission_id": mission.mission_id,
                                    "task_id": task.task_id,
                                    "run_id": active.run_id,
                                    "approval_id": approval_id,
                                }),
                            );
                        }
                        ApprovalRequestStatus::Rejected
                        | ApprovalRequestStatus::Expired
                        | ApprovalRequestStatus::Cancelled => {
                            self.emit_loop_event(
                                ctx,
                                &mission.project_id,
                                "ApprovalDenied",
                                approval_id.as_str(),
                                &json!({
                                    "mission_id": mission.mission_id,
                                    "task_id": task.task_id,
                                    "run_id": active.run_id,
                                    "approval_id": approval_id,
                                }),
                            );
                            // Ensure GraphRun fails cleanly or reflect denial.
                            if !graph_detail.run.status.is_terminal() {
                                graph_detail = self.cancel_graph_run_impl(ctx, &active.run_id)?;
                            }
                        }
                    }
                } else if graph_detail.run.status == GraphRunStatus::NeedsIntervention {
                    return Err(AppError::Conflict {
                        kind: "NEEDS_INTERVENTION".to_string(),
                        message: format!(
                            "GraphRun {} requires explicit operator intervention before Mission {} can resume",
                            active.run_id, mission_id
                        ),
                    });
                }

                // Transition mission to Executing and evaluate the completed/resumed GraphRun.
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                let was_paused = mission.status == MissionStatus::Paused;
                mission = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Executing,
                    Some("Resumed Mission"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Executing,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(Some(task.task_id.clone())),
                        pause_requested: Some(false),
                        paused_from_status: Some(None),
                        blocked_reason: Some(None),
                        last_error_code: Some(None),
                        last_error_message: Some(None),
                        fencing_token: Some(lock.fencing_token),
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
                if was_paused {
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "MissionResumed",
                        mission.mission_id.as_str(),
                        &json!({ "mission_id": mission.mission_id }),
                    );
                }

                let tasks = self.storage.list_tasks_for_mission(mission_id)?;
                let has_remaining = tasks
                    .iter()
                    .any(|t| t.task_id != task.task_id && !t.status.is_terminal());

                if matches!(
                    graph_detail.run.status,
                    GraphRunStatus::Succeeded
                        | GraphRunStatus::Failed
                        | GraphRunStatus::WaitingApproval
                        | GraphRunStatus::NeedsIntervention
                        | GraphRunStatus::Cancelled
                ) {
                    let cont = self.finalize_and_evaluate_attempt(
                        ctx,
                        &mut mission,
                        &task,
                        &active,
                        &graph_detail,
                        has_remaining,
                        &lock,
                    )?;
                    if !cont {
                        return self.get_mission_impl(ctx, mission_id);
                    }
                }
            } else {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                let next_status = match mission.paused_from_status {
                    Some(MissionStatus::Analyzing) => MissionStatus::Analyzing,
                    Some(MissionStatus::Planning) => MissionStatus::Planning,
                    _ => MissionStatus::Executing,
                };
                let was_paused = mission.status == MissionStatus::Paused;
                mission = self.transition_mission_status(
                    ctx,
                    &mission,
                    next_status,
                    Some("Resumed Mission"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: next_status,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: None,
                        pause_requested: Some(false),
                        paused_from_status: Some(None),
                        blocked_reason: Some(None),
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: Some(lock.fencing_token),
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
                if was_paused {
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "MissionResumed",
                        mission.mission_id.as_str(),
                        &json!({ "mission_id": mission.mission_id }),
                    );
                }
            }

            self.advance_mission_locked(
                ctx,
                mission_id,
                DEFAULT_MAX_ADVANCE_STEPS,
                &lock,
                #[cfg(feature = "test-fault-injection")]
                None,
            )
        })
    }

    pub(crate) fn cancel_mission_impl(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        #[cfg(feature = "test-fault-injection")]
        {
            self.cancel_mission_inner(ctx, mission_id, None)
        }
        #[cfg(not(feature = "test-fault-injection"))]
        {
            self.cancel_mission_inner(ctx, mission_id)
        }
    }

    #[cfg(feature = "test-fault-injection")]
    pub fn cancel_mission_with_fault_hook(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
        fault_hook: &dyn LoopFaultHook,
    ) -> AppResult<MissionDetail> {
        self.cancel_mission_inner(ctx, mission_id, Some(fault_hook))
    }

    fn cancel_mission_inner(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
        #[cfg(feature = "test-fault-injection")] fault_hook: Option<&dyn LoopFaultHook>,
    ) -> AppResult<MissionDetail> {
        let payload = format!("cancel_mission:{mission_id}");
        self.execute_idempotent(ctx, "cancel_mission", &payload, || {
            let initial_mission = self.require_mission(mission_id)?;
            if initial_mission.status == MissionStatus::Cancelled {
                return self.get_mission_impl(ctx, mission_id);
            }
            if initial_mission.status.is_terminal() {
                return Err(AppError::Conflict {
                    kind: "MISSION_ALREADY_TERMINAL".to_string(),
                    message: format!(
                        "Mission {mission_id} is already in terminal state {:?}",
                        initial_mission.status
                    ),
                });
            }

            let owner_id = format!("loop:cancel:{}", ctx.correlation_id);
            let lock = MissionLockGuard::acquire(
                &*self.storage,
                &initial_mission.project_id,
                mission_id,
                &owner_id,
            )?;

            const MAX_CANCEL_LOCK_ROUNDS: usize = 3;
            let run_lock_owner = format!("loop:cancel:{}:{}", ctx.client_id, ctx.correlation_id);

            #[derive(Clone)]
            struct CancelTarget {
                run_id: GraphRunId,
                active_attempt: Option<TaskAttemptRecord>,
                orphan: Option<(TaskRecord, GraphRunSummary)>,
            }

            for round in 0..MAX_CANCEL_LOCK_ROUNDS {
                lock.verify()?;
                let mission = self.require_mission(mission_id)?;
                if mission.status == MissionStatus::Cancelled {
                    return self.get_mission_impl(ctx, mission_id);
                }
                if mission.status.is_terminal() {
                    return Err(AppError::Conflict {
                        kind: "MISSION_ALREADY_TERMINAL".to_string(),
                        message: format!(
                            "Mission {mission_id} reached terminal state {:?} concurrently",
                            mission.status
                        ),
                    });
                }

                // Phase 1: Read-only discovery of all active attempts & non-terminal orphan GraphRuns.
                let attempts = self.storage.list_task_attempts_for_mission(mission_id)?;
                let tasks = self.storage.list_tasks_for_mission(mission_id)?;
                let mut targets: BTreeMap<String, CancelTarget> = BTreeMap::new();
                for att in attempts.iter().filter(|a| a.is_active) {
                    targets
                        .entry(att.run_id.as_str().to_string())
                        .or_insert_with(|| CancelTarget {
                            run_id: att.run_id.clone(),
                            active_attempt: Some(att.clone()),
                            orphan: None,
                        });
                }
                for t in &tasks {
                    for orphan in self.storage.list_orphan_graph_runs_for_task(&t.task_id)? {
                        if !orphan.status.is_terminal() {
                            targets
                                .entry(orphan.run_id.as_str().to_string())
                                .or_insert_with(|| CancelTarget {
                                    run_id: orphan.run_id.clone(),
                                    active_attempt: None,
                                    orphan: Some((t.clone(), orphan)),
                                });
                        }
                    }
                }

                // Phase 2: All-or-nothing pre-acquisition of EVERY run:{run_id} lock in ascending lexical order.
                let mut run_guards: BTreeMap<String, GraphRunLockGuard<'_>> = BTreeMap::new();
                for (run_key, target) in &targets {
                    match GraphRunLockGuard::acquire(
                        &*self.storage,
                        &mission.project_id,
                        &target.run_id,
                        &run_lock_owner,
                    ) {
                        Ok(guard) => {
                            run_guards.insert(run_key.clone(), guard);
                        }
                        Err(err) => {
                            drop(run_guards);
                            if let Some((ref task, ref run)) = target.orphan {
                                return Err(self.escalate_uncertain_orphan_cancel(
                                    ctx,
                                    &mission,
                                    task,
                                    run,
                                    &err.to_string(),
                                    &lock,
                                ));
                            }
                            return Err(AppError::Conflict {
                                kind: "GRAPH_CANCEL_INCOMPLETE".to_string(),
                                message: format!(
                                    "cannot acquire execution lock for active GraphRun {}: {err}",
                                    target.run_id
                                ),
                            });
                        }
                    }
                }

                // Phase 3: Revalidate under all owned run locks before performing ANY cancellation mutation.
                lock.verify()?;
                for guard in run_guards.values() {
                    if let Err(err) = guard.verify() {
                        drop(run_guards);
                        if let Some((task, run)) = targets.values().find_map(|t| t.orphan.clone()) {
                            return Err(self.escalate_uncertain_orphan_cancel(
                                ctx,
                                &mission,
                                &task,
                                &run,
                                &err.to_string(),
                                &lock,
                            ));
                        }
                        return Err(err);
                    }
                }

                let fresh_attempts = self.storage.list_task_attempts_for_mission(mission_id)?;
                let fresh_tasks = self.storage.list_tasks_for_mission(mission_id)?;
                let mut missing_target: Option<(Option<(TaskRecord, GraphRunSummary)>, GraphRunId)> =
                    None;
                for att in fresh_attempts.iter().filter(|a| a.is_active) {
                    if !run_guards.contains_key(att.run_id.as_str()) {
                        missing_target = Some((None, att.run_id.clone()));
                        break;
                    }
                }
                if missing_target.is_none() {
                    'outer_check: for t in &fresh_tasks {
                        for orphan in self.storage.list_orphan_graph_runs_for_task(&t.task_id)? {
                            if !orphan.status.is_terminal()
                                && !run_guards.contains_key(orphan.run_id.as_str())
                            {
                                missing_target =
                                    Some((Some((t.clone(), orphan.clone())), orphan.run_id));
                                break 'outer_check;
                            }
                        }
                    }
                }
                if let Some((orphan_ctx, missing_run_id)) = missing_target {
                    drop(run_guards);
                    if round + 1 < MAX_CANCEL_LOCK_ROUNDS {
                        continue;
                    }
                    if let Some((task, run)) = orphan_ctx {
                        return Err(self.escalate_uncertain_orphan_cancel(
                            ctx,
                            &mission,
                            &task,
                            &run,
                            "concurrently created orphan GraphRun could not be locked",
                            &lock,
                        ));
                    }
                    return Err(AppError::Conflict {
                        kind: "GRAPH_CANCEL_INCOMPLETE".to_string(),
                        message: format!(
                            "concurrently created active GraphRun {missing_run_id} could not be locked"
                        ),
                    });
                }

                #[cfg(feature = "test-fault-injection")]
                if let Some(hook) = fault_hook {
                    if let Err(err) =
                        hook.check(LoopFaultPoint::AfterCancelLocksAcquiredBeforeCancel)
                    {
                        drop(run_guards);
                        return Err(err);
                    }
                }

                // Phase 4 (Step A & Step B): Cancel non-terminal targets under owned locks and verify terminal status.
                let now_str = UtcTimestamp::now().to_rfc3339_utc();
                for target in targets.values() {
                    let Some(ref att) = target.active_attempt else {
                        continue;
                    };
                    let guard =
                        run_guards
                            .get(att.run_id.as_str())
                            .ok_or_else(|| AppError::Conflict {
                                kind: "GRAPH_CANCEL_INCOMPLETE".to_string(),
                                message: format!(
                                    "missing lock guard for active GraphRun {}",
                                    att.run_id
                                ),
                            })?;
                    guard.verify()?;
                    let run_detail = self.get_graph_run_impl(ctx, &att.run_id)?;
                    if !run_detail.run.status.is_terminal() {
                        match self.cancel_graph_run_impl(ctx, &att.run_id) {
                            Ok(_) => {}
                            Err(AppError::Conflict { ref kind, .. })
                                if kind == "RUN_ALREADY_TERMINAL" => {}
                            Err(err) => return Err(err),
                        }
                        guard.verify()?;
                        let verified = self.get_graph_run_impl(ctx, &att.run_id)?;
                        if !verified.run.status.is_terminal() {
                            return Err(AppError::Conflict {
                                kind: "GRAPH_CANCEL_INCOMPLETE".to_string(),
                                message: format!(
                                    "GraphRun {} reached {:?} instead of verified terminal status",
                                    att.run_id, verified.run.status
                                ),
                            });
                        }
                    }
                    let _ = self.storage.update_task_attempt(&TaskAttemptPatch {
                        attempt_id: att.attempt_id.clone(),
                        status: "Cancelled".to_string(),
                        is_active: Some(false),
                        validation_report_id: None,
                        validation_status: None,
                        validation_digest: None,
                        evaluation_id: None,
                        retry_safety_decision: Some(Some(RetrySafetyDecision::NotRetryable)),
                        retry_safety_reason: Some(Some(
                            "Mission cancelled cooperatively".to_string(),
                        )),
                        retry_safety_evidence_json: None,
                        error_code: Some(Some("Cancelled".to_string())),
                        error_message: Some(Some("Mission cancelled by operator".to_string())),
                        finished_at: Some(Some(now_str.clone())),
                        now_utc: now_str.clone(),
                    })?;
                }

                for (run_key, target) in &targets {
                    let Some((ref task, _)) = target.orphan else {
                        continue;
                    };
                    let Some(guard) = run_guards.get(run_key) else {
                        return Err(self.escalate_uncertain_orphan_cancel(
                            ctx,
                            &mission,
                            task,
                            &target
                                .orphan
                                .as_ref()
                                .expect("orphan present")
                                .1,
                            "missing lock guard for orphan GraphRun",
                            &lock,
                        ));
                    };
                    if let Err(err) = guard.verify() {
                        drop(run_guards);
                        let (_, ref orig_run) =
                            target.orphan.as_ref().expect("orphan present");
                        return Err(self.escalate_uncertain_orphan_cancel(
                            ctx,
                            &mission,
                            task,
                            orig_run,
                            &err.to_string(),
                            &lock,
                        ));
                    }

                    let fresh_detail = self.get_graph_run_impl(ctx, &target.run_id)?;
                    if fresh_detail.run.status.is_terminal() {
                        continue;
                    }

                    #[cfg(feature = "test-fault-injection")]
                    if let Some(hook) = fault_hook {
                        if let Err(err) = hook.check(LoopFaultPoint::FailOrphanGraphRunCancel) {
                            drop(run_guards);
                            return Err(self.escalate_uncertain_orphan_cancel(
                                ctx,
                                &mission,
                                task,
                                &fresh_detail.run,
                                &err.to_string(),
                                &lock,
                            ));
                        }
                    }

                    match self.cancel_graph_run_impl(ctx, &target.run_id) {
                        Ok(_) => {}
                        Err(AppError::Conflict { ref kind, .. })
                            if kind == "RUN_ALREADY_TERMINAL" => {}
                        Err(err) => {
                            drop(run_guards);
                            return Err(self.escalate_uncertain_orphan_cancel(
                                ctx,
                                &mission,
                                task,
                                &fresh_detail.run,
                                &err.to_string(),
                                &lock,
                            ));
                        }
                    }

                    if let Err(err) = guard.verify() {
                        drop(run_guards);
                        return Err(self.escalate_uncertain_orphan_cancel(
                            ctx,
                            &mission,
                            task,
                            &fresh_detail.run,
                            &err.to_string(),
                            &lock,
                        ));
                    }
                    let verified = self.get_graph_run_impl(ctx, &target.run_id)?;
                    if !verified.run.status.is_terminal() {
                        drop(run_guards);
                        return Err(self.escalate_uncertain_orphan_cancel(
                            ctx,
                            &mission,
                            task,
                            &verified.run,
                            "orphan GraphRun did not reach verified terminal status after cancel",
                            &lock,
                        ));
                    }
                    self.record_audit(
                        ctx,
                        Some(&mission.project_id),
                        "loop.cancel.orphan_propagated",
                        target.run_id.as_str(),
                        "ALLOW",
                        verified.run.status.as_str(),
                        "orphan GraphRun cancelled during Mission cancel",
                    );
                }

                // Phase 5: Final orphan-set verification immediately before Step C.
                let final_tasks = self.storage.list_tasks_for_mission(mission_id)?;
                let mut late_orphan: Option<(TaskRecord, GraphRunSummary)> = None;
                'late_scan: for t in &final_tasks {
                    for orphan in self.storage.list_orphan_graph_runs_for_task(&t.task_id)? {
                        if !orphan.status.is_terminal() {
                            late_orphan = Some((t.clone(), orphan));
                            break 'late_scan;
                        }
                    }
                }
                if let Some((task, orphan)) = late_orphan {
                    drop(run_guards);
                    if round + 1 < MAX_CANCEL_LOCK_ROUNDS {
                        continue;
                    }
                    return Err(self.escalate_uncertain_orphan_cancel(
                        ctx,
                        &mission,
                        &task,
                        &orphan,
                        "non-terminal orphan GraphRun appeared before Mission finalization",
                        &lock,
                    ));
                }

                lock.verify()?;
                if let Some((failed_key, err)) = run_guards
                    .iter()
                    .find_map(|(k, guard)| guard.verify().err().map(|e| (k.clone(), e)))
                {
                    drop(run_guards);
                    if let Some(target) = targets.get(&failed_key) {
                        if let Some((ref task, ref run)) = target.orphan {
                            return Err(self.escalate_uncertain_orphan_cancel(
                                ctx,
                                &mission,
                                task,
                                run,
                                &err.to_string(),
                                &lock,
                            ));
                        }
                    }
                    return Err(err);
                }

                // Step C: All run locks verified; cancel active sequential runs & jobs, then mark non-terminal Tasks and Mission Cancelled.
                let step_c_ts = UtcTimestamp::now().to_rfc3339_utc();
                if let Ok(jobs) = self.storage.list_async_jobs(Some(mission_id)) {
                    let guard = self
                        .active_job_cancels
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    for j in &jobs {
                        if let Some(flag) = guard.get(j.job_id.as_str()) {
                            flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                }
                if let Ok(seq_runs) = self.storage.list_sequential_task_runs(Some(mission_id), None) {
                    for sr in seq_runs {
                        if !sr.status.is_terminal() {
                            let _ = self.storage.update_sequential_task_run(
                                &SequentialTaskRunPatch {
                                    exec_id: sr.exec_id.clone(),
                                    status: SequentialTaskRunStatus::Cancelled,
                                    is_active: Some(false),
                                    approval_id: None,
                                    commit_approval_id: None,
                                    agent_exec_id: None,
                                    test_exec_id: None,
                                    post_agent_validation_status: None,
                                    post_agent_validation_digest: None,
                                    commit_sha: None,
                                    error_code: Some(Some("Cancelled".to_string())),
                                    error_message: Some(Some("Mission cancelled".to_string())),
                                    finished_at: Some(Some(step_c_ts.clone())),
                                    now_utc: step_c_ts.clone(),
                                },
                            );
                        }
                    }
                }
                for t in &final_tasks {
                    if !t.status.is_terminal() {
                        let _ = self.transition_task_status(
                            t,
                            TaskStatus::Cancelled,
                            TaskStatePatch {
                                task_id: t.task_id.clone(),
                                status: TaskStatus::Cancelled,
                                attempt_count: None,
                                latest_run_id: None,
                                latest_evaluation_id: None,
                                latest_validation_report_id: None,
                                blocked_reason: Some(None),
                                last_error_code: Some(Some("Cancelled".to_string())),
                                last_error_message: Some(Some("Mission cancelled".to_string())),
                                now_utc: step_c_ts.clone(),
                            },
                        )?;
                    }
                }

                let _ = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Cancelled,
                    Some("Mission cancelled by operator"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Cancelled,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(None),
                        pause_requested: Some(false),
                        paused_from_status: Some(None),
                        blocked_reason: Some(None),
                        last_error_code: Some(Some("Cancelled".to_string())),
                        last_error_message: Some(Some("Cancelled by operator".to_string())),
                        fencing_token: Some(lock.fencing_token),
                        started_at: None,
                        completed_at: Some(Some(step_c_ts.clone())),
                        now_utc: step_c_ts,
                    },
                )?;

                self.record_audit(
                    ctx,
                    Some(&mission.project_id),
                    "mission.cancel",
                    mission.mission_id.as_str(),
                    "ALLOW",
                    "Cancelled",
                    "cooperative cancellation",
                );
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "MissionCancelled",
                    mission.mission_id.as_str(),
                    &json!({ "mission_id": mission.mission_id }),
                );

                release_all_run_guards(run_guards)?;
                return self.get_mission_impl(ctx, mission_id);
            }

            Err(AppError::Conflict {
                kind: "ORPHAN_GRAPH_CANCEL_INCOMPLETE".to_string(),
                message: format!(
                    "Mission {mission_id} cancellation exceeded lock acquisition convergence rounds"
                ),
            })
        })
    }

    pub(crate) fn list_task_attempts_impl(
        &self,
        _ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<Vec<TaskAttemptRecord>> {
        self.require_task(task_id)?;
        self.storage.list_task_attempts_for_task(task_id)
    }

    pub(crate) fn inspect_retry_safety_impl(
        &self,
        ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<RetrySafetyInspection> {
        let task = self.require_task(task_id)?;
        let mission = self.require_mission(&task.mission_id)?;
        let orphans = self.storage.list_orphan_graph_runs_for_task(task_id)?;
        if let Some(orphan_run) = orphans.into_iter().next() {
            let mut non_idemp = true;
            let mut incomplete_intent = false;
            if let Ok(detail) = self.get_graph_run_impl(ctx, &orphan_run.run_id) {
                let ev = build_retry_safety_evidence(&detail, false);
                let rs = assess_retry_safety(&ev);
                non_idemp = rs.non_idempotent_effect_observed;
                incomplete_intent = rs.incomplete_non_idempotent_intent_observed;
            }
            return Ok(RetrySafetyInspection {
                task_id: task.task_id,
                mission_id: mission.mission_id.clone(),
                latest_attempt_no: None,
                latest_run_id: Some(orphan_run.run_id.clone()),
                remaining_task_attempts: task.max_attempts.saturating_sub(task.attempt_count),
                remaining_mission_retry_budget: mission
                    .retry_budget
                    .saturating_sub(mission.retries_used),
                assessment: RetrySafetyAssessment {
                    decision: RetrySafetyDecision::RequiresIntervention,
                    reason_code: "INTERVENTION_ORPHAN_GRAPH_RUN".to_string(),
                    reason: Self::orphan_diagnostic_reason(
                        &mission.mission_id,
                        task_id,
                        &orphan_run,
                    ),
                    non_idempotent_effect_observed: non_idemp,
                    incomplete_non_idempotent_intent_observed: incomplete_intent,
                },
            });
        }

        let attempts = self.storage.list_task_attempts_for_task(task_id)?;
        let latest = attempts.last();

        let assessment = if let Some(att) = latest {
            let run_detail = self.get_graph_run_impl(ctx, &att.run_id)?;
            let ev = build_retry_safety_evidence(
                &run_detail,
                att.validation_status == Some(ValidationStatus::Fail),
            );
            assess_retry_safety(&ev)
        } else if task.graph_path.is_none() {
            let seq_runs =
                self.list_sequential_task_runs_if_ready(Some(&mission.mission_id), Some(task_id))?;
            if let Some(last_seq) = seq_runs.last() {
                match last_seq.status {
                    SequentialTaskRunStatus::Failed => {
                        if last_seq.error_code.as_deref() == Some("APPROVAL_DENIED") {
                            RetrySafetyAssessment {
                                decision: RetrySafetyDecision::RequiresIntervention,
                                reason_code: "SEQUENTIAL_APPROVAL_DENIED".to_string(),
                                reason: "Sequential Task source approval was denied".to_string(),
                                non_idempotent_effect_observed: false,
                                incomplete_non_idempotent_intent_observed: false,
                            }
                        } else {
                            RetrySafetyAssessment {
                                decision: RetrySafetyDecision::SafeToRetry,
                                reason_code: "SAFE_SEQUENTIAL_RETRY".to_string(),
                                reason: format!(
                                    "Failed sequential run {} is eligible for explicit retry with fresh approval",
                                    last_seq.exec_id
                                ),
                                non_idempotent_effect_observed: false,
                                incomplete_non_idempotent_intent_observed: false,
                            }
                        }
                    }
                    SequentialTaskRunStatus::NeedsIntervention => RetrySafetyAssessment {
                        decision: RetrySafetyDecision::RequiresIntervention,
                        reason_code: "SEQUENTIAL_NEEDS_INTERVENTION".to_string(),
                        reason: format!(
                            "Sequential run {} stopped in state {:?}",
                            last_seq.exec_id, last_seq.status
                        ),
                        non_idempotent_effect_observed: false,
                        incomplete_non_idempotent_intent_observed: true,
                    },
                    SequentialTaskRunStatus::Completed => RetrySafetyAssessment {
                        decision: RetrySafetyDecision::NotRetryable,
                        reason_code: "SEQUENTIAL_ALREADY_COMPLETED".to_string(),
                        reason: "Sequential Task already completed".to_string(),
                        non_idempotent_effect_observed: false,
                        incomplete_non_idempotent_intent_observed: false,
                    },
                    _ => RetrySafetyAssessment {
                        decision: RetrySafetyDecision::RequiresIntervention,
                        reason_code: "SEQUENTIAL_RUN_ACTIVE".to_string(),
                        reason: format!(
                            "Sequential run {} is in state {:?}",
                            last_seq.exec_id, last_seq.status
                        ),
                        non_idempotent_effect_observed: false,
                        incomplete_non_idempotent_intent_observed: false,
                    },
                }
            } else {
                RetrySafetyAssessment {
                    decision: RetrySafetyDecision::NotRetryable,
                    reason_code: "NOT_RETRYABLE_NO_PRIOR_ATTEMPT".to_string(),
                    reason: "Task has no prior execution attempt to retry".to_string(),
                    non_idempotent_effect_observed: false,
                    incomplete_non_idempotent_intent_observed: false,
                }
            }
        } else {
            RetrySafetyAssessment {
                decision: RetrySafetyDecision::NotRetryable,
                reason_code: "NOT_RETRYABLE_NO_PRIOR_ATTEMPT".to_string(),
                reason: "Task has no prior execution attempt to retry".to_string(),
                non_idempotent_effect_observed: false,
                incomplete_non_idempotent_intent_observed: false,
            }
        };

        Ok(RetrySafetyInspection {
            task_id: task.task_id,
            mission_id: mission.mission_id,
            latest_attempt_no: latest.map(|a| a.attempt_no),
            latest_run_id: latest.map(|a| a.run_id.clone()),
            remaining_task_attempts: task.max_attempts.saturating_sub(task.attempt_count),
            remaining_mission_retry_budget: mission
                .retry_budget
                .saturating_sub(mission.retries_used),
            assessment,
        })
    }

    pub(crate) fn request_task_retry_impl(
        &self,
        ctx: &RequestContext,
        req: RequestTaskRetryInput,
    ) -> AppResult<MissionDetail> {
        let payload = serde_json::to_string(&req).unwrap_or_default();
        self.execute_idempotent(ctx, "request_task_retry", &payload, || {
            let initial_task = self.require_task(&req.task_id)?;
            let initial_mission = self.require_mission(&initial_task.mission_id)?;
            self.require_active_available_project(&initial_mission.project_id, "retry task")?;

            if initial_mission.status.is_terminal() || initial_task.status.is_terminal() {
                return Err(AppError::Conflict {
                    kind: "TASK_OR_MISSION_TERMINAL".to_string(),
                    message: format!(
                        "cannot schedule explicit retry when Task={:?}, Mission={:?}",
                        initial_task.status, initial_mission.status
                    ),
                });
            }

            let owner_id = format!("loop:retry:{}", ctx.correlation_id);
            let lock = MissionLockGuard::acquire(
                &*self.storage,
                &initial_mission.project_id,
                &initial_mission.mission_id,
                &owner_id,
            )?;

            let task = self.require_task(&req.task_id)?;
            let mission = self.require_mission(&task.mission_id)?;
            if mission.status.is_terminal() || task.status.is_terminal() {
                return Err(AppError::Conflict {
                    kind: "TASK_OR_MISSION_TERMINAL".to_string(),
                    message: format!(
                        "cannot schedule explicit retry when Task={:?}, Mission={:?}",
                        task.status, mission.status
                    ),
                });
            }

            let attempts = self.storage.list_task_attempts_for_task(&task.task_id)?;
            let inspection = self.inspect_retry_safety_impl(ctx, &task.task_id)?;
            let retry_already_charged =
                self.is_retry_already_charged_for_task(&mission, &task, &attempts)?;

            let mission_budget_ok = if retry_already_charged {
                mission.retries_used <= mission.retry_budget
            } else {
                inspection.remaining_mission_retry_budget > 0
            };

            if inspection.assessment.decision != RetrySafetyDecision::SafeToRetry
                || inspection.remaining_task_attempts == 0
                || !mission_budget_ok
            {
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "RetryDenied",
                    task.task_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": task.task_id,
                        "decision": inspection.assessment.decision.as_str(),
                        "reason_code": inspection.assessment.reason_code,
                        "reason": inspection.assessment.reason,
                    }),
                );
                self.record_audit(
                    ctx,
                    Some(&mission.project_id),
                    "loop.retry.denied",
                    task.task_id.as_str(),
                    "DENY",
                    inspection.assessment.decision.as_str(),
                    &inspection.assessment.reason,
                );
                return Err(AppError::PolicyViolation {
                    rule: "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED".to_string(),
                    message: format!(
                        "Retry denied ({:?}, task_remaining={}, mission_remaining={}, already_charged={}): {}",
                        inspection.assessment.decision,
                        inspection.remaining_task_attempts,
                        inspection.remaining_mission_retry_budget,
                        retry_already_charged,
                        inspection.assessment.reason
                    ),
                });
            }

            if attempts.iter().any(|a| a.is_active) {
                self.emit_loop_event(
                    ctx,
                    &mission.project_id,
                    "RetryDenied",
                    task.task_id.as_str(),
                    &json!({
                        "mission_id": mission.mission_id,
                        "task_id": task.task_id,
                        "decision": "Conflict",
                        "reason_code": "ACTIVE_ATTEMPT_EXISTS",
                        "reason": "Task already has an active attempt",
                    }),
                );
                self.record_audit(
                    ctx,
                    Some(&mission.project_id),
                    "loop.retry.denied",
                    task.task_id.as_str(),
                    "DENY",
                    "ACTIVE_ATTEMPT_EXISTS",
                    "Task already has an active attempt",
                );
                return Err(AppError::Conflict {
                    kind: "ACTIVE_ATTEMPT_EXISTS".to_string(),
                    message: format!(
                        "Task {} already has an active attempt in progress",
                        task.task_id
                    ),
                });
            }

            let (retries_used_patch, effective_retries_used) = if retry_already_charged {
                (None, mission.retries_used)
            } else {
                (Some(mission.retries_used + 1), mission.retries_used + 1)
            };

            let ts = UtcTimestamp::now().to_rfc3339_utc();
            let _ = self.transition_task_status(
                &task,
                TaskStatus::Retrying,
                TaskStatePatch {
                    task_id: task.task_id.clone(),
                    status: TaskStatus::Retrying,
                    attempt_count: None,
                    latest_run_id: None,
                    latest_evaluation_id: None,
                    latest_validation_report_id: None,
                    blocked_reason: Some(None),
                    last_error_code: None,
                    last_error_message: None,
                    now_utc: ts.clone(),
                },
            )?;

            if mission.status == MissionStatus::Executing && retry_already_charged {
                let _ = self.storage.update_mission_runtime_state(&MissionStatePatch {
                    mission_id: mission.mission_id.clone(),
                    expected_version: Some(mission.version),
                    status: MissionStatus::Executing,
                    plan_hash: None,
                    plan_frozen_at: None,
                    retries_used: None,
                    active_task_id: Some(Some(task.task_id.clone())),
                    pause_requested: Some(false),
                    paused_from_status: Some(None),
                    blocked_reason: Some(None),
                    last_error_code: None,
                    last_error_message: None,
                    fencing_token: Some(lock.fencing_token),
                    started_at: None,
                    completed_at: None,
                    now_utc: ts,
                })?;
            } else if matches!(
                mission.status,
                MissionStatus::Blocked | MissionStatus::Retrying
            ) {
                let reason = if retry_already_charged {
                    "Resuming already-approved safe retry"
                } else {
                    "Explicit safe retry requested"
                };
                let _ = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Executing,
                    Some(reason),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Executing,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: retries_used_patch,
                        active_task_id: Some(Some(task.task_id.clone())),
                        pause_requested: Some(false),
                        paused_from_status: Some(None),
                        blocked_reason: Some(None),
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: Some(lock.fencing_token),
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
            } else {
                let reason = if retry_already_charged {
                    "Resuming already-approved safe retry"
                } else {
                    "Explicit safe retry requested"
                };
                let m_retrying = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Retrying,
                    Some(reason),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Retrying,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: retries_used_patch,
                        active_task_id: Some(Some(task.task_id.clone())),
                        pause_requested: Some(false),
                        paused_from_status: Some(None),
                        blocked_reason: Some(None),
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: Some(lock.fencing_token),
                        started_at: None,
                        completed_at: None,
                        now_utc: ts.clone(),
                    },
                )?;
                let _ = self.transition_mission_status(
                    ctx,
                    &m_retrying,
                    MissionStatus::Executing,
                    Some("Starting explicit retry attempt"),
                    MissionStatePatch {
                        mission_id: m_retrying.mission_id.clone(),
                        expected_version: Some(m_retrying.version),
                        status: MissionStatus::Executing,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: Some(Some(task.task_id.clone())),
                        pause_requested: None,
                        paused_from_status: None,
                        blocked_reason: None,
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: None,
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
            }

            self.emit_loop_event(
                ctx,
                &mission.project_id,
                "TaskRetryScheduled",
                task.task_id.as_str(),
                &json!({
                    "mission_id": mission.mission_id,
                    "task_id": task.task_id,
                    "retries_used": effective_retries_used,
                    "already_charged": retry_already_charged,
                    "rationale": req.rationale,
                }),
            );

            self.advance_mission_locked(
                ctx,
                &mission.mission_id,
                DEFAULT_MAX_ADVANCE_STEPS,
                &lock,
                #[cfg(feature = "test-fault-injection")]
                None,
            )
        })
    }

    pub(crate) fn get_loop_status_impl(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<LoopStatusSummary> {
        let mission = self.require_mission(mission_id)?;
        let tasks = self.storage.list_tasks_for_mission(mission_id)?;
        let attempts = self.storage.list_task_attempts_for_mission(mission_id)?;
        let evaluations = self.storage.list_loop_evaluations(mission_id)?;
        let graph_runs = self.storage.list_graph_runs_for_mission(mission_id)?;

        let active_task = mission
            .active_task_id
            .as_ref()
            .and_then(|aid| tasks.iter().find(|t| &t.task_id == aid).cloned())
            .or_else(|| tasks.iter().find(|t| !t.status.is_terminal()).cloned());
        let latest_attempt = attempts.last().cloned();
        let latest_evaluation = evaluations.last().cloned();
        let latest_graph_run = latest_attempt
            .as_ref()
            .and_then(|a| graph_runs.iter().find(|g| g.run_id == a.run_id).cloned())
            .or_else(|| graph_runs.last().cloned());
        let latest_retry_safety = active_task
            .as_ref()
            .or(tasks.last())
            .and_then(|t| self.inspect_retry_safety_impl(ctx, &t.task_id).ok());

        Ok(LoopStatusSummary {
            mission,
            tasks,
            active_task,
            latest_attempt,
            latest_evaluation,
            latest_graph_run,
            latest_retry_safety,
        })
    }

    pub(crate) fn list_loop_evaluations_impl(
        &self,
        _ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<LoopEvaluationRecord>> {
        self.require_mission(mission_id)?;
        self.storage.list_loop_evaluations(mission_id)
    }

    pub(crate) fn inspect_mission_recovery_impl(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<MissionRecoveryInspection> {
        let missions = self.storage.list_missions(project_id)?;
        let mut candidates = Vec::new();
        for m in missions {
            if m.status.is_terminal() {
                continue;
            }
            if let Some((orphan_task, orphan_run)) =
                self.find_orphan_graph_run_for_mission(&m.mission_id)?
            {
                candidates.push(MissionRecoveryCandidate {
                    mission_id: m.mission_id.clone(),
                    project_id: m.project_id,
                    status: m.status,
                    active_task_id: Some(orphan_task.task_id.clone()),
                    active_run_id: Some(orphan_run.run_id.clone()),
                    active_run_status: Some(orphan_run.status),
                    classification: "NeedsIntervention".to_string(),
                    reason: Self::orphan_diagnostic_reason(
                        &m.mission_id,
                        &orphan_task.task_id,
                        &orphan_run,
                    ),
                });
                continue;
            }
            if m.status == MissionStatus::Requested {
                continue;
            }
            let attempts = self.storage.list_task_attempts_for_mission(&m.mission_id)?;
            let active_att = attempts.iter().find(|a| a.is_active);
            let mut active_run_id = None;
            let mut active_run_status = None;
            let (classification, reason) = if let Some(att) = active_att {
                active_run_id = Some(att.run_id.clone());
                let detail = self.get_graph_run_impl(ctx, &att.run_id)?;
                active_run_status = Some(detail.run.status);
                let ev = build_retry_safety_evidence(&detail, false);
                let rs = assess_retry_safety(&ev);
                match detail.run.status {
                    GraphRunStatus::NeedsIntervention => (
                        "NeedsIntervention".to_string(),
                        detail
                            .run
                            .intervention_reason
                            .unwrap_or_else(|| rs.reason.clone()),
                    ),
                    GraphRunStatus::WaitingApproval => (
                        "WaitingApproval".to_string(),
                        "Active GraphRun is WaitingApproval".to_string(),
                    ),
                    GraphRunStatus::Interrupted
                    | GraphRunStatus::Recovering
                    | GraphRunStatus::Running => {
                        if ev.incomplete_non_idempotent_intents.is_empty()
                            && rs.decision != RetrySafetyDecision::RequiresIntervention
                        {
                            (
                                "SafeToRecoverGraphRun".to_string(),
                                format!(
                                    "Interrupted GraphRun {} can be recovered via Graph Runtime",
                                    att.run_id
                                ),
                            )
                        } else {
                            ("NeedsIntervention".to_string(), rs.reason)
                        }
                    }
                    _ => (
                        if rs.decision == RetrySafetyDecision::RequiresIntervention {
                            "NeedsIntervention".to_string()
                        } else {
                            "SafeToResumeLoop".to_string()
                        },
                        rs.reason,
                    ),
                }
            } else {
                let seq_runs =
                    self.list_sequential_task_runs_if_ready(Some(&m.mission_id), None)?;
                if let Some(active_seq) = seq_runs.into_iter().find(|r| r.is_active) {
                    match active_seq.status {
                        SequentialTaskRunStatus::WaitingApproval => (
                            "WaitingApproval".to_string(),
                            format!(
                                "Sequential Task {} run {} is WaitingApproval",
                                active_seq.task_id, active_seq.exec_id
                            ),
                        ),
                        SequentialTaskRunStatus::NeedsIntervention
                        | SequentialTaskRunStatus::RunningAgent
                        | SequentialTaskRunStatus::ValidatingHarness
                        | SequentialTaskRunStatus::RunningTest
                        | SequentialTaskRunStatus::WaitingCommitApproval
                        | SequentialTaskRunStatus::Committing => (
                            "NeedsIntervention".to_string(),
                            format!(
                                "Sequential run {} was in state {:?} before daemon restart; review workspace diff/test state before retrying",
                                active_seq.exec_id, active_seq.status
                            ),
                        ),
                        SequentialTaskRunStatus::Approved => (
                            "SafeToResumeLoop".to_string(),
                            format!(
                                "Approved sequential run {} can resume execution",
                                active_seq.exec_id
                            ),
                        ),
                        _ => (
                            "SafeToResumeLoop".to_string(),
                            format!("Mission {:?} can resume deterministic execution", m.status),
                        ),
                    }
                } else if m.status == MissionStatus::Paused {
                    (
                        "Paused".to_string(),
                        "Mission is cooperatively paused".to_string(),
                    )
                } else {
                    (
                        "SafeToResumeLoop".to_string(),
                        format!("Mission {:?} can resume deterministic execution", m.status),
                    )
                }
            };

            candidates.push(MissionRecoveryCandidate {
                mission_id: m.mission_id,
                project_id: m.project_id,
                status: m.status,
                active_task_id: m.active_task_id,
                active_run_id,
                active_run_status,
                classification,
                reason,
            });
        }
        Ok(MissionRecoveryInspection { candidates })
    }

    pub(crate) fn recover_mission_impl(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        let payload = format!("recover_mission:{mission_id}");
        self.execute_idempotent(ctx, "recover_mission", &payload, || {
            let mut mission = self.require_mission(mission_id)?;
            if mission.status.is_terminal() {
                return self.get_mission_impl(ctx, mission_id);
            }
            if mission.status == MissionStatus::Requested {
                if let Some((orphan_task, orphan_run)) =
                    self.find_orphan_graph_run_for_mission(mission_id)?
                {
                    let reason = Self::orphan_diagnostic_reason(
                        mission_id,
                        &orphan_task.task_id,
                        &orphan_run,
                    );
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "RecoveryRequiredDetected",
                        mission.mission_id.as_str(),
                        &json!({
                            "mission_id": mission.mission_id,
                            "task_id": orphan_task.task_id,
                            "run_id": orphan_run.run_id,
                            "code": "ORPHAN_GRAPH_RUN_REQUIRES_INTERVENTION",
                            "reason": reason,
                        }),
                    );
                    self.record_audit(
                        ctx,
                        Some(&mission.project_id),
                        "loop.recovery.orphan_detected",
                        orphan_run.run_id.as_str(),
                        "DENY",
                        "NeedsIntervention",
                        &reason,
                    );
                    return Err(AppError::Conflict {
                        kind: "NEEDS_INTERVENTION".to_string(),
                        message: reason,
                    });
                }
                return self.get_mission_impl(ctx, mission_id);
            }
            self.require_active_available_project(&mission.project_id, "recover mission")?;

            let owner_id = format!("loop:recover:{}", ctx.correlation_id);
            let lock = MissionLockGuard::acquire(
                &*self.storage,
                &mission.project_id,
                mission_id,
                &owner_id,
            )?;

            if let Some((orphan_task, orphan_run)) =
                self.find_orphan_graph_run_for_mission(mission_id)?
            {
                let _ = self.block_mission_on_orphan_graph_run(
                    ctx,
                    &mission,
                    &orphan_task,
                    &orphan_run,
                    &lock,
                )?;
                return self.get_mission_impl(ctx, mission_id);
            }

            let attempts = self.storage.list_task_attempts_for_mission(mission_id)?;
            if let Some(active) = attempts.iter().find(|a| a.is_active).cloned() {
                let task = self.require_task(&active.task_id)?;
                let mut run_detail = self.get_graph_run_impl(ctx, &active.run_id)?;

                if matches!(
                    run_detail.run.status,
                    GraphRunStatus::Running
                        | GraphRunStatus::Interrupted
                        | GraphRunStatus::Recovering
                ) {
                    run_detail = self.recover_graph_run_impl(
                        ctx,
                        &active.run_id,
                        &task.granted_permissions,
                    )?;
                }

                let tasks = self.storage.list_tasks_for_mission(mission_id)?;
                let has_remaining = tasks
                    .iter()
                    .any(|t| t.task_id != task.task_id && !t.status.is_terminal());

                if run_detail.run.status == GraphRunStatus::NeedsIntervention {
                    let cont = self.finalize_and_evaluate_attempt(
                        ctx,
                        &mut mission,
                        &task,
                        &active,
                        &run_detail,
                        has_remaining,
                        &lock,
                    )?;
                    let _ = cont;
                    return self.get_mission_impl(ctx, mission_id);
                }

                if matches!(
                    run_detail.run.status,
                    GraphRunStatus::Succeeded
                        | GraphRunStatus::Failed
                        | GraphRunStatus::WaitingApproval
                        | GraphRunStatus::Cancelled
                ) {
                    let ts = UtcTimestamp::now().to_rfc3339_utc();
                    if mission.status == MissionStatus::Blocked
                        || mission.status == MissionStatus::Paused
                    {
                        mission = self.transition_mission_status(
                            ctx,
                            &mission,
                            MissionStatus::Executing,
                            Some("Recovered active GraphRun and resumed Loop"),
                            MissionStatePatch {
                                mission_id: mission.mission_id.clone(),
                                expected_version: Some(mission.version),
                                status: MissionStatus::Executing,
                                plan_hash: None,
                                plan_frozen_at: None,
                                retries_used: None,
                                active_task_id: Some(Some(task.task_id.clone())),
                                pause_requested: Some(false),
                                paused_from_status: Some(None),
                                blocked_reason: Some(None),
                                last_error_code: None,
                                last_error_message: None,
                                fencing_token: Some(lock.fencing_token),
                                started_at: None,
                                completed_at: None,
                                now_utc: ts,
                            },
                        )?;
                    }
                    let cont = self.finalize_and_evaluate_attempt(
                        ctx,
                        &mut mission,
                        &task,
                        &active,
                        &run_detail,
                        has_remaining,
                        &lock,
                    )?;
                    self.emit_loop_event(
                        ctx,
                        &mission.project_id,
                        "RecoveryCompleted",
                        mission.mission_id.as_str(),
                        &json!({ "mission_id": mission.mission_id, "run_id": active.run_id }),
                    );
                    if cont {
                        return self.advance_mission_locked(
                            ctx,
                            mission_id,
                            DEFAULT_MAX_ADVANCE_STEPS,
                            &lock,
                            #[cfg(feature = "test-fault-injection")]
                            None,
                        );
                    }
                    return self.get_mission_impl(ctx, mission_id);
                }
            } else {
                let seq_runs = self.list_sequential_task_runs_if_ready(Some(mission_id), None)?;
                if let Some(active_seq) = seq_runs.into_iter().find(|r| r.is_active) {
                    if matches!(
                        active_seq.status,
                        SequentialTaskRunStatus::RunningAgent
                            | SequentialTaskRunStatus::ValidatingHarness
                            | SequentialTaskRunStatus::RunningTest
                            | SequentialTaskRunStatus::WaitingCommitApproval
                            | SequentialTaskRunStatus::Committing
                            | SequentialTaskRunStatus::NeedsIntervention
                    ) {
                        let ts = UtcTimestamp::now().to_rfc3339_utc();
                        let updated_seq = self.storage.update_sequential_task_run(
                            &SequentialTaskRunPatch {
                                exec_id: active_seq.exec_id.clone(),
                                status: SequentialTaskRunStatus::NeedsIntervention,
                                is_active: Some(true),
                                approval_id: None,
                                commit_approval_id: None,
                                agent_exec_id: None,
                                test_exec_id: None,
                                post_agent_validation_status: None,
                                post_agent_validation_digest: None,
                                commit_sha: None,
                                error_code: Some(Some("INTERRUPTED_RECOVERY".to_string())),
                                error_message: Some(Some(
                                    "Interrupted sequential run marked NeedsIntervention during recovery"
                                        .to_string(),
                                )),
                                finished_at: None,
                                now_utc: ts.clone(),
                            },
                        )?;
                        if let Ok(task) = self.require_task(&updated_seq.task_id) {
                            let reason = format!(
                                "Sequential run {} interrupted; inspect workspace and retry or cancel",
                                updated_seq.exec_id
                            );
                            if !task.status.is_terminal() && task.status != TaskStatus::Blocked {
                                let _ = self.transition_task_status(
                                    &task,
                                    TaskStatus::Blocked,
                                    TaskStatePatch {
                                        task_id: task.task_id.clone(),
                                        status: TaskStatus::Blocked,
                                        attempt_count: None,
                                        latest_run_id: None,
                                        latest_evaluation_id: None,
                                        latest_validation_report_id: None,
                                        blocked_reason: Some(Some(reason.clone())),
                                        last_error_code: Some(Some("INTERRUPTED_RECOVERY".to_string())),
                                        last_error_message: Some(Some(reason.clone())),
                                        now_utc: ts.clone(),
                                    },
                                );
                            }
                            if mission.status != MissionStatus::Blocked {
                                let _ = self.transition_mission_status(
                                    ctx,
                                    &mission,
                                    MissionStatus::Blocked,
                                    Some(&reason),
                                    MissionStatePatch {
                                        mission_id: mission.mission_id.clone(),
                                        expected_version: Some(mission.version),
                                        status: MissionStatus::Blocked,
                                        plan_hash: None,
                                        plan_frozen_at: None,
                                        retries_used: None,
                                        active_task_id: Some(Some(task.task_id.clone())),
                                        pause_requested: None,
                                        paused_from_status: None,
                                        blocked_reason: Some(Some(reason.clone())),
                                        last_error_code: Some(Some("INTERRUPTED_RECOVERY".to_string())),
                                        last_error_message: None,
                                        fencing_token: None,
                                        started_at: None,
                                        completed_at: None,
                                        now_utc: ts,
                                    },
                                );
                            }
                        }
                        return self.get_mission_impl(ctx, mission_id);
                    }
                }
            }

            if mission.status == MissionStatus::Paused || mission.status == MissionStatus::Blocked {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                let _ = self.transition_mission_status(
                    ctx,
                    &mission,
                    MissionStatus::Executing,
                    Some("Recovered Loop coordinator"),
                    MissionStatePatch {
                        mission_id: mission.mission_id.clone(),
                        expected_version: Some(mission.version),
                        status: MissionStatus::Executing,
                        plan_hash: None,
                        plan_frozen_at: None,
                        retries_used: None,
                        active_task_id: None,
                        pause_requested: Some(false),
                        paused_from_status: Some(None),
                        blocked_reason: Some(None),
                        last_error_code: None,
                        last_error_message: None,
                        fencing_token: Some(lock.fencing_token),
                        started_at: None,
                        completed_at: None,
                        now_utc: ts,
                    },
                )?;
            }

            let detail = self.advance_mission_locked(
                ctx,
                mission_id,
                DEFAULT_MAX_ADVANCE_STEPS,
                &lock,
                #[cfg(feature = "test-fault-injection")]
                None,
            )?;
            self.emit_loop_event(
                ctx,
                &detail.mission.project_id,
                "RecoveryCompleted",
                detail.mission.mission_id.as_str(),
                &json!({ "mission_id": detail.mission.mission_id }),
            );
            Ok(detail)
        })
    }
}

/// Derives `RetrySafetyEvidence` from durable `GraphRunDetail`, verifying checkpoint SHA-256
/// integrity, journal chain continuity, and incomplete non-idempotent `NodeIntent` entries.
pub(crate) fn build_retry_safety_evidence(
    run_detail: &GraphRunDetail,
    validation_failed: bool,
) -> RetrySafetyEvidence {
    let journal_non_empty = !run_detail.journal.is_empty();
    let journal_chain_ok = journal_non_empty
        && run_detail
            .journal
            .windows(2)
            .all(|w| w[1].prev_hash == w[0].entry_hash);
    let checkpoints_ok = run_detail
        .checkpoints
        .iter()
        .all(|cp| CheckpointPayload::decode_verified(&cp.state_json, &cp.state_digest).is_ok());
    let evidence_complete = journal_chain_ok && checkpoints_ok;

    // Identify incomplete NodeIntents from execution_journal.
    let mut intent_nodes: HashMap<String, (String, bool)> = HashMap::new();
    let mut settled_execs: HashSet<String> = HashSet::new();
    for entry in &run_detail.journal {
        let parsed: Value = serde_json::from_str(&entry.payload_json).unwrap_or(Value::Null);
        let exec_id = parsed
            .get("node_exec_id")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        match entry.entry_type.as_str() {
            "NodeIntent" => {
                if let Some(id) = exec_id {
                    let node_id = parsed
                        .get("node_id")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    let is_idemp = parsed
                        .get("is_idempotent")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    intent_nodes.insert(id, (node_id, is_idemp));
                }
            }
            "NodeCompleted" | "NodeFailed" | "NodeWaitingApproval" | "NodeCancelled" => {
                if let Some(id) = exec_id {
                    settled_execs.insert(id);
                }
            }
            _ => {}
        }
    }

    let mut incomplete_non_idempotent_intents = Vec::new();
    for (exec_id, (node_id, is_idemp)) in intent_nodes {
        if !settled_execs.contains(&exec_id) && !is_idemp {
            incomplete_non_idempotent_intents.push(node_id);
        }
    }
    incomplete_non_idempotent_intents.sort();

    let node_executions = run_detail
        .node_executions
        .iter()
        .map(|n| NodeSideEffectEvidence {
            node_id: n.node_id.clone(),
            status: n.status,
            side_effect_class: n.side_effect_class,
            is_idempotent: n.is_idempotent,
            error_code: n.error_code.clone(),
        })
        .collect();

    let tool_invocations = run_detail
        .tool_invocations
        .iter()
        .map(|t| ToolInvocationEvidence {
            tool_id: t.tool_id.clone(),
            tool_version: t.tool_version.clone(),
            side_effect_class: t.side_effect_class,
            is_idempotent: t.is_idempotent,
            exit_code: t.exit_code,
        })
        .collect();

    let err_code = run_detail.run.error_code.clone();
    let is_budget = err_code.as_deref() == Some("BudgetExceeded");
    let is_policy = matches!(
        err_code.as_deref(),
        Some(
            "TOOL_PERMISSION_DENIED"
                | "AGENT_TOOL_PROPOSAL_DENIED"
                | "APPROVAL_DENIED"
                | "TOOL_UNAVAILABLE"
                | "TOOL_NOT_REGISTERED"
                | "TOOL_INPUT_SCHEMA_INVALID"
                | "TOOL_OUTPUT_SCHEMA_INVALID"
                | "TOOL_OUTPUT_TOO_LARGE"
        )
    );

    RetrySafetyEvidence {
        run_id: Some(run_detail.run.run_id.clone()),
        run_status: Some(run_detail.run.status),
        error_code: err_code,
        evidence_complete,
        node_executions,
        tool_invocations,
        incomplete_non_idempotent_intents,
        needs_intervention: run_detail.run.status == GraphRunStatus::NeedsIntervention,
        waiting_approval: run_detail.run.status == GraphRunStatus::WaitingApproval,
        budget_exceeded: is_budget,
        cancelled: matches!(
            run_detail.run.status,
            GraphRunStatus::Cancelled | GraphRunStatus::Cancelling
        ),
        validation_failed,
        policy_or_approval_denied: is_policy,
    }
}
