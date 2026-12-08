use std::path::PathBuf;
use std::sync::Arc;

use gantry_app::{
    AdvanceMissionInput, AppError, AppResult, ApplyStatusSummary, ApprovalRequestRecord,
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
    AsyncJobId, ChangeRequestId, GraphRunId, HarnessSnapshotId, MissionId, ProcessExecutionId,
    ProjectId, SequentialExecId, TaskId,
};
use gantry_ipc::{
    DaemonPlatformClient, EngineShutdownAck, EngineStatusSnapshot, IpcClientKind, IpcShutdownMode,
};
use tauri::{AppHandle, Emitter, State};

/// Thin Desktop composition state communicating exclusively with `gantry-daemon` over IPC.
pub struct DesktopAppState {
    pub client: Arc<DaemonPlatformClient>,
    pub api: Arc<dyn PlatformApi>,
}

impl DesktopAppState {
    pub fn initialize(db_override: Option<PathBuf>) -> AppResult<Self> {
        let client = Arc::new(DaemonPlatformClient::new(
            db_override,
            None,
            IpcClientKind::Desktop,
            "gantry-desktop",
        )?);
        let api: Arc<dyn PlatformApi> = client.clone();
        Ok(Self { client, api })
    }

    fn gui_ctx() -> RequestContext {
        RequestContext::for_gui("gantry-desktop")
    }

    pub fn platform_info(&self) -> AppResult<PlatformInfo> {
        self.api.get_platform_info(&Self::gui_ctx())
    }

    pub fn storage_status(&self) -> AppResult<StorageStatus> {
        self.api.get_storage_status(&Self::gui_ctx())
    }
}

fn emit_ui_event(app: &AppHandle, event_type: &str, payload: serde_json::Value) {
    let _ = app.emit(
        "gantry://event",
        serde_json::json!({
            "event_type": event_type,
            "payload": payload,
        }),
    );
}

#[tauri::command]
fn get_platform_info(state: State<'_, DesktopAppState>) -> Result<PlatformInfo, AppError> {
    state.platform_info()
}

#[tauri::command]
fn get_storage_status(state: State<'_, DesktopAppState>) -> Result<StorageStatus, AppError> {
    state.storage_status()
}

// Project Registry Tauri commands
#[tauri::command]
fn register_project(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: RegisterProjectRequest,
) -> Result<ProjectRecord, AppError> {
    let rec = state
        .api
        .register_project(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "ProjectRegistered",
        serde_json::json!({ "project_id": rec.project_id }),
    );
    Ok(rec)
}

#[tauri::command]
fn list_projects(state: State<'_, DesktopAppState>) -> Result<Vec<ProjectRecord>, AppError> {
    state.api.list_projects(&DesktopAppState::gui_ctx())
}

#[tauri::command]
fn get_project(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<ProjectRecord, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state.api.get_project(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn update_project_metadata(
    state: State<'_, DesktopAppState>,
    request: UpdateProjectMetadataRequest,
) -> Result<ProjectRecord, AppError> {
    state
        .api
        .update_project_metadata(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn archive_project(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<ProjectRecord, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state.api.archive_project(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn reactivate_project(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<ProjectRecord, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .reactivate_project(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn scan_project_harness(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<HarnessScanResult, AppError> {
    let pid = ProjectId::parse(project_id)?;
    let res = state
        .api
        .scan_project_harness(&DesktopAppState::gui_ctx(), &pid)?;
    emit_ui_event(
        &app,
        "HarnessIndexUpdated",
        serde_json::json!({ "project_id": pid, "scan_id": res.scan_id, "status": res.status }),
    );
    Ok(res)
}

// Harness Core Tauri commands
#[tauri::command]
fn get_harness_overview(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<HarnessOverview, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .get_harness_overview(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn list_harness_artifacts(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<Vec<HarnessArtifactSummary>, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .list_harness_artifacts(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn get_harness_artifact(
    state: State<'_, DesktopAppState>,
    project_id: String,
    relative_path: String,
) -> Result<HarnessArtifactDetail, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .get_harness_artifact(&DesktopAppState::gui_ctx(), &pid, &relative_path)
}

#[tauri::command]
fn validate_harness(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<HarnessValidationResult, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .validate_harness(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn get_harness_snapshot(
    state: State<'_, DesktopAppState>,
    snapshot_id: String,
) -> Result<HarnessSnapshotSummary, AppError> {
    let sid = HarnessSnapshotId::parse(snapshot_id)?;
    state
        .api
        .get_harness_snapshot(&DesktopAppState::gui_ctx(), &sid)
}

// Change Governance Tauri commands
#[tauri::command]
fn create_harness_change_request(
    state: State<'_, DesktopAppState>,
    request: CreateChangeRequestInput,
) -> Result<ChangeRequestSummary, AppError> {
    state
        .api
        .create_harness_change_request(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn get_harness_change_request(
    state: State<'_, DesktopAppState>,
    change_id: String,
) -> Result<ChangeRequestDetail, AppError> {
    let cid = ChangeRequestId::parse(change_id)?;
    state
        .api
        .get_harness_change_request(&DesktopAppState::gui_ctx(), &cid)
}

#[tauri::command]
fn list_harness_change_requests(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<Vec<ChangeRequestSummary>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .list_harness_change_requests(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn set_change_plan(
    state: State<'_, DesktopAppState>,
    request: SetChangePlanInput,
) -> Result<ChangeRequestDetail, AppError> {
    state
        .api
        .set_change_plan(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn get_change_plan_diff(
    state: State<'_, DesktopAppState>,
    change_id: String,
) -> Result<ChangePlanDiff, AppError> {
    let cid = ChangeRequestId::parse(change_id)?;
    state
        .api
        .get_change_plan_diff(&DesktopAppState::gui_ctx(), &cid)
}

#[tauri::command]
fn validate_harness_change_request(
    state: State<'_, DesktopAppState>,
    change_id: String,
) -> Result<HarnessValidationResult, AppError> {
    let cid = ChangeRequestId::parse(change_id)?;
    state
        .api
        .validate_harness_change_request(&DesktopAppState::gui_ctx(), &cid)
}

#[tauri::command]
fn grant_approval(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    command: GrantApprovalCommand,
) -> Result<ApprovalRequestRecord, AppError> {
    let res = state
        .api
        .grant_approval(&DesktopAppState::gui_ctx(), command)?;
    emit_ui_event(
        &app,
        "ApprovalResolved",
        serde_json::json!({ "approval_id": res.approval_id, "status": res.status }),
    );
    Ok(res)
}

#[tauri::command]
fn deny_approval(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    command: DenyApprovalCommand,
) -> Result<ApprovalRequestRecord, AppError> {
    let res = state
        .api
        .deny_approval(&DesktopAppState::gui_ctx(), command)?;
    emit_ui_event(
        &app,
        "ApprovalResolved",
        serde_json::json!({ "approval_id": res.approval_id, "status": res.status }),
    );
    Ok(res)
}

#[tauri::command]
fn apply_approved_harness_change(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    change_id: String,
) -> Result<ApplyStatusSummary, AppError> {
    let cid = ChangeRequestId::parse(change_id)?;
    let res = state
        .api
        .apply_approved_harness_change(&DesktopAppState::gui_ctx(), &cid)?;
    emit_ui_event(
        &app,
        "ChangeRequestApplied",
        serde_json::json!({ "change_id": cid, "status": res.status }),
    );
    Ok(res)
}

#[tauri::command]
fn create_rollback_change_request(
    state: State<'_, DesktopAppState>,
    request: CreateRollbackRequestInput,
) -> Result<ChangeRequestDetail, AppError> {
    state
        .api
        .create_rollback_change_request(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn get_change_apply_status(
    state: State<'_, DesktopAppState>,
    change_id: String,
) -> Result<ApplyStatusSummary, AppError> {
    let cid = ChangeRequestId::parse(change_id)?;
    state
        .api
        .get_change_apply_status(&DesktopAppState::gui_ctx(), &cid)
}

#[tauri::command]
fn inspect_harness_recovery(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<RecoveryInspection, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .inspect_harness_recovery(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn recover_harness_change(
    state: State<'_, DesktopAppState>,
    change_id: String,
) -> Result<ApplyStatusSummary, AppError> {
    let cid = ChangeRequestId::parse(change_id)?;
    state
        .api
        .recover_harness_change(&DesktopAppState::gui_ctx(), &cid)
}

#[tauri::command]
fn list_audit_events(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<AuditEventRecord>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state.api.list_audit_events(
        &DesktopAppState::gui_ctx(),
        pid.as_ref(),
        limit.unwrap_or(100),
    )
}

// Graph Studio & Runtime Tauri commands (thin adapters over PlatformApi)
#[tauri::command]
fn list_graph_definitions(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<Vec<GraphDefinitionSummary>, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .list_graph_definitions(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn get_graph_definition(
    state: State<'_, DesktopAppState>,
    project_id: String,
    relative_path: String,
) -> Result<GraphDefinitionDetail, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .get_graph_definition(&DesktopAppState::gui_ctx(), &pid, &relative_path)
}

#[tauri::command]
fn validate_graph_definition(
    state: State<'_, DesktopAppState>,
    request: ValidateGraphInput,
) -> Result<GraphValidationResult, AppError> {
    state
        .api
        .validate_graph_definition(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn start_graph_run(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: StartGraphRunInput,
) -> Result<GraphRunDetail, AppError> {
    let detail = state
        .api
        .start_graph_run(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "GraphRunUpdated",
        serde_json::json!({ "run_id": detail.run.run_id, "status": detail.run.status }),
    );
    Ok(detail)
}

#[tauri::command]
fn get_graph_run(
    state: State<'_, DesktopAppState>,
    run_id: String,
) -> Result<GraphRunDetail, AppError> {
    let rid = GraphRunId::parse(run_id)?;
    state.api.get_graph_run(&DesktopAppState::gui_ctx(), &rid)
}

#[tauri::command]
fn list_graph_runs(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<Vec<GraphRunSummary>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .list_graph_runs(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn cancel_graph_run(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    run_id: String,
) -> Result<GraphRunDetail, AppError> {
    let rid = GraphRunId::parse(run_id)?;
    let detail = state
        .api
        .cancel_graph_run(&DesktopAppState::gui_ctx(), &rid)?;
    emit_ui_event(
        &app,
        "GraphRunUpdated",
        serde_json::json!({ "run_id": detail.run.run_id, "status": detail.run.status }),
    );
    Ok(detail)
}

#[tauri::command]
fn resume_graph_run(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: ResumeGraphRunInput,
) -> Result<GraphRunDetail, AppError> {
    let detail = state
        .api
        .resume_graph_run(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "GraphRunUpdated",
        serde_json::json!({ "run_id": detail.run.run_id, "status": detail.run.status }),
    );
    Ok(detail)
}

#[tauri::command]
fn inspect_graph_recovery(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<GraphRecoveryInspection, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .inspect_graph_recovery(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn recover_graph_run(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    run_id: String,
    granted_permissions: Option<Vec<String>>,
) -> Result<GraphRunDetail, AppError> {
    let rid = GraphRunId::parse(run_id)?;
    let detail = state.api.recover_graph_run(
        &DesktopAppState::gui_ctx(),
        &rid,
        granted_permissions.unwrap_or_default(),
    )?;
    emit_ui_event(
        &app,
        "GraphRunUpdated",
        serde_json::json!({ "run_id": detail.run.run_id, "status": detail.run.status }),
    );
    Ok(detail)
}

// Tool Registry Tauri commands
#[tauri::command]
fn list_tools(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<Vec<ToolRecord>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .list_tools(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn get_tool(
    state: State<'_, DesktopAppState>,
    tool_id: String,
    version: String,
    project_id: Option<String>,
) -> Result<ToolRecord, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state.api.get_tool(
        &DesktopAppState::gui_ctx(),
        &tool_id,
        &version,
        pid.as_ref(),
    )
}

#[tauri::command]
fn register_tool(
    state: State<'_, DesktopAppState>,
    request: RegisterToolInput,
) -> Result<ToolRecord, AppError> {
    state
        .api
        .register_tool(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn validate_tool_definition(
    state: State<'_, DesktopAppState>,
    request: RegisterToolInput,
) -> Result<ToolValidationResult, AppError> {
    state
        .api
        .validate_tool_definition(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn set_tool_availability(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: SetToolAvailabilityInput,
) -> Result<ToolRecord, AppError> {
    let rec = state
        .api
        .set_tool_availability(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "ToolAvailabilityChanged",
        serde_json::json!({ "tool_id": rec.tool_id, "version": rec.version, "availability": rec.availability }),
    );
    Ok(rec)
}

// Agent Provider / Model Profile Tauri commands (secrets masked; never exposed)
#[tauri::command]
fn list_provider_profiles(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<Vec<ProviderProfileRecord>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .list_provider_profiles(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn get_provider_profile(
    state: State<'_, DesktopAppState>,
    profile_id: String,
    project_id: Option<String>,
) -> Result<ProviderProfileRecord, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .get_provider_profile(&DesktopAppState::gui_ctx(), &profile_id, pid.as_ref())
}

#[tauri::command]
fn register_provider_profile(
    state: State<'_, DesktopAppState>,
    request: RegisterProviderProfileInput,
) -> Result<ProviderProfileRecord, AppError> {
    state
        .api
        .register_provider_profile(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn validate_provider_profile(
    state: State<'_, DesktopAppState>,
    profile_id: String,
    project_id: Option<String>,
) -> Result<ProviderValidationResult, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .validate_provider_profile(&DesktopAppState::gui_ctx(), &profile_id, pid.as_ref())
}

// Event cursor catch-up for UI reconnect
#[tauri::command]
fn poll_events(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
    after_seq: Option<i64>,
    limit: Option<usize>,
) -> Result<EventPollResult, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state.api.poll_events(
        &DesktopAppState::gui_ctx(),
        pid.as_ref(),
        after_seq.unwrap_or(0),
        limit.unwrap_or(100),
    )
}

// Engineering Loop, Mission & Task Tauri commands (Mission 04)
#[tauri::command]
fn create_mission(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: CreateMissionInput,
) -> Result<MissionSummary, AppError> {
    let rec = state
        .api
        .create_mission(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "MissionCreated",
        serde_json::json!({ "mission_id": rec.mission_id }),
    );
    Ok(rec)
}

#[tauri::command]
fn list_missions(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<Vec<MissionSummary>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .list_missions(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn get_mission(
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<MissionDetail, AppError> {
    let mid = MissionId::parse(mission_id)?;
    state.api.get_mission(&DesktopAppState::gui_ctx(), &mid)
}

#[tauri::command]
fn update_mission(
    state: State<'_, DesktopAppState>,
    request: UpdateMissionInput,
) -> Result<MissionSummary, AppError> {
    state
        .api
        .update_mission(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn validate_mission_plan(
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<MissionPlanValidationResult, AppError> {
    let mid = MissionId::parse(mission_id)?;
    state
        .api
        .validate_mission_plan(&DesktopAppState::gui_ctx(), &mid)
}

#[tauri::command]
fn start_mission(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<MissionDetail, AppError> {
    let mid = MissionId::parse(mission_id)?;
    let detail = state.api.start_mission(&DesktopAppState::gui_ctx(), &mid)?;
    emit_ui_event(
        &app,
        "MissionStarted",
        serde_json::json!({ "mission_id": detail.mission.mission_id }),
    );
    Ok(detail)
}

#[tauri::command]
fn advance_mission(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: AdvanceMissionInput,
) -> Result<MissionDetail, AppError> {
    let detail = state
        .api
        .advance_mission(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "MissionAdvanced",
        serde_json::json!({ "mission_id": detail.mission.mission_id }),
    );
    Ok(detail)
}

#[tauri::command]
fn pause_mission(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<MissionSummary, AppError> {
    let mid = MissionId::parse(mission_id)?;
    let rec = state.api.pause_mission(&DesktopAppState::gui_ctx(), &mid)?;
    emit_ui_event(
        &app,
        "MissionPaused",
        serde_json::json!({ "mission_id": rec.mission_id }),
    );
    Ok(rec)
}

#[tauri::command]
fn resume_mission(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<MissionDetail, AppError> {
    let mid = MissionId::parse(mission_id)?;
    let detail = state
        .api
        .resume_mission(&DesktopAppState::gui_ctx(), &mid)?;
    emit_ui_event(
        &app,
        "MissionResumed",
        serde_json::json!({ "mission_id": detail.mission.mission_id }),
    );
    Ok(detail)
}

#[tauri::command]
fn cancel_mission(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<MissionDetail, AppError> {
    let mid = MissionId::parse(mission_id)?;
    let detail = state
        .api
        .cancel_mission(&DesktopAppState::gui_ctx(), &mid)?;
    emit_ui_event(
        &app,
        "MissionCancelled",
        serde_json::json!({ "mission_id": detail.mission.mission_id }),
    );
    Ok(detail)
}

#[tauri::command]
fn inspect_mission_recovery(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
) -> Result<MissionRecoveryInspection, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    state
        .api
        .inspect_mission_recovery(&DesktopAppState::gui_ctx(), pid.as_ref())
}

#[tauri::command]
fn recover_mission(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<MissionDetail, AppError> {
    let mid = MissionId::parse(mission_id)?;
    let detail = state
        .api
        .recover_mission(&DesktopAppState::gui_ctx(), &mid)?;
    emit_ui_event(
        &app,
        "MissionRecovered",
        serde_json::json!({ "mission_id": detail.mission.mission_id }),
    );
    Ok(detail)
}

#[tauri::command]
fn create_task(
    state: State<'_, DesktopAppState>,
    request: CreateTaskInput,
) -> Result<TaskRecord, AppError> {
    state.api.create_task(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn list_tasks(
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<Vec<TaskRecord>, AppError> {
    let mid = MissionId::parse(mission_id)?;
    state.api.list_tasks(&DesktopAppState::gui_ctx(), &mid)
}

#[tauri::command]
fn get_task(state: State<'_, DesktopAppState>, task_id: String) -> Result<TaskRecord, AppError> {
    let tid = TaskId::parse(task_id)?;
    state.api.get_task(&DesktopAppState::gui_ctx(), &tid)
}

#[tauri::command]
fn update_task(
    state: State<'_, DesktopAppState>,
    request: UpdateTaskInput,
) -> Result<TaskRecord, AppError> {
    state.api.update_task(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn reorder_tasks(
    state: State<'_, DesktopAppState>,
    request: ReorderTasksInput,
) -> Result<Vec<TaskRecord>, AppError> {
    state
        .api
        .reorder_tasks(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn bind_task_graph(
    state: State<'_, DesktopAppState>,
    request: BindTaskGraphInput,
) -> Result<TaskRecord, AppError> {
    state
        .api
        .bind_task_graph(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn list_task_attempts(
    state: State<'_, DesktopAppState>,
    task_id: String,
) -> Result<Vec<TaskAttemptRecord>, AppError> {
    let tid = TaskId::parse(task_id)?;
    state
        .api
        .list_task_attempts(&DesktopAppState::gui_ctx(), &tid)
}

#[tauri::command]
fn request_task_retry(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: RequestTaskRetryInput,
) -> Result<MissionDetail, AppError> {
    let detail = state
        .api
        .request_task_retry(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "TaskRetried",
        serde_json::json!({ "mission_id": detail.mission.mission_id }),
    );
    Ok(detail)
}

#[tauri::command]
fn get_loop_status(
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<LoopStatusSummary, AppError> {
    let mid = MissionId::parse(mission_id)?;
    state.api.get_loop_status(&DesktopAppState::gui_ctx(), &mid)
}

#[tauri::command]
fn list_loop_evaluations(
    state: State<'_, DesktopAppState>,
    mission_id: String,
) -> Result<Vec<LoopEvaluationRecord>, AppError> {
    let mid = MissionId::parse(mission_id)?;
    state
        .api
        .list_loop_evaluations(&DesktopAppState::gui_ctx(), &mid)
}

#[tauri::command]
fn inspect_retry_safety(
    state: State<'_, DesktopAppState>,
    task_id: String,
) -> Result<RetrySafetyInspection, AppError> {
    let tid = TaskId::parse(task_id)?;
    state
        .api
        .inspect_retry_safety(&DesktopAppState::gui_ctx(), &tid)
}

// Personal MVP: Harness Onboarding, Active Project Selection & Execution Config
#[tauri::command]
fn onboard_project_harness(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<HarnessOnboardingReport, AppError> {
    let pid = ProjectId::parse(project_id)?;
    let rep = state
        .api
        .onboard_project_harness(&DesktopAppState::gui_ctx(), &pid)?;
    emit_ui_event(
        &app,
        "HarnessOnboarded",
        serde_json::json!({ "project_id": rep.project.project_id }),
    );
    Ok(rep)
}

#[tauri::command]
fn select_active_project(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<ProjectExecutionConfig, AppError> {
    let pid = ProjectId::parse(project_id)?;
    let cfg = state
        .api
        .select_active_project(&DesktopAppState::gui_ctx(), &pid)?;
    emit_ui_event(
        &app,
        "ActiveProjectSelected",
        serde_json::json!({ "project_id": cfg.project_id }),
    );
    Ok(cfg)
}

#[tauri::command]
fn get_active_project(
    state: State<'_, DesktopAppState>,
) -> Result<Option<ProjectRecord>, AppError> {
    state.api.get_active_project(&DesktopAppState::gui_ctx())
}

#[tauri::command]
fn get_project_execution_config(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<ProjectExecutionConfig, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .get_project_execution_config(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn update_project_execution_config(
    state: State<'_, DesktopAppState>,
    request: UpdateProjectExecutionConfigInput,
) -> Result<ProjectExecutionConfig, AppError> {
    state
        .api
        .update_project_execution_config(&DesktopAppState::gui_ctx(), request)
}

// Personal MVP: Source Approvals, Sequential Runs & Process Executions
#[tauri::command]
fn list_source_approvals(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
    mission_id: Option<String>,
) -> Result<Vec<SourceApprovalRecord>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    let mid = mission_id.map(MissionId::parse).transpose()?;
    state
        .api
        .list_source_approvals(&DesktopAppState::gui_ctx(), pid.as_ref(), mid.as_ref())
}

#[tauri::command]
fn get_source_approval(
    state: State<'_, DesktopAppState>,
    approval_id: String,
) -> Result<SourceApprovalRecord, AppError> {
    state
        .api
        .get_source_approval(&DesktopAppState::gui_ctx(), &approval_id)
}

#[tauri::command]
fn approve_source_operation(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: ApproveSourceOperationInput,
) -> Result<SourceApprovalRecord, AppError> {
    let rec = state
        .api
        .approve_source_operation(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "SourceOperationApproved",
        serde_json::json!({ "approval_id": rec.approval_id }),
    );
    Ok(rec)
}

#[tauri::command]
fn deny_source_operation(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: DenySourceOperationInput,
) -> Result<SourceApprovalRecord, AppError> {
    let rec = state
        .api
        .deny_source_operation(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "SourceOperationDenied",
        serde_json::json!({ "approval_id": rec.approval_id }),
    );
    Ok(rec)
}

#[tauri::command]
fn list_sequential_task_runs(
    state: State<'_, DesktopAppState>,
    mission_id: Option<String>,
    task_id: Option<String>,
) -> Result<Vec<SequentialTaskRunRecord>, AppError> {
    let mid = mission_id.map(MissionId::parse).transpose()?;
    let tid = task_id.map(TaskId::parse).transpose()?;
    state
        .api
        .list_sequential_task_runs(&DesktopAppState::gui_ctx(), mid.as_ref(), tid.as_ref())
}

#[tauri::command]
fn get_sequential_task_run(
    state: State<'_, DesktopAppState>,
    exec_id: String,
) -> Result<SequentialTaskRunRecord, AppError> {
    let eid = SequentialExecId::parse(exec_id)?;
    state
        .api
        .get_sequential_task_run(&DesktopAppState::gui_ctx(), &eid)
}

#[tauri::command]
fn run_agent_process(
    state: State<'_, DesktopAppState>,
    request: RunProcessRequest,
) -> Result<ProcessExecutionRecord, AppError> {
    state
        .api
        .run_agent_process(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn run_test_command(
    state: State<'_, DesktopAppState>,
    request: RunProcessRequest,
) -> Result<ProcessExecutionRecord, AppError> {
    state
        .api
        .run_test_command(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn list_process_executions(
    state: State<'_, DesktopAppState>,
    project_id: Option<String>,
    mission_id: Option<String>,
    task_id: Option<String>,
) -> Result<Vec<ProcessExecutionRecord>, AppError> {
    let pid = project_id.map(ProjectId::parse).transpose()?;
    let mid = mission_id.map(MissionId::parse).transpose()?;
    let tid = task_id.map(TaskId::parse).transpose()?;
    state.api.list_process_executions(
        &DesktopAppState::gui_ctx(),
        pid.as_ref(),
        mid.as_ref(),
        tid.as_ref(),
    )
}

#[tauri::command]
fn get_process_execution(
    state: State<'_, DesktopAppState>,
    proc_id: String,
) -> Result<ProcessExecutionRecord, AppError> {
    let pid = ProcessExecutionId::parse(proc_id)?;
    state
        .api
        .get_process_execution(&DesktopAppState::gui_ctx(), &pid)
}

// Personal MVP: Local Git Review, Explicit Staging & Approved Commit (Push Disabled)
#[tauri::command]
fn git_inspect_repo(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<GitRepoInfo, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .git_inspect_repo(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn git_status(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<GitStatusReport, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state.api.git_status(&DesktopAppState::gui_ctx(), &pid)
}

#[tauri::command]
fn git_diff(
    state: State<'_, DesktopAppState>,
    project_id: String,
    staged: Option<bool>,
    files: Option<Vec<String>>,
) -> Result<GitDiffReport, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state.api.git_diff(
        &DesktopAppState::gui_ctx(),
        &pid,
        staged.unwrap_or(false),
        files.unwrap_or_default(),
    )
}

#[tauri::command]
fn git_stage_files(
    state: State<'_, DesktopAppState>,
    request: GitStageFilesInput,
) -> Result<(GitStatusReport, GitDiffReport), AppError> {
    state
        .api
        .git_stage_files(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn request_git_commit_approval(
    state: State<'_, DesktopAppState>,
    request: RequestGitCommitApprovalInput,
) -> Result<SourceApprovalRecord, AppError> {
    state
        .api
        .request_git_commit_approval(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn execute_approved_git_commit(
    app: AppHandle,
    state: State<'_, DesktopAppState>,
    request: ExecuteApprovedGitCommitInput,
) -> Result<GitCommitRecord, AppError> {
    let rec = state
        .api
        .execute_approved_git_commit(&DesktopAppState::gui_ctx(), request)?;
    emit_ui_event(
        &app,
        "GitCommitCreated",
        serde_json::json!({ "commit_record_id": rec.commit_record_id, "commit_sha": rec.commit_sha }),
    );
    Ok(rec)
}

#[tauri::command]
fn list_git_commits(
    state: State<'_, DesktopAppState>,
    project_id: String,
) -> Result<Vec<GitCommitRecord>, AppError> {
    let pid = ProjectId::parse(project_id)?;
    state
        .api
        .list_git_commits(&DesktopAppState::gui_ctx(), &pid)
}

// Personal MVP: Daemon Async Jobs & Engine Control
#[tauri::command]
fn start_async_job(
    state: State<'_, DesktopAppState>,
    request: StartAsyncJobInput,
) -> Result<AsyncJobRecord, AppError> {
    state
        .api
        .start_async_job(&DesktopAppState::gui_ctx(), request)
}

#[tauri::command]
fn get_async_job(
    state: State<'_, DesktopAppState>,
    job_id: String,
) -> Result<AsyncJobRecord, AppError> {
    let jid = AsyncJobId::parse(job_id)?;
    state.api.get_async_job(&DesktopAppState::gui_ctx(), &jid)
}

#[tauri::command]
fn list_async_jobs(
    state: State<'_, DesktopAppState>,
    mission_id: Option<String>,
) -> Result<Vec<AsyncJobRecord>, AppError> {
    let mid = mission_id.map(MissionId::parse).transpose()?;
    state
        .api
        .list_async_jobs(&DesktopAppState::gui_ctx(), mid.as_ref())
}

#[tauri::command]
fn read_async_job_output(
    state: State<'_, DesktopAppState>,
    job_id: String,
) -> Result<AsyncJobOutputView, AppError> {
    let jid = AsyncJobId::parse(job_id)?;
    state
        .api
        .read_async_job_output(&DesktopAppState::gui_ctx(), &jid)
}

#[tauri::command]
fn cancel_async_job(
    state: State<'_, DesktopAppState>,
    job_id: String,
) -> Result<AsyncJobRecord, AppError> {
    let jid = AsyncJobId::parse(job_id)?;
    state
        .api
        .cancel_async_job(&DesktopAppState::gui_ctx(), &jid)
}

#[tauri::command]
fn engine_status(
    state: State<'_, DesktopAppState>,
) -> Result<Option<EngineStatusSnapshot>, AppError> {
    state.client.try_engine_status()
}

#[tauri::command]
fn engine_start(state: State<'_, DesktopAppState>) -> Result<EngineStatusSnapshot, AppError> {
    state.client.engine_start()
}

#[tauri::command]
fn engine_shutdown(
    state: State<'_, DesktopAppState>,
    drain_secs: Option<u64>,
) -> Result<Option<EngineShutdownAck>, AppError> {
    state.client.engine_shutdown(IpcShutdownMode::Drain {
        timeout_secs: drain_secs.unwrap_or(5),
    })
}

pub fn run() {
    let app_state = DesktopAppState::initialize(None)
        .expect("failed to initialize Gantry desktop application state");

    tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_platform_info,
            get_storage_status,
            register_project,
            list_projects,
            get_project,
            update_project_metadata,
            archive_project,
            reactivate_project,
            scan_project_harness,
            get_harness_overview,
            list_harness_artifacts,
            get_harness_artifact,
            validate_harness,
            get_harness_snapshot,
            create_harness_change_request,
            get_harness_change_request,
            list_harness_change_requests,
            set_change_plan,
            get_change_plan_diff,
            validate_harness_change_request,
            grant_approval,
            deny_approval,
            apply_approved_harness_change,
            create_rollback_change_request,
            get_change_apply_status,
            inspect_harness_recovery,
            recover_harness_change,
            list_audit_events,
            list_graph_definitions,
            get_graph_definition,
            validate_graph_definition,
            start_graph_run,
            get_graph_run,
            list_graph_runs,
            cancel_graph_run,
            resume_graph_run,
            inspect_graph_recovery,
            recover_graph_run,
            list_tools,
            get_tool,
            register_tool,
            validate_tool_definition,
            set_tool_availability,
            list_provider_profiles,
            get_provider_profile,
            register_provider_profile,
            validate_provider_profile,
            poll_events,
            create_mission,
            list_missions,
            get_mission,
            update_mission,
            validate_mission_plan,
            start_mission,
            advance_mission,
            pause_mission,
            resume_mission,
            cancel_mission,
            inspect_mission_recovery,
            recover_mission,
            create_task,
            list_tasks,
            get_task,
            update_task,
            reorder_tasks,
            bind_task_graph,
            list_task_attempts,
            request_task_retry,
            get_loop_status,
            list_loop_evaluations,
            inspect_retry_safety,
            onboard_project_harness,
            select_active_project,
            get_active_project,
            get_project_execution_config,
            update_project_execution_config,
            list_source_approvals,
            get_source_approval,
            approve_source_operation,
            deny_source_operation,
            list_sequential_task_runs,
            get_sequential_task_run,
            run_agent_process,
            run_test_command,
            list_process_executions,
            get_process_execution,
            git_inspect_repo,
            git_status,
            git_diff,
            git_stage_files,
            request_git_commit_approval,
            execute_approved_git_commit,
            list_git_commits,
            start_async_job,
            get_async_job,
            list_async_jobs,
            read_async_job_output,
            cancel_async_job,
            engine_status,
            engine_start,
            engine_shutdown,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Gantry desktop application");
}

#[cfg(test)]
mod tests {
    use super::DesktopAppState;
    use gantry_app::{RegisterProjectRequest, RequestContext};
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn desktop_state_uses_shared_application_layer_and_sqlite_storage() {
        let dir = TempDir::new().expect("temp dir");
        let proj_dir = TempDir::new().expect("proj dir");
        fs::create_dir_all(proj_dir.path().join(".gantry")).expect("mkdir");
        fs::write(
            proj_dir.path().join(".gantry/harness.toml"),
            "schema_version = 1\nid = \"d-h\"\nname = \"Desktop\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-tauri\"\n",
        )
        .expect("write");

        let db_path = dir.path().join("desktop_test.db");
        let state = DesktopAppState::initialize(Some(db_path)).expect("init desktop state");
        let info = state.platform_info().expect("platform info");
        let status = state.storage_status().expect("storage status");

        assert_eq!(info.product_name, "Gantry Engineering Platform");
        assert_eq!(info.package_prefix, "gantry-");
        assert_eq!(info.canonical_table_count, 20);
        assert_eq!(status.journal_mode, "wal");
        assert!(status.foreign_keys_enabled);
        assert_eq!(status.canonical_tables_present, 20);
        assert_eq!(status.applied_migrations.len(), 5);

        // Verify Mission 02 Project Registry + Harness Scan + Mission 04 Loop work through DesktopAppState (Daemon IPC).
        let ctx = RequestContext::for_gui("desktop-test");
        let proj = state
            .api
            .register_project(
                &ctx,
                RegisterProjectRequest {
                    name: "Desktop Sample".into(),
                    root_path: proj_dir.path().to_str().expect("utf8").into(),
                    adapter_profile: "rust-tauri".into(),
                    description: String::new(),
                },
            )
            .expect("register via desktop");
        let scan = state
            .api
            .scan_project_harness(&ctx, &proj.project_id)
            .expect("scan via desktop");
        assert_eq!(scan.artifact_count, 1);

        let mission = state
            .api
            .create_mission(
                &ctx,
                gantry_app::CreateMissionInput {
                    project_id: proj.project_id.clone(),
                    snapshot_id: scan.snapshot_id,
                    title: "Desktop Loop Check".into(),
                    goal: "Verify desktop thin API".into(),
                    retry_budget: 1,
                    default_validator_id: "harness_bundle".into(),
                    plan_origin: gantry_domain::PlanOrigin::Manual,
                    execution_policy: gantry_app::MissionExecutionPolicy::default(),
                },
            )
            .expect("create mission via desktop");
        let loop_st = state
            .api
            .get_loop_status(&ctx, &mission.mission_id)
            .expect("loop status via desktop");
        assert_eq!(loop_st.mission.mission_id, mission.mission_id);

        let _ = state
            .client
            .engine_shutdown(gantry_ipc::IpcShutdownMode::Drain { timeout_secs: 5 });
    }
}
