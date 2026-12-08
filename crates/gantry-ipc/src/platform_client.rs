use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gantry_adapters::ProfileIdentity;
use gantry_app::{
    ActorRef, AdvanceMissionInput, AppError, AppResult, ApplyStatusSummary, ApprovalRequestRecord,
    ApproveSourceOperationInput, AsyncJobOutputView, AsyncJobRecord, AuditEventRecord,
    BindTaskGraphInput, ChangePlanDiff, ChangeRequestDetail, ChangeRequestSummary,
    CreateChangeRequestInput, CreateMissionInput, CreateRollbackRequestInput, CreateTaskInput,
    DenyApprovalCommand, DenySourceOperationInput, EventPollResult, ExecuteApprovedGitCommitInput,
    GitCommitRecord, GitDiffReport, GitRepoInfo, GitStageFilesInput, GitStatusReport,
    GrantApprovalCommand, GraphDefinitionDetail, GraphDefinitionSummary, GraphRecoveryInspection,
    GraphRunDetail, GraphRunSummary, GraphValidationResult, HarnessArtifactDetail,
    HarnessArtifactSummary, HarnessOnboardingReport, HarnessOverview, HarnessScanResult,
    HarnessSnapshotSummary, HarnessValidationResult, LoopEvaluationRecord, LoopStatusSummary,
    MissionDetail, MissionPlanValidationResult, MissionRecoveryInspection, MissionSummary,
    PlatformApi, PlatformInfo, ProcessExecutionRecord, ProjectExecutionConfig, ProjectRecord,
    ProviderProfileRecord, ProviderValidationResult, RecoveryInspection, RegisterProjectRequest,
    RegisterProviderProfileInput, RegisterToolInput, ReorderTasksInput, RequestContext,
    RequestGitCommitApprovalInput, RequestTaskRetryInput, ResumeGraphRunInput,
    RetrySafetyInspection, RunProcessRequest, SequentialTaskRunRecord, SetChangePlanInput,
    SetToolAvailabilityInput, SourceApprovalRecord, StartAsyncJobInput, StartGraphRunInput,
    StorageStatus, TaskAttemptRecord, TaskRecord, ToolRecord, ToolValidationResult,
    UpdateMissionInput, UpdateProjectExecutionConfigInput, UpdateProjectMetadataRequest,
    UpdateTaskInput, ValidateGraphInput,
};
use gantry_domain::{
    AsyncJobId, AsyncJobStatus, ChangeRequestId, GraphRunId, HarnessSnapshotId, MissionId,
    ProcessExecutionId, ProjectId, SequentialExecId, TaskId,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::client::LocalIpcClient;
use crate::client_error::{IpcClientError, IpcDispatchPhase};
use crate::discovery_io::read_verified_discovery;
use crate::protocol::{
    EngineShutdownAck, EngineStatusSnapshot, IpcActorContext, IpcClientKind, IpcOperation,
    IpcShutdownMode,
};

const AUTO_SPAWN_TIMEOUT: Duration = Duration::from_secs(12);
const SHUTDOWN_DRAIN_WAIT: Duration = Duration::from_secs(6);
const ASYNC_JOB_POLL_INTERVAL: Duration = Duration::from_millis(25);
const ASYNC_JOB_MAX_WAIT: Duration = Duration::from_secs(620);

/// Transport-neutral `PlatformApi` client communicating exclusively over the local engine daemon IPC.
///
/// Auto-connects (or auto-spawns `gantry-daemon --mode auto` on first use) without direct SQLite access.
pub struct DaemonPlatformClient {
    db_override: Option<PathBuf>,
    profile: Option<String>,
    identity: ProfileIdentity,
    client_kind: IpcClientKind,
    client_version: String,
    client_id: String,
    conn: Mutex<Option<LocalIpcClient>>,
}

impl DaemonPlatformClient {
    pub fn new(
        db_override: Option<PathBuf>,
        profile: Option<String>,
        client_kind: IpcClientKind,
        client_id: impl Into<String>,
    ) -> AppResult<Self> {
        let identity = ProfileIdentity::resolve(db_override.clone(), profile.as_deref())?;
        Ok(Self {
            db_override,
            profile,
            identity,
            client_kind,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            client_id: client_id.into(),
            conn: Mutex::new(None),
        })
    }

    pub fn identity(&self) -> &ProfileIdentity {
        &self.identity
    }

    fn connect_existing_only(&self) -> Result<LocalIpcClient, IpcClientError> {
        LocalIpcClient::connect_for_identity(
            &self.identity,
            self.client_kind,
            self.client_version.clone(),
            self.client_id.clone(),
        )
    }

    fn connect_or_spawn(&self) -> AppResult<LocalIpcClient> {
        match self.connect_existing_only() {
            Ok(client) => Ok(client),
            Err(first_err) => {
                if !matches!(first_err.phase(), IpcDispatchPhase::NotDispatched) {
                    return Err(first_err.to_legacy_display_app_error());
                }
                if matches!(first_err, IpcClientError::SecurityRejected { .. }) {
                    return Err(first_err.to_legacy_display_app_error());
                }
                self.spawn_auto_daemon()?;
                let deadline = Instant::now() + AUTO_SPAWN_TIMEOUT;
                let mut last_err = first_err;
                while Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                    match self.connect_existing_only() {
                        Ok(client) => return Ok(client),
                        Err(err) => last_err = err,
                    }
                }
                Err(last_err.to_legacy_display_app_error())
            }
        }
    }

    fn resolve_daemon_binary() -> PathBuf {
        if let Some(explicit) = std::env::var_os("GANTRY_DAEMON_BIN") {
            let candidate = PathBuf::from(explicit);
            if candidate.exists() {
                return candidate;
            }
        }
        let exe_name = if cfg!(windows) {
            "gantry-daemon.exe"
        } else {
            "gantry-daemon"
        };
        if let Ok(cur_exe) = std::env::current_exe() {
            for anc in cur_exe.ancestors().skip(1) {
                let candidate = anc.join(exe_name);
                if candidate.exists() {
                    return candidate;
                }
                let debug_candidate = anc.join("debug").join(exe_name);
                if debug_candidate.exists() {
                    return debug_candidate;
                }
            }
        }
        PathBuf::from(exe_name)
    }

    #[cfg(windows)]
    fn spawn_auto_daemon(&self) -> AppResult<()> {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Threading::{
            CreateProcessW, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, PROCESS_INFORMATION,
            STARTF_USESTDHANDLES, STARTUPINFOW,
        };

        let bin = Self::resolve_daemon_binary();
        let mut args: Vec<OsString> = vec![
            bin.as_os_str().to_os_string(),
            OsString::from("--mode"),
            OsString::from("auto"),
            OsString::from("--db"),
        ];
        if let Some(ref db_path) = self.db_override {
            args.push(db_path.as_os_str().to_os_string());
        } else {
            args.push(OsString::from(&self.identity.canonical_db_path));
        }
        if let Some(ref profile) = self.profile {
            args.push(OsString::from("--profile"));
            args.push(OsString::from(profile));
        }

        let app_wide: Vec<u16> = bin
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut cmd_wide = encode_windows_command_line(&args);

        let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdInput = INVALID_HANDLE_VALUE;
        si.hStdOutput = INVALID_HANDLE_VALUE;
        si.hStdError = INVALID_HANDLE_VALUE;

        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

        // bInheritHandles = 0 (FALSE) prevents gantry-daemon from inheriting any caller
        // stdout/stderr pipe handles while still keeping an isolated detached process group.
        let ok = unsafe {
            CreateProcessW(
                app_wide.as_ptr(),
                cmd_wide.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(AppError::Configuration {
                message: format!(
                    "failed to auto-start gantry-daemon ({}): {err}",
                    bin.display()
                ),
            });
        }
        unsafe {
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn spawn_auto_daemon(&self) -> AppResult<()> {
        let bin = Self::resolve_daemon_binary();
        let mut cmd = Command::new(&bin);
        cmd.arg("--mode").arg("auto");
        if let Some(ref db_path) = self.db_override {
            cmd.arg("--db").arg(db_path);
        } else {
            cmd.arg("--db").arg(&self.identity.canonical_db_path);
        }
        if let Some(ref profile) = self.profile {
            cmd.arg("--profile").arg(profile);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        cmd.spawn().map_err(|err| AppError::Configuration {
            message: format!(
                "failed to auto-start gantry-daemon ({}): {err}",
                bin.display()
            ),
        })?;
        Ok(())
    }

    fn actor_from_ctx(&self, actor: &ActorRef) -> AppResult<IpcActorContext> {
        match (actor, self.client_kind) {
            (ActorRef::CliUser, IpcClientKind::Cli) => Ok(IpcActorContext::CliUser),
            (ActorRef::GuiUser, IpcClientKind::Desktop) => Ok(IpcActorContext::GuiUser),
            (ActorRef::CliUser, IpcClientKind::Desktop) => Ok(IpcActorContext::GuiUser),
            (ActorRef::GuiUser, IpcClientKind::Cli) => Ok(IpcActorContext::CliUser),
            (ActorRef::SystemRecovery, _) => Err(AppError::PolicyViolation {
                rule: "SELF_OR_SYSTEM_APPROVAL_FORBIDDEN".to_string(),
                message: "IPC clients cannot spoof SystemRecovery actor".to_string(),
            }),
        }
    }

    fn call_unary<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        op: IpcOperation,
        ctx: &RequestContext,
        params: &Req,
    ) -> AppResult<Resp> {
        let ipc_actor = self.actor_from_ctx(&ctx.actor)?;
        let corr = ctx.correlation_id.to_string();
        let idemp = ctx.idempotency_key.as_deref();

        let mut guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for attempt in 0..2 {
            if guard.is_none() {
                *guard = Some(self.connect_or_spawn()?);
            }
            let client = guard.as_mut().expect("connection populated");
            match client.call(op, ipc_actor, corr.clone(), idemp, params) {
                Ok(resp) => return Ok(resp),
                Err(err) => {
                    *guard = None;
                    if attempt == 0 && matches!(err, IpcClientError::TransportBeforeDispatch { .. })
                    {
                        continue;
                    }
                    return Err(err.to_legacy_display_app_error());
                }
            }
        }
        Err(AppError::Domain {
            message: "IPC call failed after reconnect retry".to_string(),
        })
    }

    fn call_async_job<Resp: DeserializeOwned>(
        &self,
        ctx: &RequestContext,
        mission_id: Option<MissionId>,
        task_id: Option<TaskId>,
        operation: &str,
        params_json: serde_json::Value,
    ) -> AppResult<Resp> {
        let job: AsyncJobRecord = self.call_unary(
            IpcOperation::StartAsyncJob,
            ctx,
            &StartAsyncJobInput {
                project_id: None,
                mission_id,
                task_id,
                operation: operation.to_string(),
                params_json,
            },
        )?;
        let deadline = Instant::now() + ASYNC_JOB_MAX_WAIT;
        loop {
            let latest: AsyncJobRecord = self.call_unary(
                IpcOperation::GetAsyncJob,
                ctx,
                &serde_json::json!({ "job_id": job.job_id }),
            )?;
            match latest.status {
                AsyncJobStatus::Succeeded => {
                    let raw = latest.result_json.ok_or_else(|| AppError::Domain {
                        message: format!(
                            "async job '{}' succeeded without result payload",
                            latest.job_id
                        ),
                    })?;
                    return serde_json::from_str::<Resp>(&raw).map_err(|err| AppError::Domain {
                        message: format!(
                            "failed decoding async job '{}' result payload: {err}",
                            latest.job_id
                        ),
                    });
                }
                AsyncJobStatus::Failed
                | AsyncJobStatus::Cancelled
                | AsyncJobStatus::Interrupted => {
                    return Err(map_async_job_failure(
                        latest.error_code.as_deref(),
                        latest.error_message.as_deref(),
                    ));
                }
                AsyncJobStatus::Queued | AsyncJobStatus::Running => {
                    if Instant::now() >= deadline {
                        return Err(AppError::Domain {
                            message: format!("timed out waiting for async job '{}'", latest.job_id),
                        });
                    }
                    std::thread::sleep(ASYNC_JOB_POLL_INTERVAL);
                }
            }
        }
    }

    pub fn try_engine_status(&self) -> AppResult<Option<EngineStatusSnapshot>> {
        let mut guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            match self.connect_existing_only() {
                Ok(client) => *guard = Some(client),
                Err(_) => return Ok(None),
            }
        }
        let actor = match self.client_kind {
            IpcClientKind::Cli => IpcActorContext::CliUser,
            IpcClientKind::Desktop => IpcActorContext::GuiUser,
        };
        if let Some(client) = guard.as_mut() {
            match client.engine_status(actor) {
                Ok(snap) => Ok(Some(snap)),
                Err(_) => {
                    *guard = None;
                    Ok(None)
                }
            }
        } else {
            Ok(None)
        }
    }

    pub fn engine_start(&self) -> AppResult<EngineStatusSnapshot> {
        let mut guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            *guard = Some(self.connect_or_spawn()?);
        }
        let actor = match self.client_kind {
            IpcClientKind::Cli => IpcActorContext::CliUser,
            IpcClientKind::Desktop => IpcActorContext::GuiUser,
        };
        let client = guard.as_mut().expect("connection populated");
        client
            .engine_status(actor)
            .map_err(|e| e.to_legacy_display_app_error())
    }

    pub fn engine_shutdown(&self, mode: IpcShutdownMode) -> AppResult<Option<EngineShutdownAck>> {
        let mut guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut client = if let Some(existing) = guard.take() {
            existing
        } else {
            match self.connect_existing_only() {
                Ok(c) => c,
                Err(_) => return Ok(None),
            }
        };
        let actor = match self.client_kind {
            IpcClientKind::Cli => IpcActorContext::CliUser,
            IpcClientKind::Desktop => IpcActorContext::GuiUser,
        };
        let ack = client
            .engine_shutdown(actor, mode)
            .map_err(|e| e.to_legacy_display_app_error())?;
        drop(client);

        let deadline = Instant::now() + SHUTDOWN_DRAIN_WAIT;
        while Instant::now() < deadline {
            if read_verified_discovery(&self.identity).is_err()
                && !Path::new(&self.identity.runtime_dir)
                    .join("runtime.db-wal")
                    .exists()
            {
                break;
            }
            if self.connect_existing_only().is_err()
                && read_verified_discovery(&self.identity).is_err()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        Ok(Some(ack))
    }
}

fn map_async_job_failure(code: Option<&str>, message: Option<&str>) -> AppError {
    let code_str = code.unwrap_or("ASYNC_JOB_FAILED");
    let msg = message.unwrap_or("async job failed").to_string();
    match code_str {
        "APPROVAL_ERROR" => AppError::ApprovalError { message: msg },
        "VALIDATION_FAILED" => AppError::ValidationFailed {
            message: msg,
            diagnostics: Vec::new(),
        },
        "CONFIGURATION_ERROR" => AppError::Configuration { message: msg },
        "NOT_FOUND" => AppError::NotFound {
            entity: "Resource".to_string(),
            id: code_str.to_string(),
        },
        "GIT_PUSH_DISABLED"
        | "GIT_STAGE_FORBIDDEN_PATH"
        | "GIT_EXPLICIT_PATH_REQUIRED"
        | "GIT_INTERNAL_PATH_FORBIDDEN"
        | "GIT_ABSOLUTE_PATH_FORBIDDEN"
        | "GIT_RELATIVE_DOT_FORBIDDEN"
        | "GIT_PATH_ESCAPE_FORBIDDEN"
        | "GIT_SYMLINK_ESCAPE_FORBIDDEN"
        | "GIT_ROOT_ESCAPE_FORBIDDEN"
        | "GIT_ROOT_SYMLINK_FORBIDDEN"
        | "PROCESS_CWD_SYMLINK_FORBIDDEN"
        | "SELF_OR_SYSTEM_APPROVAL_FORBIDDEN"
        | "PROJECT_NOT_ONBOARDED"
        | "PROJECT_ARCHIVED"
        | "PROJECT_ROOT_UNAVAILABLE" => AppError::PolicyViolation {
            rule: code_str.to_string(),
            message: msg,
        },
        "AGENT_ALREADY_ACTIVE"
        | "APPROVAL_DRIFT_DETECTED"
        | "APPROVAL_DIGEST_MISMATCH"
        | "INVALID_GANTRY_ENTRY"
        | "SOURCE_APPROVAL_NOT_PENDING"
        | "STAGED_DIFF_DRIFT_DETECTED"
        | "STAGED_FILES_DRIFT_DETECTED"
        | "STAGED_FILES_MISMATCH"
        | "NEEDS_INTERVENTION"
        | "MISSION_NOT_ACTIVE"
        | "ACTIVE_ATTEMPT_EXISTS"
        | "LOCK_CONFLICT" => AppError::Conflict {
            kind: code_str.to_string(),
            message: msg,
        },
        _ => AppError::Domain { message: msg },
    }
}

impl PlatformApi for DaemonPlatformClient {
    fn get_platform_info(&self, ctx: &RequestContext) -> AppResult<PlatformInfo> {
        self.call_unary(IpcOperation::GetPlatformInfo, ctx, &serde_json::json!({}))
    }

    fn get_storage_status(&self, ctx: &RequestContext) -> AppResult<StorageStatus> {
        self.call_unary(IpcOperation::GetStorageStatus, ctx, &serde_json::json!({}))
    }

    fn register_project(
        &self,
        ctx: &RequestContext,
        req: RegisterProjectRequest,
    ) -> AppResult<ProjectRecord> {
        self.call_unary(IpcOperation::RegisterProject, ctx, &req)
    }

    fn list_projects(&self, ctx: &RequestContext) -> AppResult<Vec<ProjectRecord>> {
        self.call_unary(IpcOperation::ListProjects, ctx, &serde_json::json!({}))
    }

    fn get_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord> {
        self.call_unary(
            IpcOperation::GetProject,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn update_project_metadata(
        &self,
        ctx: &RequestContext,
        req: UpdateProjectMetadataRequest,
    ) -> AppResult<ProjectRecord> {
        self.call_unary(IpcOperation::UpdateProjectMetadata, ctx, &req)
    }

    fn archive_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord> {
        self.call_unary(
            IpcOperation::ArchiveProject,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn reactivate_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord> {
        self.call_unary(
            IpcOperation::ReactivateProject,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn scan_project_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessScanResult> {
        self.call_unary(
            IpcOperation::ScanProjectHarness,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_harness_overview(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessOverview> {
        self.call_unary(
            IpcOperation::GetHarnessOverview,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn list_harness_artifacts(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<HarnessArtifactSummary>> {
        self.call_unary(
            IpcOperation::ListHarnessArtifacts,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_harness_artifact(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<HarnessArtifactDetail> {
        self.call_unary(
            IpcOperation::GetHarnessArtifact,
            ctx,
            &serde_json::json!({ "project_id": project_id, "relative_path": relative_path }),
        )
    }

    fn validate_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessValidationResult> {
        self.call_unary(
            IpcOperation::ValidateHarness,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_harness_snapshot(
        &self,
        ctx: &RequestContext,
        snapshot_id: &HarnessSnapshotId,
    ) -> AppResult<HarnessSnapshotSummary> {
        self.call_unary(
            IpcOperation::GetHarnessSnapshot,
            ctx,
            &serde_json::json!({ "snapshot_id": snapshot_id }),
        )
    }

    fn create_harness_change_request(
        &self,
        ctx: &RequestContext,
        req: CreateChangeRequestInput,
    ) -> AppResult<ChangeRequestSummary> {
        self.call_unary(IpcOperation::CreateHarnessChangeRequest, ctx, &req)
    }

    fn get_harness_change_request(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ChangeRequestDetail> {
        self.call_unary(
            IpcOperation::GetHarnessChangeRequest,
            ctx,
            &serde_json::json!({ "change_id": change_id }),
        )
    }

    fn list_harness_change_requests(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>> {
        self.call_unary(
            IpcOperation::ListHarnessChangeRequests,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn set_change_plan(
        &self,
        ctx: &RequestContext,
        req: SetChangePlanInput,
    ) -> AppResult<ChangeRequestDetail> {
        self.call_unary(IpcOperation::SetChangePlan, ctx, &req)
    }

    fn get_change_plan_diff(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ChangePlanDiff> {
        self.call_unary(
            IpcOperation::GetChangePlanDiff,
            ctx,
            &serde_json::json!({ "change_id": change_id }),
        )
    }

    fn validate_harness_change_request(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<HarnessValidationResult> {
        self.call_unary(
            IpcOperation::ValidateHarnessChangeRequest,
            ctx,
            &serde_json::json!({ "change_id": change_id }),
        )
    }

    fn grant_approval(
        &self,
        ctx: &RequestContext,
        cmd: GrantApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord> {
        self.call_unary(IpcOperation::GrantApproval, ctx, &cmd)
    }

    fn deny_approval(
        &self,
        ctx: &RequestContext,
        cmd: DenyApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord> {
        self.call_unary(IpcOperation::DenyApproval, ctx, &cmd)
    }

    fn apply_approved_harness_change(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.call_unary(
            IpcOperation::ApplyApprovedHarnessChange,
            ctx,
            &serde_json::json!({ "change_id": change_id }),
        )
    }

    fn create_rollback_change_request(
        &self,
        ctx: &RequestContext,
        req: CreateRollbackRequestInput,
    ) -> AppResult<ChangeRequestDetail> {
        self.call_unary(IpcOperation::CreateRollbackChangeRequest, ctx, &req)
    }

    fn get_change_apply_status(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.call_unary(
            IpcOperation::GetChangeApplyStatus,
            ctx,
            &serde_json::json!({ "change_id": change_id }),
        )
    }

    fn inspect_harness_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<RecoveryInspection> {
        self.call_unary(
            IpcOperation::InspectHarnessRecovery,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn recover_harness_change(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.call_unary(
            IpcOperation::RecoverHarnessChange,
            ctx,
            &serde_json::json!({ "change_id": change_id }),
        )
    }

    fn list_audit_events(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        limit: usize,
    ) -> AppResult<Vec<AuditEventRecord>> {
        self.call_unary(
            IpcOperation::ListAuditEvents,
            ctx,
            &serde_json::json!({ "project_id": project_id, "limit": limit }),
        )
    }

    fn list_graph_definitions(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GraphDefinitionSummary>> {
        self.call_unary(
            IpcOperation::ListGraphDefinitions,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_graph_definition(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<GraphDefinitionDetail> {
        self.call_unary(
            IpcOperation::GetGraphDefinition,
            ctx,
            &serde_json::json!({ "project_id": project_id, "relative_path": relative_path }),
        )
    }

    fn validate_graph_definition(
        &self,
        ctx: &RequestContext,
        req: ValidateGraphInput,
    ) -> AppResult<GraphValidationResult> {
        self.call_unary(IpcOperation::ValidateGraphDefinition, ctx, &req)
    }

    fn start_graph_run(
        &self,
        ctx: &RequestContext,
        req: StartGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        self.call_async_job(
            ctx,
            None,
            None,
            "start_graph_run",
            serde_json::to_value(&req).unwrap_or_default(),
        )
    }

    fn get_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
    ) -> AppResult<GraphRunDetail> {
        self.call_unary(
            IpcOperation::GetGraphRun,
            ctx,
            &serde_json::json!({ "run_id": run_id }),
        )
    }

    fn list_graph_runs(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>> {
        self.call_unary(
            IpcOperation::ListGraphRuns,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn cancel_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
    ) -> AppResult<GraphRunDetail> {
        self.call_unary(
            IpcOperation::CancelGraphRun,
            ctx,
            &serde_json::json!({ "run_id": run_id }),
        )
    }

    fn resume_graph_run(
        &self,
        ctx: &RequestContext,
        req: ResumeGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        self.call_async_job(
            ctx,
            None,
            None,
            "resume_graph_run",
            serde_json::to_value(&req).unwrap_or_default(),
        )
    }

    fn inspect_graph_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<GraphRecoveryInspection> {
        self.call_unary(
            IpcOperation::InspectGraphRecovery,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn recover_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        granted_permissions: Vec<String>,
    ) -> AppResult<GraphRunDetail> {
        self.call_async_job(
            ctx,
            None,
            None,
            "recover_graph_run",
            serde_json::json!({ "run_id": run_id, "granted_permissions": granted_permissions }),
        )
    }

    fn register_tool(&self, ctx: &RequestContext, req: RegisterToolInput) -> AppResult<ToolRecord> {
        self.call_unary(IpcOperation::RegisterTool, ctx, &req)
    }

    fn list_tools(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ToolRecord>> {
        self.call_unary(
            IpcOperation::ListTools,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_tool(
        &self,
        ctx: &RequestContext,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ToolRecord> {
        self.call_unary(
            IpcOperation::GetTool,
            ctx,
            &serde_json::json!({ "tool_id": tool_id, "version": version, "project_id": project_id }),
        )
    }

    fn validate_tool_definition(
        &self,
        ctx: &RequestContext,
        req: RegisterToolInput,
    ) -> AppResult<ToolValidationResult> {
        self.call_unary(IpcOperation::ValidateToolDefinition, ctx, &req)
    }

    fn set_tool_availability(
        &self,
        ctx: &RequestContext,
        req: SetToolAvailabilityInput,
    ) -> AppResult<ToolRecord> {
        self.call_unary(IpcOperation::SetToolAvailability, ctx, &req)
    }

    fn register_provider_profile(
        &self,
        ctx: &RequestContext,
        req: RegisterProviderProfileInput,
    ) -> AppResult<ProviderProfileRecord> {
        self.call_unary(IpcOperation::RegisterProviderProfile, ctx, &req)
    }

    fn list_provider_profiles(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ProviderProfileRecord>> {
        self.call_unary(
            IpcOperation::ListProviderProfiles,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_provider_profile(
        &self,
        ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderProfileRecord> {
        self.call_unary(
            IpcOperation::GetProviderProfile,
            ctx,
            &serde_json::json!({ "profile_id": profile_id, "project_id": project_id }),
        )
    }

    fn validate_provider_profile(
        &self,
        ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderValidationResult> {
        self.call_unary(
            IpcOperation::ValidateProviderProfile,
            ctx,
            &serde_json::json!({ "profile_id": profile_id, "project_id": project_id }),
        )
    }

    fn poll_events(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        after_seq: i64,
        limit: usize,
    ) -> AppResult<EventPollResult> {
        self.call_unary(
            IpcOperation::PollEvents,
            ctx,
            &serde_json::json!({ "project_id": project_id, "after_seq": after_seq, "limit": limit }),
        )
    }

    fn create_mission(
        &self,
        ctx: &RequestContext,
        req: CreateMissionInput,
    ) -> AppResult<MissionSummary> {
        self.call_unary(IpcOperation::CreateMission, ctx, &req)
    }

    fn list_missions(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<MissionSummary>> {
        self.call_unary(
            IpcOperation::ListMissions,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.call_unary(
            IpcOperation::GetMission,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn update_mission(
        &self,
        ctx: &RequestContext,
        req: UpdateMissionInput,
    ) -> AppResult<MissionSummary> {
        self.call_unary(IpcOperation::UpdateMission, ctx, &req)
    }

    fn validate_mission_plan(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionPlanValidationResult> {
        self.call_unary(
            IpcOperation::ValidateMissionPlan,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn start_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.call_async_job(
            ctx,
            Some(mission_id.clone()),
            None,
            "start_mission",
            serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn advance_mission(
        &self,
        ctx: &RequestContext,
        req: AdvanceMissionInput,
    ) -> AppResult<MissionDetail> {
        self.call_async_job(
            ctx,
            Some(req.mission_id.clone()),
            None,
            "advance_mission",
            serde_json::to_value(&req).unwrap_or_default(),
        )
    }

    fn pause_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionSummary> {
        self.call_unary(
            IpcOperation::PauseMission,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn resume_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.call_async_job(
            ctx,
            Some(mission_id.clone()),
            None,
            "resume_mission",
            serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn cancel_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.call_unary(
            IpcOperation::CancelMission,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn inspect_mission_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<MissionRecoveryInspection> {
        self.call_unary(
            IpcOperation::InspectMissionRecovery,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn recover_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.call_async_job(
            ctx,
            Some(mission_id.clone()),
            None,
            "recover_mission",
            serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn create_task(&self, ctx: &RequestContext, req: CreateTaskInput) -> AppResult<TaskRecord> {
        self.call_unary(IpcOperation::CreateTask, ctx, &req)
    }

    fn list_tasks(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskRecord>> {
        self.call_unary(
            IpcOperation::ListTasks,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn get_task(&self, ctx: &RequestContext, task_id: &TaskId) -> AppResult<TaskRecord> {
        self.call_unary(
            IpcOperation::GetTask,
            ctx,
            &serde_json::json!({ "task_id": task_id }),
        )
    }

    fn update_task(&self, ctx: &RequestContext, req: UpdateTaskInput) -> AppResult<TaskRecord> {
        self.call_unary(IpcOperation::UpdateTask, ctx, &req)
    }

    fn reorder_tasks(
        &self,
        ctx: &RequestContext,
        req: ReorderTasksInput,
    ) -> AppResult<Vec<TaskRecord>> {
        self.call_unary(IpcOperation::ReorderTasks, ctx, &req)
    }

    fn bind_task_graph(
        &self,
        ctx: &RequestContext,
        req: BindTaskGraphInput,
    ) -> AppResult<TaskRecord> {
        self.call_unary(IpcOperation::BindTaskGraph, ctx, &req)
    }

    fn list_task_attempts(
        &self,
        ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<Vec<TaskAttemptRecord>> {
        self.call_unary(
            IpcOperation::ListTaskAttempts,
            ctx,
            &serde_json::json!({ "task_id": task_id }),
        )
    }

    fn request_task_retry(
        &self,
        ctx: &RequestContext,
        req: RequestTaskRetryInput,
    ) -> AppResult<MissionDetail> {
        self.call_async_job(
            ctx,
            None,
            Some(req.task_id.clone()),
            "request_task_retry",
            serde_json::to_value(&req).unwrap_or_default(),
        )
    }

    fn get_loop_status(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<LoopStatusSummary> {
        self.call_unary(
            IpcOperation::GetLoopStatus,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn list_loop_evaluations(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<LoopEvaluationRecord>> {
        self.call_unary(
            IpcOperation::ListLoopEvaluations,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn inspect_retry_safety(
        &self,
        ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<RetrySafetyInspection> {
        self.call_unary(
            IpcOperation::InspectRetrySafety,
            ctx,
            &serde_json::json!({ "task_id": task_id }),
        )
    }

    fn onboard_project_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessOnboardingReport> {
        self.call_unary(
            IpcOperation::OnboardProjectHarness,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn select_active_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        self.call_unary(
            IpcOperation::SelectActiveProject,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn get_active_project(&self, ctx: &RequestContext) -> AppResult<Option<ProjectRecord>> {
        self.call_unary(IpcOperation::GetActiveProject, ctx, &serde_json::json!({}))
    }

    fn get_project_execution_config(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        self.call_unary(
            IpcOperation::GetProjectExecutionConfig,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn update_project_execution_config(
        &self,
        ctx: &RequestContext,
        req: UpdateProjectExecutionConfigInput,
    ) -> AppResult<ProjectExecutionConfig> {
        self.call_unary(IpcOperation::UpdateProjectExecutionConfig, ctx, &req)
    }

    fn list_source_approvals(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        self.call_unary(
            IpcOperation::ListSourceApprovals,
            ctx,
            &serde_json::json!({ "project_id": project_id, "mission_id": mission_id }),
        )
    }

    fn get_source_approval(
        &self,
        ctx: &RequestContext,
        approval_id: &str,
    ) -> AppResult<SourceApprovalRecord> {
        self.call_unary(
            IpcOperation::GetSourceApproval,
            ctx,
            &serde_json::json!({ "approval_id": approval_id }),
        )
    }

    fn approve_source_operation(
        &self,
        ctx: &RequestContext,
        req: ApproveSourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.call_unary(IpcOperation::ApproveSourceOperation, ctx, &req)
    }

    fn deny_source_operation(
        &self,
        ctx: &RequestContext,
        req: DenySourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.call_unary(IpcOperation::DenySourceOperation, ctx, &req)
    }

    fn list_sequential_task_runs(
        &self,
        ctx: &RequestContext,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        self.call_unary(
            IpcOperation::ListSequentialTaskRuns,
            ctx,
            &serde_json::json!({ "mission_id": mission_id, "task_id": task_id }),
        )
    }

    fn get_sequential_task_run(
        &self,
        ctx: &RequestContext,
        exec_id: &SequentialExecId,
    ) -> AppResult<SequentialTaskRunRecord> {
        self.call_unary(
            IpcOperation::GetSequentialTaskRun,
            ctx,
            &serde_json::json!({ "exec_id": exec_id }),
        )
    }

    fn run_agent_process(
        &self,
        ctx: &RequestContext,
        req: RunProcessRequest,
    ) -> AppResult<ProcessExecutionRecord> {
        self.call_async_job(
            ctx,
            req.mission_id.clone(),
            req.task_id.clone(),
            "run_agent_process",
            serde_json::to_value(&req).unwrap_or_default(),
        )
    }

    fn run_test_command(
        &self,
        ctx: &RequestContext,
        req: RunProcessRequest,
    ) -> AppResult<ProcessExecutionRecord> {
        self.call_async_job(
            ctx,
            req.mission_id.clone(),
            req.task_id.clone(),
            "run_test_command",
            serde_json::to_value(&req).unwrap_or_default(),
        )
    }

    fn list_process_executions(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        self.call_unary(
            IpcOperation::ListProcessExecutions,
            ctx,
            &serde_json::json!({
                "project_id": project_id,
                "mission_id": mission_id,
                "task_id": task_id
            }),
        )
    }

    fn get_process_execution(
        &self,
        ctx: &RequestContext,
        proc_id: &ProcessExecutionId,
    ) -> AppResult<ProcessExecutionRecord> {
        self.call_unary(
            IpcOperation::GetProcessExecution,
            ctx,
            &serde_json::json!({ "proc_id": proc_id }),
        )
    }

    fn git_inspect_repo(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<GitRepoInfo> {
        self.call_unary(
            IpcOperation::GitInspectRepo,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn git_status(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<GitStatusReport> {
        self.call_unary(
            IpcOperation::GitStatus,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn git_diff(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        staged: bool,
        files: Vec<String>,
    ) -> AppResult<GitDiffReport> {
        self.call_unary(
            IpcOperation::GitDiff,
            ctx,
            &serde_json::json!({ "project_id": project_id, "staged": staged, "files": files }),
        )
    }

    fn git_stage_files(
        &self,
        ctx: &RequestContext,
        req: GitStageFilesInput,
    ) -> AppResult<(GitStatusReport, GitDiffReport)> {
        self.call_unary(IpcOperation::GitStageFiles, ctx, &req)
    }

    fn request_git_commit_approval(
        &self,
        ctx: &RequestContext,
        req: RequestGitCommitApprovalInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.call_unary(IpcOperation::RequestGitCommitApproval, ctx, &req)
    }

    fn execute_approved_git_commit(
        &self,
        ctx: &RequestContext,
        req: ExecuteApprovedGitCommitInput,
    ) -> AppResult<GitCommitRecord> {
        self.call_unary(IpcOperation::ExecuteApprovedGitCommit, ctx, &req)
    }

    fn list_git_commits(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GitCommitRecord>> {
        self.call_unary(
            IpcOperation::ListGitCommits,
            ctx,
            &serde_json::json!({ "project_id": project_id }),
        )
    }

    fn start_async_job(
        &self,
        ctx: &RequestContext,
        req: StartAsyncJobInput,
    ) -> AppResult<AsyncJobRecord> {
        self.call_unary(IpcOperation::StartAsyncJob, ctx, &req)
    }

    fn get_async_job(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        self.call_unary(
            IpcOperation::GetAsyncJob,
            ctx,
            &serde_json::json!({ "job_id": job_id }),
        )
    }

    fn list_async_jobs(
        &self,
        ctx: &RequestContext,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<AsyncJobRecord>> {
        self.call_unary(
            IpcOperation::ListAsyncJobs,
            ctx,
            &serde_json::json!({ "mission_id": mission_id }),
        )
    }

    fn read_async_job_output(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobOutputView> {
        self.call_unary(
            IpcOperation::ReadAsyncJobOutput,
            ctx,
            &serde_json::json!({ "job_id": job_id }),
        )
    }

    fn cancel_async_job(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        self.call_unary(
            IpcOperation::CancelAsyncJob,
            ctx,
            &serde_json::json!({ "job_id": job_id }),
        )
    }
}

#[cfg(windows)]
fn encode_windows_command_line(args: &[std::ffi::OsString]) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    let mut out: Vec<u16> = Vec::new();
    for (idx, arg) in args.iter().enumerate() {
        if idx > 0 {
            out.push(b' ' as u16);
        }
        let units: Vec<u16> = arg.encode_wide().collect();
        let needs_quotes = units.is_empty()
            || units
                .iter()
                .any(|&u| u == b' ' as u16 || u == b'\t' as u16 || u == b'"' as u16);
        if !needs_quotes {
            out.extend_from_slice(&units);
            continue;
        }
        out.push(b'"' as u16);
        let mut backslashes: usize = 0;
        for &u in &units {
            if u == b'\\' as u16 {
                backslashes += 1;
            } else if u == b'"' as u16 {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push(b'\\' as u16);
                }
                out.push(b'"' as u16);
                backslashes = 0;
            } else {
                for _ in 0..backslashes {
                    out.push(b'\\' as u16);
                }
                backslashes = 0;
                out.push(u);
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push(b'\\' as u16);
        }
        out.push(b'"' as u16);
    }
    out.push(0);
    out
}

#[cfg(all(test, windows))]
mod windows_cmd_tests {
    use super::encode_windows_command_line;
    use std::ffi::OsString;

    fn decode(wide: &[u16]) -> String {
        assert_eq!(wide.last().copied(), Some(0));
        String::from_utf16(&wide[..wide.len() - 1]).expect("valid utf-16")
    }

    #[test]
    fn encode_windows_command_line_quotes_spaces_quotes_and_trailing_backslashes() {
        let encoded = encode_windows_command_line(&[
            OsString::from(r"C:\Program Files\Gantry\gantry-daemon.exe"),
            OsString::from("--db"),
            OsString::from(r#"C:\tmp\dir with "quote"\"#),
            OsString::from(""),
            OsString::from("plain"),
        ]);
        assert_eq!(
            decode(&encoded),
            r#""C:\Program Files\Gantry\gantry-daemon.exe" --db "C:\tmp\dir with \"quote\"\\" "" plain"#
        );
    }
}
