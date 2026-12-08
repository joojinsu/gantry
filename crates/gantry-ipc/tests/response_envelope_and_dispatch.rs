use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use gantry_app::daemon::DaemonStatusSnapshot;
use gantry_app::daemon::ShutdownPhase;
use gantry_app::{
    ActorRef, AppError, AppResult, ApplyStatusSummary, ApprovalRequestRecord,
    ApproveSourceOperationInput, AsyncJobOutputView, AsyncJobRecord, AuditEventRecord,
    BindTaskGraphInput, ChangePlanDiff, ChangeRequestDetail, ChangeRequestSummary,
    CreateChangeRequestInput, CreateMissionInput, CreateRollbackRequestInput, CreateTaskInput,
    DaemonControlHandle, DaemonMode, DaemonState, DenyApprovalCommand, DenySourceOperationInput,
    EventPollResult, ExecuteApprovedGitCommitInput, GitCommitRecord, GitDiffReport, GitRepoInfo,
    GitStageFilesInput, GitStatusReport, GrantApprovalCommand, GraphDefinitionDetail,
    GraphDefinitionSummary, GraphRecoveryInspection, GraphRunDetail, GraphRunSummary,
    GraphValidationResult, HarnessArtifactDetail, HarnessArtifactSummary, HarnessOnboardingReport,
    HarnessOverview, HarnessScanResult, HarnessSnapshotSummary, HarnessValidationResult,
    LoopEvaluationRecord, LoopStatusSummary, MissionDetail, MissionPlanValidationResult,
    MissionRecoveryInspection, MissionSummary, PlatformApi, PlatformInfo, ProcessExecutionRecord,
    ProjectExecutionConfig, ProjectRecord, ProviderCapabilities, ProviderKind,
    ProviderProfileRecord, ProviderValidationResult, RecoveryInspection, RegisterProjectRequest,
    RegisterProviderProfileInput, RegisterToolInput, ReorderTasksInput, RequestContext,
    RequestGitCommitApprovalInput, RequestTaskRetryInput, ResumeGraphRunInput,
    RetrySafetyInspection, SequentialTaskRunRecord, SetChangePlanInput, SetToolAvailabilityInput,
    ShutdownMode, ShutdownOutcome, SimpleSchema, SourceApprovalRecord, StartAsyncJobInput,
    StartGraphRunInput, StorageStatus, TaskAttemptRecord, TaskRecord, ToolAvailability, ToolRecord,
    ToolValidationResult, UpdateMissionInput, UpdateProjectExecutionConfigInput,
    UpdateProjectMetadataRequest, UpdateTaskInput, ValidateGraphInput,
};
use gantry_domain::{
    ApprovalMode, AsyncJobId, ChangeOrigin, ChangeRequestId, CorrelationId, GraphRunId,
    HarnessSnapshotId, MissionId, PlanOrigin, ProcessExecutionId, ProjectId, SequentialExecId,
    TaskId,
};
use gantry_ipc::{
    ConnectionTier, IpcActorContext, IpcClientError, IpcClientKind, IpcDispatchPhase,
    IpcDispatcher, IpcErrorCategory, IpcErrorCode, IpcLocalErrorCode, IpcOperation,
    IpcResponseEnvelope, IpcShutdownAckReceipt, IpcWireRequestEnvelope, ServerAdmissionController,
    ShutdownAckReceiptKind, CURRENT_PROTOCOL_VERSION, MAX_SHUTDOWN_ACK_RECEIPT_BYTES,
};

struct RecordingControl {
    api: Arc<dyn PlatformApi>,
    state: DaemonState,
    fatal_fencing_calls: Mutex<Vec<String>>,
    incomplete_calls: Mutex<Vec<(String, String)>>,
    fail_try_admit: bool,
}

impl RecordingControl {
    fn new(api: Arc<dyn PlatformApi>, state: DaemonState) -> Self {
        Self {
            api,
            state,
            fatal_fencing_calls: Mutex::new(Vec::new()),
            incomplete_calls: Mutex::new(Vec::new()),
            fail_try_admit: false,
        }
    }
}

impl DaemonControlHandle for RecordingControl {
    fn state(&self) -> DaemonState {
        self.state
    }
    fn shutdown_phase(&self) -> ShutdownPhase {
        ShutdownPhase::Active
    }
    fn instance_id(&self) -> &str {
        "ins_test"
    }
    fn profile_hash(&self) -> &str {
        "0123456789abcdef"
    }
    fn singleton_fencing_token(&self) -> i64 {
        77
    }
    fn platform_api(&self) -> Arc<dyn PlatformApi> {
        Arc::clone(&self.api)
    }
    fn latest_event_seq(&self) -> AppResult<i64> {
        Ok(42)
    }
    fn record_client_connected(&self) -> usize {
        1
    }
    fn record_client_disconnected(&self) -> usize {
        0
    }
    fn record_engine_activity(&self) {}
    fn try_admit_work(&self) -> AppResult<gantry_app::daemon::WorkAdmissionGuard> {
        if self.fail_try_admit {
            Err(AppError::Conflict {
                kind: "ENGINE_DRAINING".into(),
                message: "draining".into(),
            })
        } else {
            // Tests requiring real WorkAdmissionGuard run through OwnedDaemonSession;
            // here force fail_try_admit when testing PlatformApi error without session,
            // or use a real SqliteStorage + OwnedDaemonSession for end-to-end admission.
            Err(AppError::Conflict {
                kind: "ENGINE_DRAINING".into(),
                message: "mock control".into(),
            })
        }
    }
    fn request_shutdown(&self, _mode: ShutdownMode) -> AppResult<ShutdownOutcome> {
        Ok(ShutdownOutcome::RequestAccepted)
    }
    fn status_snapshot(&self) -> DaemonStatusSnapshot {
        DaemonStatusSnapshot {
            mode: DaemonMode::Explicit,
            state: self.state,
            shutdown_phase: ShutdownPhase::Active,
            instance_id: "ins_test".into(),
            profile_hash: "0123456789abcdef".into(),
            pid: 999,
            connected_clients: 1,
            in_flight_work: 0,
            active_workers: 0,
            runtime_diagnostic_count: 0,
        }
    }
    fn notify_if_fatal_fencing(&self, err: &AppError) {
        if let AppError::Conflict { kind, .. } = err {
            if kind == "STALE_SINGLETON_FENCING" || kind == "LOCK_OWNERSHIP_UNCERTAIN" {
                self.fatal_fencing_calls.lock().unwrap().push(kind.clone());
            }
        }
    }
    fn signal_transport_teardown_incomplete(&self, error_code: &str, summary: &str) {
        self.incomplete_calls
            .lock()
            .unwrap()
            .push((error_code.to_string(), summary.to_string()));
    }
}

struct StubRecordingApi {
    recorded: Mutex<Vec<(&'static str, ActorRef, Option<String>)>>,
    return_err: Mutex<Option<AppError>>,
}

impl StubRecordingApi {
    fn new() -> Self {
        Self {
            recorded: Mutex::new(Vec::new()),
            return_err: Mutex::new(None),
        }
    }

    fn record<T>(&self, name: &'static str, ctx: &RequestContext) -> AppResult<T> {
        assert_ne!(ctx.actor, ActorRef::SystemRecovery);
        self.recorded
            .lock()
            .unwrap()
            .push((name, ctx.actor.clone(), ctx.idempotency_key.clone()));
        if let Some(err) = self.return_err.lock().unwrap().clone() {
            return Err(err);
        }
        Err(AppError::Domain {
            message: format!("recorded:{name}"),
        })
    }
}

impl PlatformApi for StubRecordingApi {
    fn get_platform_info(&self, ctx: &RequestContext) -> AppResult<PlatformInfo> {
        self.record("get_platform_info", ctx)
    }
    fn get_storage_status(&self, ctx: &RequestContext) -> AppResult<StorageStatus> {
        self.record("get_storage_status", ctx)
    }
    fn register_project(
        &self,
        ctx: &RequestContext,
        _: RegisterProjectRequest,
    ) -> AppResult<ProjectRecord> {
        self.record("register_project", ctx)
    }
    fn list_projects(&self, ctx: &RequestContext) -> AppResult<Vec<ProjectRecord>> {
        self.record("list_projects", ctx)
    }
    fn get_project(&self, ctx: &RequestContext, _: &ProjectId) -> AppResult<ProjectRecord> {
        self.record("get_project", ctx)
    }
    fn update_project_metadata(
        &self,
        ctx: &RequestContext,
        _: UpdateProjectMetadataRequest,
    ) -> AppResult<ProjectRecord> {
        self.record("update_project_metadata", ctx)
    }
    fn archive_project(&self, ctx: &RequestContext, _: &ProjectId) -> AppResult<ProjectRecord> {
        self.record("archive_project", ctx)
    }
    fn reactivate_project(&self, ctx: &RequestContext, _: &ProjectId) -> AppResult<ProjectRecord> {
        self.record("reactivate_project", ctx)
    }
    fn scan_project_harness(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<HarnessScanResult> {
        self.record("scan_project_harness", ctx)
    }
    fn get_harness_overview(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<HarnessOverview> {
        self.record("get_harness_overview", ctx)
    }
    fn list_harness_artifacts(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<Vec<HarnessArtifactSummary>> {
        self.record("list_harness_artifacts", ctx)
    }
    fn get_harness_artifact(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
        _: &str,
    ) -> AppResult<HarnessArtifactDetail> {
        self.record("get_harness_artifact", ctx)
    }
    fn validate_harness(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<HarnessValidationResult> {
        self.record("validate_harness", ctx)
    }
    fn get_harness_snapshot(
        &self,
        ctx: &RequestContext,
        _: &HarnessSnapshotId,
    ) -> AppResult<HarnessSnapshotSummary> {
        self.record("get_harness_snapshot", ctx)
    }
    fn create_harness_change_request(
        &self,
        ctx: &RequestContext,
        _: CreateChangeRequestInput,
    ) -> AppResult<ChangeRequestSummary> {
        self.record("create_harness_change_request", ctx)
    }
    fn get_harness_change_request(
        &self,
        ctx: &RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<ChangeRequestDetail> {
        self.record("get_harness_change_request", ctx)
    }
    fn list_harness_change_requests(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>> {
        self.record("list_harness_change_requests", ctx)
    }
    fn set_change_plan(
        &self,
        ctx: &RequestContext,
        _: SetChangePlanInput,
    ) -> AppResult<ChangeRequestDetail> {
        self.record("set_change_plan", ctx)
    }
    fn get_change_plan_diff(
        &self,
        ctx: &RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<ChangePlanDiff> {
        self.record("get_change_plan_diff", ctx)
    }
    fn validate_harness_change_request(
        &self,
        ctx: &RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<HarnessValidationResult> {
        self.record("validate_harness_change_request", ctx)
    }
    fn grant_approval(
        &self,
        ctx: &RequestContext,
        _: GrantApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord> {
        self.record("grant_approval", ctx)
    }
    fn deny_approval(
        &self,
        ctx: &RequestContext,
        _: DenyApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord> {
        self.record("deny_approval", ctx)
    }
    fn apply_approved_harness_change(
        &self,
        ctx: &RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.record("apply_approved_harness_change", ctx)
    }
    fn create_rollback_change_request(
        &self,
        ctx: &RequestContext,
        _: CreateRollbackRequestInput,
    ) -> AppResult<ChangeRequestDetail> {
        self.record("create_rollback_change_request", ctx)
    }
    fn get_change_apply_status(
        &self,
        ctx: &RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.record("get_change_apply_status", ctx)
    }
    fn inspect_harness_recovery(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<RecoveryInspection> {
        self.record("inspect_harness_recovery", ctx)
    }
    fn recover_harness_change(
        &self,
        ctx: &RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.record("recover_harness_change", ctx)
    }
    fn list_audit_events(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
        _: usize,
    ) -> AppResult<Vec<AuditEventRecord>> {
        self.record("list_audit_events", ctx)
    }
    fn list_graph_definitions(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<Vec<GraphDefinitionSummary>> {
        self.record("list_graph_definitions", ctx)
    }
    fn get_graph_definition(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
        _: &str,
    ) -> AppResult<GraphDefinitionDetail> {
        self.record("get_graph_definition", ctx)
    }
    fn validate_graph_definition(
        &self,
        ctx: &RequestContext,
        _: ValidateGraphInput,
    ) -> AppResult<GraphValidationResult> {
        self.record("validate_graph_definition", ctx)
    }
    fn start_graph_run(
        &self,
        ctx: &RequestContext,
        _: StartGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        self.record("start_graph_run", ctx)
    }
    fn get_graph_run(&self, ctx: &RequestContext, _: &GraphRunId) -> AppResult<GraphRunDetail> {
        self.record("get_graph_run", ctx)
    }
    fn list_graph_runs(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>> {
        self.record("list_graph_runs", ctx)
    }
    fn cancel_graph_run(&self, ctx: &RequestContext, _: &GraphRunId) -> AppResult<GraphRunDetail> {
        self.record("cancel_graph_run", ctx)
    }
    fn resume_graph_run(
        &self,
        ctx: &RequestContext,
        _: ResumeGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        self.record("resume_graph_run", ctx)
    }
    fn inspect_graph_recovery(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<GraphRecoveryInspection> {
        self.record("inspect_graph_recovery", ctx)
    }
    fn recover_graph_run(
        &self,
        ctx: &RequestContext,
        _: &GraphRunId,
        _: Vec<String>,
    ) -> AppResult<GraphRunDetail> {
        self.record("recover_graph_run", ctx)
    }
    fn register_tool(&self, ctx: &RequestContext, _: RegisterToolInput) -> AppResult<ToolRecord> {
        self.record("register_tool", ctx)
    }
    fn list_tools(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<ToolRecord>> {
        self.record("list_tools", ctx)
    }
    fn get_tool(
        &self,
        ctx: &RequestContext,
        _: &str,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<ToolRecord> {
        self.record("get_tool", ctx)
    }
    fn validate_tool_definition(
        &self,
        ctx: &RequestContext,
        _: RegisterToolInput,
    ) -> AppResult<ToolValidationResult> {
        self.record("validate_tool_definition", ctx)
    }
    fn set_tool_availability(
        &self,
        ctx: &RequestContext,
        _: SetToolAvailabilityInput,
    ) -> AppResult<ToolRecord> {
        self.record("set_tool_availability", ctx)
    }
    fn register_provider_profile(
        &self,
        ctx: &RequestContext,
        _: RegisterProviderProfileInput,
    ) -> AppResult<ProviderProfileRecord> {
        self.record("register_provider_profile", ctx)
    }
    fn list_provider_profiles(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<ProviderProfileRecord>> {
        self.record("list_provider_profiles", ctx)
    }
    fn get_provider_profile(
        &self,
        ctx: &RequestContext,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<ProviderProfileRecord> {
        self.record("get_provider_profile", ctx)
    }
    fn validate_provider_profile(
        &self,
        ctx: &RequestContext,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<ProviderValidationResult> {
        self.record("validate_provider_profile", ctx)
    }
    fn poll_events(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
        _: i64,
        _: usize,
    ) -> AppResult<EventPollResult> {
        self.record("poll_events", ctx)
    }
    fn create_mission(
        &self,
        ctx: &RequestContext,
        _: CreateMissionInput,
    ) -> AppResult<MissionSummary> {
        self.record("create_mission", ctx)
    }
    fn list_missions(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<MissionSummary>> {
        self.record("list_missions", ctx)
    }
    fn get_mission(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<MissionDetail> {
        self.record("get_mission", ctx)
    }
    fn update_mission(
        &self,
        ctx: &RequestContext,
        _: UpdateMissionInput,
    ) -> AppResult<MissionSummary> {
        self.record("update_mission", ctx)
    }
    fn validate_mission_plan(
        &self,
        ctx: &RequestContext,
        _: &MissionId,
    ) -> AppResult<MissionPlanValidationResult> {
        self.record("validate_mission_plan", ctx)
    }
    fn start_mission(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<MissionDetail> {
        self.record("start_mission", ctx)
    }
    fn advance_mission(
        &self,
        ctx: &RequestContext,
        _: gantry_app::AdvanceMissionInput,
    ) -> AppResult<MissionDetail> {
        self.record("advance_mission", ctx)
    }
    fn pause_mission(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<MissionSummary> {
        self.record("pause_mission", ctx)
    }
    fn resume_mission(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<MissionDetail> {
        self.record("resume_mission", ctx)
    }
    fn cancel_mission(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<MissionDetail> {
        self.record("cancel_mission", ctx)
    }
    fn inspect_mission_recovery(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<MissionRecoveryInspection> {
        self.record("inspect_mission_recovery", ctx)
    }
    fn recover_mission(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<MissionDetail> {
        self.record("recover_mission", ctx)
    }
    fn create_task(&self, ctx: &RequestContext, _: CreateTaskInput) -> AppResult<TaskRecord> {
        self.record("create_task", ctx)
    }
    fn list_tasks(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<Vec<TaskRecord>> {
        self.record("list_tasks", ctx)
    }
    fn get_task(&self, ctx: &RequestContext, _: &TaskId) -> AppResult<TaskRecord> {
        self.record("get_task", ctx)
    }
    fn update_task(&self, ctx: &RequestContext, _: UpdateTaskInput) -> AppResult<TaskRecord> {
        self.record("update_task", ctx)
    }
    fn reorder_tasks(
        &self,
        ctx: &RequestContext,
        _: ReorderTasksInput,
    ) -> AppResult<Vec<TaskRecord>> {
        self.record("reorder_tasks", ctx)
    }
    fn bind_task_graph(
        &self,
        ctx: &RequestContext,
        _: BindTaskGraphInput,
    ) -> AppResult<TaskRecord> {
        self.record("bind_task_graph", ctx)
    }
    fn list_task_attempts(
        &self,
        ctx: &RequestContext,
        _: &TaskId,
    ) -> AppResult<Vec<TaskAttemptRecord>> {
        self.record("list_task_attempts", ctx)
    }
    fn request_task_retry(
        &self,
        ctx: &RequestContext,
        _: RequestTaskRetryInput,
    ) -> AppResult<MissionDetail> {
        self.record("request_task_retry", ctx)
    }
    fn get_loop_status(&self, ctx: &RequestContext, _: &MissionId) -> AppResult<LoopStatusSummary> {
        self.record("get_loop_status", ctx)
    }
    fn list_loop_evaluations(
        &self,
        ctx: &RequestContext,
        _: &MissionId,
    ) -> AppResult<Vec<LoopEvaluationRecord>> {
        self.record("list_loop_evaluations", ctx)
    }
    fn inspect_retry_safety(
        &self,
        ctx: &RequestContext,
        _: &TaskId,
    ) -> AppResult<RetrySafetyInspection> {
        self.record("inspect_retry_safety", ctx)
    }
    fn onboard_project_harness(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<HarnessOnboardingReport> {
        self.record("onboard_project_harness", ctx)
    }
    fn select_active_project(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        self.record("select_active_project", ctx)
    }
    fn get_active_project(&self, ctx: &RequestContext) -> AppResult<Option<ProjectRecord>> {
        self.record("get_active_project", ctx)
    }
    fn get_project_execution_config(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        self.record("get_project_execution_config", ctx)
    }
    fn update_project_execution_config(
        &self,
        ctx: &RequestContext,
        _: UpdateProjectExecutionConfigInput,
    ) -> AppResult<ProjectExecutionConfig> {
        self.record("update_project_execution_config", ctx)
    }
    fn list_source_approvals(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
        _: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        self.record("list_source_approvals", ctx)
    }
    fn get_source_approval(
        &self,
        ctx: &RequestContext,
        _: &str,
    ) -> AppResult<SourceApprovalRecord> {
        self.record("get_source_approval", ctx)
    }
    fn approve_source_operation(
        &self,
        ctx: &RequestContext,
        _: ApproveSourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.record("approve_source_operation", ctx)
    }
    fn deny_source_operation(
        &self,
        ctx: &RequestContext,
        _: DenySourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.record("deny_source_operation", ctx)
    }
    fn list_sequential_task_runs(
        &self,
        ctx: &RequestContext,
        _: Option<&MissionId>,
        _: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        self.record("list_sequential_task_runs", ctx)
    }
    fn get_sequential_task_run(
        &self,
        ctx: &RequestContext,
        _: &SequentialExecId,
    ) -> AppResult<SequentialTaskRunRecord> {
        self.record("get_sequential_task_run", ctx)
    }
    fn list_process_executions(
        &self,
        ctx: &RequestContext,
        _: Option<&ProjectId>,
        _: Option<&MissionId>,
        _: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        self.record("list_process_executions", ctx)
    }
    fn get_process_execution(
        &self,
        ctx: &RequestContext,
        _: &ProcessExecutionId,
    ) -> AppResult<ProcessExecutionRecord> {
        self.record("get_process_execution", ctx)
    }
    fn git_inspect_repo(&self, ctx: &RequestContext, _: &ProjectId) -> AppResult<GitRepoInfo> {
        self.record("git_inspect_repo", ctx)
    }
    fn git_status(&self, ctx: &RequestContext, _: &ProjectId) -> AppResult<GitStatusReport> {
        self.record("git_status", ctx)
    }
    fn git_diff(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
        _: bool,
        _: Vec<String>,
    ) -> AppResult<GitDiffReport> {
        self.record("git_diff", ctx)
    }
    fn git_stage_files(
        &self,
        ctx: &RequestContext,
        _: GitStageFilesInput,
    ) -> AppResult<(GitStatusReport, GitDiffReport)> {
        self.record("git_stage_files", ctx)
    }
    fn request_git_commit_approval(
        &self,
        ctx: &RequestContext,
        _: RequestGitCommitApprovalInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.record("request_git_commit_approval", ctx)
    }
    fn execute_approved_git_commit(
        &self,
        ctx: &RequestContext,
        _: ExecuteApprovedGitCommitInput,
    ) -> AppResult<GitCommitRecord> {
        self.record("execute_approved_git_commit", ctx)
    }
    fn list_git_commits(
        &self,
        ctx: &RequestContext,
        _: &ProjectId,
    ) -> AppResult<Vec<GitCommitRecord>> {
        self.record("list_git_commits", ctx)
    }
    fn start_async_job(
        &self,
        ctx: &RequestContext,
        _: StartAsyncJobInput,
    ) -> AppResult<AsyncJobRecord> {
        self.record("start_async_job", ctx)
    }
    fn get_async_job(&self, ctx: &RequestContext, _: &AsyncJobId) -> AppResult<AsyncJobRecord> {
        self.record("get_async_job", ctx)
    }
    fn list_async_jobs(
        &self,
        ctx: &RequestContext,
        _: Option<&MissionId>,
    ) -> AppResult<Vec<AsyncJobRecord>> {
        self.record("list_async_jobs", ctx)
    }
    fn read_async_job_output(
        &self,
        ctx: &RequestContext,
        _: &AsyncJobId,
    ) -> AppResult<AsyncJobOutputView> {
        self.record("read_async_job_output", ctx)
    }
    fn cancel_async_job(&self, ctx: &RequestContext, _: &AsyncJobId) -> AppResult<AsyncJobRecord> {
        self.record("cancel_async_job", ctx)
    }
}

fn sample_payload_for_unary(op: IpcOperation) -> serde_json::Value {
    let pid = ProjectId::new();
    let hsn = HarnessSnapshotId::new();
    let chg = ChangeRequestId::new();
    let run = GraphRunId::new();
    let msn = MissionId::new();
    let tsk = TaskId::new();
    let apr = gantry_domain::ApprovalRequestId::new();
    match op {
        IpcOperation::GetPlatformInfo
        | IpcOperation::GetStorageStatus
        | IpcOperation::ListProjects
        | IpcOperation::EnginePing
        | IpcOperation::EngineStatus => serde_json::json!({}),
        IpcOperation::RegisterProject => serde_json::json!({
            "name": "p1",
            "root_path": "C:\\tmp\\p1",
        }),
        IpcOperation::GetProject
        | IpcOperation::ArchiveProject
        | IpcOperation::ReactivateProject
        | IpcOperation::ScanProjectHarness
        | IpcOperation::GetHarnessOverview
        | IpcOperation::ListHarnessArtifacts
        | IpcOperation::ValidateHarness
        | IpcOperation::ListGraphDefinitions => serde_json::json!({ "project_id": pid }),
        IpcOperation::UpdateProjectMetadata => serde_json::json!({
            "project_id": pid,
            "name": "p2",
            "adapter_profile": null,
            "description": null
        }),
        IpcOperation::GetHarnessArtifact | IpcOperation::GetGraphDefinition => {
            serde_json::json!({ "project_id": pid, "relative_path": ".gantry/harness.toml" })
        }
        IpcOperation::GetHarnessSnapshot => serde_json::json!({ "snapshot_id": hsn }),
        IpcOperation::CreateHarnessChangeRequest => {
            serde_json::to_value(CreateChangeRequestInput {
                project_id: pid,
                prompt_or_summary: "sum".into(),
                origin: ChangeOrigin::DirectEdit,
                requested_approval_mode: None,
            })
            .unwrap()
        }
        IpcOperation::GetHarnessChangeRequest
        | IpcOperation::GetChangePlanDiff
        | IpcOperation::ValidateHarnessChangeRequest
        | IpcOperation::ApplyApprovedHarnessChange
        | IpcOperation::GetChangeApplyStatus
        | IpcOperation::RecoverHarnessChange => serde_json::json!({ "change_id": chg }),
        IpcOperation::ListHarnessChangeRequests
        | IpcOperation::InspectHarnessRecovery
        | IpcOperation::InspectGraphRecovery
        | IpcOperation::ListGraphRuns
        | IpcOperation::ListTools
        | IpcOperation::ListProviderProfiles
        | IpcOperation::ListMissions
        | IpcOperation::InspectMissionRecovery => serde_json::json!({}),
        IpcOperation::SetChangePlan => serde_json::to_value(SetChangePlanInput {
            change_id: chg,
            plan_origin: PlanOrigin::Manual,
            operations: Vec::new(),
        })
        .unwrap(),
        IpcOperation::GrantApproval => serde_json::to_value(GrantApprovalCommand {
            approval_id: apr,
            expected_bound_hash: "sha256:0".into(),
            approval_mode: ApprovalMode::ExplicitGate,
            rationale: "ok".into(),
        })
        .unwrap(),
        IpcOperation::DenyApproval => serde_json::to_value(DenyApprovalCommand {
            approval_id: apr,
            expected_bound_hash: "sha256:0".into(),
            rationale: "no".into(),
        })
        .unwrap(),
        IpcOperation::CreateRollbackChangeRequest => {
            serde_json::to_value(CreateRollbackRequestInput {
                source_change_id: chg,
                rationale: "rb".into(),
            })
            .unwrap()
        }
        IpcOperation::ListAuditEvents => serde_json::json!({ "limit": 10 }),
        IpcOperation::ValidateGraphDefinition => serde_json::to_value(ValidateGraphInput {
            project_id: pid,
            relative_path: Some(".gantry/graphs/g.json".into()),
            raw_json: None,
            enforce_catalog: true,
        })
        .unwrap(),
        IpcOperation::GetGraphRun | IpcOperation::CancelGraphRun => {
            serde_json::json!({ "run_id": run })
        }
        IpcOperation::RegisterTool | IpcOperation::ValidateToolDefinition => {
            serde_json::to_value(RegisterToolInput {
                project_id: None,
                tool_id: "t1".into(),
                version: "1.0.0".into(),
                display_name: "Tool".into(),
                description: "d".into(),
                input_schema: SimpleSchema::default(),
                output_schema: SimpleSchema::default(),
                capabilities: Vec::new(),
                side_effect_class: gantry_domain::SideEffectClass::ReadOnly,
                required_permissions: Vec::new(),
                is_idempotent: true,
                timeout_ms: 5_000,
                max_output_bytes: 65_536,
            })
            .unwrap()
        }
        IpcOperation::GetTool => serde_json::json!({ "tool_id": "t1", "version": "1.0.0" }),
        IpcOperation::SetToolAvailability => serde_json::to_value(SetToolAvailabilityInput {
            project_id: None,
            tool_id: "t1".into(),
            version: "1.0.0".into(),
            availability: ToolAvailability::Disabled,
            rationale: "test".into(),
        })
        .unwrap(),
        IpcOperation::RegisterProviderProfile => {
            serde_json::to_value(RegisterProviderProfileInput {
                profile_id: "prof1".into(),
                project_id: None,
                provider_id: "mock".into(),
                provider_kind: ProviderKind::Mock,
                provider_version: "1.0".into(),
                model_id: "mock".into(),
                display_name: "Mock".into(),
                secret_ref: None,
                capabilities: ProviderCapabilities::default(),
            })
            .unwrap()
        }
        IpcOperation::GetProviderProfile | IpcOperation::ValidateProviderProfile => {
            serde_json::json!({ "profile_id": "prof1" })
        }
        IpcOperation::PollEvents => serde_json::json!({ "after_seq": 0, "limit": 20 }),
        IpcOperation::CreateMission => serde_json::to_value(CreateMissionInput {
            project_id: pid,
            snapshot_id: None,
            title: "m1".into(),
            goal: "g1".into(),
            retry_budget: 0,
            default_validator_id: "harness_bundle".into(),
            plan_origin: PlanOrigin::Manual,
            execution_policy: Default::default(),
        })
        .unwrap(),
        IpcOperation::GetMission
        | IpcOperation::ValidateMissionPlan
        | IpcOperation::PauseMission
        | IpcOperation::CancelMission
        | IpcOperation::ListTasks
        | IpcOperation::GetLoopStatus
        | IpcOperation::ListLoopEvaluations => serde_json::json!({ "mission_id": msn }),
        IpcOperation::UpdateMission => serde_json::to_value(UpdateMissionInput {
            mission_id: msn,
            expected_version: 1,
            title: Some("m2".into()),
            goal: None,
            retry_budget: None,
            default_validator_id: None,
            execution_policy: None,
        })
        .unwrap(),
        IpcOperation::CreateTask => serde_json::to_value(CreateTaskInput {
            mission_id: msn,
            seq_no: None,
            title: "t1".into(),
            acceptance_criteria: "ac".into(),
            max_attempts: 1,
            validator_id: None,
            validation_payload: serde_json::json!({}),
            graph_relative_path: None,
            graph_inputs: serde_json::json!({}),
            granted_permissions: Vec::new(),
        })
        .unwrap(),
        IpcOperation::GetTask
        | IpcOperation::ListTaskAttempts
        | IpcOperation::InspectRetrySafety => {
            serde_json::json!({ "task_id": tsk })
        }
        IpcOperation::UpdateTask => serde_json::to_value(UpdateTaskInput {
            task_id: tsk,
            expected_version: 1,
            title: Some("t2".into()),
            acceptance_criteria: None,
            max_attempts: None,
            validator_id: None,
            validation_payload: None,
        })
        .unwrap(),
        IpcOperation::ReorderTasks => serde_json::to_value(ReorderTasksInput {
            mission_id: msn,
            expected_mission_version: 1,
            ordered_task_ids: vec![tsk],
        })
        .unwrap(),
        IpcOperation::BindTaskGraph => serde_json::to_value(BindTaskGraphInput {
            task_id: tsk,
            expected_version: 1,
            relative_path: Some(".gantry/graphs/g.json".into()),
            raw_json: None,
            inputs: serde_json::json!({}),
            granted_permissions: Vec::new(),
            validator_id: None,
            validation_payload: None,
        })
        .unwrap(),
        IpcOperation::EngineShutdown => serde_json::json!({ "mode": "refuse_if_busy" }),
        IpcOperation::GetActiveProject => serde_json::json!({}),
        IpcOperation::OnboardProjectHarness
        | IpcOperation::SelectActiveProject
        | IpcOperation::GetProjectExecutionConfig
        | IpcOperation::GitInspectRepo
        | IpcOperation::GitStatus
        | IpcOperation::ListGitCommits => serde_json::json!({ "project_id": pid }),
        IpcOperation::UpdateProjectExecutionConfig => {
            serde_json::to_value(UpdateProjectExecutionConfigInput {
                project_id: pid,
                agent_executable: Some("agy".into()),
                agent_args: None,
                agent_timeout_secs: None,
                test_executable: None,
                test_args: None,
                test_timeout_secs: None,
                allow_self_approval: None,
            })
            .unwrap()
        }
        IpcOperation::ListSourceApprovals => serde_json::json!({ "project_id": pid }),
        IpcOperation::GetSourceApproval => serde_json::json!({ "approval_id": "sap_1" }),
        IpcOperation::ApproveSourceOperation => serde_json::to_value(ApproveSourceOperationInput {
            approval_id: "sap_1".into(),
            expected_digest: "sha256:x".into(),
            rationale: "ok".into(),
        })
        .unwrap(),
        IpcOperation::DenySourceOperation => serde_json::to_value(DenySourceOperationInput {
            approval_id: "sap_1".into(),
            rationale: "no".into(),
        })
        .unwrap(),
        IpcOperation::ListSequentialTaskRuns => serde_json::json!({ "mission_id": msn }),
        IpcOperation::GetSequentialTaskRun => {
            serde_json::json!({ "exec_id": SequentialExecId::new() })
        }
        IpcOperation::ListProcessExecutions => serde_json::json!({ "project_id": pid }),
        IpcOperation::GetProcessExecution => {
            serde_json::json!({ "proc_id": ProcessExecutionId::new() })
        }
        IpcOperation::GitDiff => {
            serde_json::json!({ "project_id": pid, "staged": false, "files": [] })
        }
        IpcOperation::GitStageFiles => serde_json::to_value(GitStageFilesInput {
            project_id: pid,
            files: vec!["src/lib.rs".into()],
        })
        .unwrap(),
        IpcOperation::RequestGitCommitApproval => {
            serde_json::to_value(RequestGitCommitApprovalInput {
                project_id: pid,
                mission_id: Some(msn),
                task_id: Some(tsk),
                exec_id: None,
                selected_files: vec!["src/lib.rs".into()],
                commit_message: "feat: demo".into(),
            })
            .unwrap()
        }
        IpcOperation::ExecuteApprovedGitCommit => {
            serde_json::to_value(ExecuteApprovedGitCommitInput {
                project_id: pid,
                approval_id: "sap_1".into(),
                commit_message: "feat: demo".into(),
            })
            .unwrap()
        }
        IpcOperation::StartAsyncJob => serde_json::to_value(StartAsyncJobInput {
            project_id: Some(pid),
            mission_id: Some(msn.clone()),
            task_id: Some(tsk),
            operation: "start_mission".into(),
            params_json: serde_json::json!({ "mission_id": msn }),
        })
        .unwrap(),
        IpcOperation::ListAsyncJobs => serde_json::json!({ "mission_id": msn }),
        IpcOperation::GetAsyncJob
        | IpcOperation::ReadAsyncJobOutput
        | IpcOperation::CancelAsyncJob => serde_json::json!({ "job_id": AsyncJobId::new() }),
    }
}

#[test]
fn aud_s1b_03_all_6_contradictory_shapes_and_id_mismatches_fail_closed() {
    let err_env = gantry_ipc::IpcSafeErrorEnvelope::from_fixed(
        IpcErrorCategory::Domain,
        IpcErrorCode::DomainError,
        false,
        false,
        None,
    );
    let cases = [
        IpcResponseEnvelope {
            request_id: "r1".into(),
            correlation_id: "c1".into(),
            ok: true,
            payload: None,
            error: None,
        },
        IpcResponseEnvelope {
            request_id: "r1".into(),
            correlation_id: "c1".into(),
            ok: true,
            payload: None,
            error: Some(err_env.clone()),
        },
        IpcResponseEnvelope {
            request_id: "r1".into(),
            correlation_id: "c1".into(),
            ok: true,
            payload: Some(serde_json::json!({})),
            error: Some(err_env.clone()),
        },
        IpcResponseEnvelope {
            request_id: "r1".into(),
            correlation_id: "c1".into(),
            ok: false,
            payload: Some(serde_json::json!({})),
            error: None,
        },
        IpcResponseEnvelope {
            request_id: "r1".into(),
            correlation_id: "c1".into(),
            ok: false,
            payload: Some(serde_json::json!({})),
            error: Some(err_env.clone()),
        },
        IpcResponseEnvelope {
            request_id: "r1".into(),
            correlation_id: "c1".into(),
            ok: false,
            payload: None,
            error: None,
        },
        IpcResponseEnvelope::ok("wrong-r", "c1", serde_json::json!({})),
        IpcResponseEnvelope::err("r1", "wrong-c", err_env),
    ];

    for bad in cases {
        let err = bad
            .validate_and_into_result("r1", "c1")
            .expect_err("must reject invalid shape or mismatched ID");
        assert_eq!(err.phase(), IpcDispatchPhase::DispatchedOutcomeUnknown);
        assert!(!err.retryable());
        assert!(err.outcome_unknown());
        assert!(matches!(
            err,
            IpcClientError::ProtocolViolation {
                code: IpcLocalErrorCode::FrameDecodingInvalid,
                after_dispatch: true
            }
        ));
    }
}

#[test]
fn dispatcher_covers_all_63_unary_plus_8_excluded_plus_2_deferred_and_anti_spoofing() {
    let api = Arc::new(StubRecordingApi::new());
    let mut ctrl_inner =
        RecordingControl::new(Arc::clone(&api) as Arc<dyn PlatformApi>, DaemonState::Ready);
    ctrl_inner.fail_try_admit = false;
    let ctrl: Arc<dyn DaemonControlHandle> = Arc::new(ctrl_inner);
    let _ = ctrl;

    // Directly test `dispatch_platform_api_63` across ALL 63 Unary PlatformApi ops (1:1 exact check)
    let ctx = RequestContext::for_cli("cli-1");
    let mut seen = HashSet::new();
    for op in IpcOperation::ALL {
        if op.is_control_plane() {
            continue;
        }
        let payload = sample_payload_for_unary(op);
        let err = IpcDispatcher::dispatch_platform_api_63(op, &ctx, payload, &*api)
            .expect_err("StubRecordingApi returns recorded:<name>");
        match err {
            AppError::Domain { message } => {
                assert_eq!(message, format!("recorded:{}", op.as_str()));
                assert!(seen.insert(op.as_str()));
            }
            other => panic!("unexpected error for {}: {other:?}", op.as_str()),
        }
    }
    assert_eq!(seen.len(), 88);

    // Control ops + Excluded + Deferred + Unknown + Anti-Spoofing + ControlPlaneOnly gate
    let adm = ServerAdmissionController::new();
    let ctrl_arc: Arc<dyn DaemonControlHandle> = Arc::new(RecordingControl::new(
        Arc::clone(&api) as Arc<dyn PlatformApi>,
        DaemonState::Ready,
    ));

    for excl in gantry_ipc::ExcludedAsyncJobOperation::ALL {
        let wire = IpcWireRequestEnvelope {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            request_id: "r1".into(),
            correlation_id: CorrelationId::new().to_string(),
            idempotency_key: None,
            actor: IpcActorContext::CliUser,
            operation: excl.as_str().into(),
            payload: serde_json::json!({}),
        };
        let res = IpcDispatcher::dispatch_authenticated_non_shutdown(
            wire,
            ConnectionTier::Standard,
            IpcClientKind::Cli,
            "c1",
            10,
            &ctrl_arc,
            &adm,
        );
        assert!(!res.should_close);
        assert_eq!(
            res.response.error.unwrap().code,
            IpcErrorCode::IpcAsyncJobApiRequired
        );
    }

    for def in gantry_ipc::DeferredEventPushOperation::ALL {
        let wire = IpcWireRequestEnvelope {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            request_id: "r1".into(),
            correlation_id: CorrelationId::new().to_string(),
            idempotency_key: None,
            actor: IpcActorContext::GuiUser,
            operation: def.as_str().into(),
            payload: serde_json::json!({}),
        };
        let res = IpcDispatcher::dispatch_authenticated_non_shutdown(
            wire,
            ConnectionTier::Standard,
            IpcClientKind::Desktop,
            "gui1",
            10,
            &ctrl_arc,
            &adm,
        );
        assert_eq!(
            res.response.error.unwrap().code,
            IpcErrorCode::IpcUnsupportedCapability
        );
    }

    // Actor <-> Handshake ClientKind mismatch rejected fail-closed with Security error + close
    let spoof = IpcWireRequestEnvelope {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        request_id: "r1".into(),
        correlation_id: CorrelationId::new().to_string(),
        idempotency_key: None,
        actor: IpcActorContext::GuiUser,
        operation: "engine_ping".into(),
        payload: serde_json::json!({}),
    };
    let spoof_res = IpcDispatcher::dispatch_authenticated_non_shutdown(
        spoof,
        ConnectionTier::Standard,
        IpcClientKind::Cli,
        "cli1",
        10,
        &ctrl_arc,
        &adm,
    );
    assert!(spoof_res.should_close);
    assert_eq!(
        spoof_res.response.error.unwrap().code,
        IpcErrorCode::IpcAuthenticationFailed
    );

    // Unknown op -> IpcMalformedFrame + should_close
    let unknown = IpcWireRequestEnvelope {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        request_id: "r1".into(),
        correlation_id: CorrelationId::new().to_string(),
        idempotency_key: None,
        actor: IpcActorContext::CliUser,
        operation: "system_recovery_backdoor".into(),
        payload: serde_json::json!({}),
    };
    let unk_res = IpcDispatcher::dispatch_authenticated_non_shutdown(
        unknown,
        ConnectionTier::Standard,
        IpcClientKind::Cli,
        "cli1",
        10,
        &ctrl_arc,
        &adm,
    );
    assert!(unk_res.should_close);
    assert_eq!(
        unk_res.response.error.unwrap().code,
        IpcErrorCode::IpcMalformedFrame
    );

    // ControlPlaneOnly tier rejects PlatformApi ops with IpcServerBusy + should_close
    let ctl_only = IpcWireRequestEnvelope {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        request_id: "r1".into(),
        correlation_id: CorrelationId::new().to_string(),
        idempotency_key: None,
        actor: IpcActorContext::CliUser,
        operation: "list_projects".into(),
        payload: serde_json::json!({}),
    };
    let ctl_res = IpcDispatcher::dispatch_authenticated_non_shutdown(
        ctl_only,
        ConnectionTier::ControlPlaneOnly,
        IpcClientKind::Cli,
        "cli1",
        10,
        &ctrl_arc,
        &adm,
    );
    assert!(ctl_res.should_close);
    assert_eq!(
        ctl_res.response.error.unwrap().code,
        IpcErrorCode::IpcServerBusy
    );

    // EnginePing & EngineStatus on ControlPlaneOnly succeed!
    for op_name in ["engine_ping", "engine_status"] {
        let w = IpcWireRequestEnvelope {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            request_id: "r1".into(),
            correlation_id: CorrelationId::new().to_string(),
            idempotency_key: None,
            actor: IpcActorContext::CliUser,
            operation: op_name.into(),
            payload: serde_json::json!({}),
        };
        let r = IpcDispatcher::dispatch_authenticated_non_shutdown(
            w,
            ConnectionTier::ControlPlaneOnly,
            IpcClientKind::Cli,
            "cli1",
            100,
            &ctrl_arc,
            &adm,
        );
        assert!(!r.should_close);
        assert!(r.response.ok, "{op_name} must succeed on ControlPlaneOnly");
    }

    // IpcShutdownAckReceipt contract
    let receipt = IpcShutdownAckReceipt {
        control_kind: ShutdownAckReceiptKind::ShutdownAckReceipt,
        protocol_version: CURRENT_PROTOCOL_VERSION,
        request_id: "req-z".into(),
        correlation_id: "cor-z".into(),
    };
    let bytes = serde_json::to_vec(&receipt).unwrap();
    assert!(bytes.len() <= MAX_SHUTDOWN_ACK_RECEIPT_BYTES);
    assert!(receipt.validate_against(CURRENT_PROTOCOL_VERSION, "req-z", "cor-z"));
}
