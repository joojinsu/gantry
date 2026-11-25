use std::path::PathBuf;
use std::sync::Arc;

use gantry_adapters::{LocalFilesystemAdapter, LocalPathsAdapter};
use gantry_app::{
    AppError, AppResult, ApplyStatusSummary, ApprovalRequestRecord, AuditEventRecord,
    ChangePlanDiff, ChangeRequestDetail, ChangeRequestSummary, CreateChangeRequestInput,
    CreateRollbackRequestInput, DenyApprovalCommand, GrantApprovalCommand, HarnessArtifactDetail,
    HarnessArtifactSummary, HarnessOverview, HarnessScanResult, HarnessSnapshotSummary,
    HarnessValidationResult, PlatformApi, PlatformApp, PlatformInfo, ProjectRecord,
    RecoveryInspection, RegisterProjectRequest, RequestContext, SetChangePlanInput, StorageStatus,
    UpdateProjectMetadataRequest,
};
use gantry_domain::{ChangeRequestId, HarnessSnapshotId, ProjectId};
use gantry_storage::{DatabaseConfig, SqliteStorage};
use tauri::{AppHandle, Emitter, State};

/// Thin Desktop composition state holding the exact same `PlatformApi` trait object as CLI.
pub struct DesktopAppState {
    pub api: Arc<dyn PlatformApi>,
}

impl DesktopAppState {
    pub fn initialize(db_override: Option<PathBuf>) -> AppResult<Self> {
        let db_path = LocalPathsAdapter::resolve_database_path(db_override)?;
        let storage = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path))?;
        let fs_adapter = LocalFilesystemAdapter::new();
        let app = PlatformApp::new(Arc::new(storage), Arc::new(fs_adapter));
        Ok(Self { api: Arc::new(app) })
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
        assert_eq!(status.applied_migrations.len(), 2);

        // Verify Mission 02 Project Registry + Harness Scan work through DesktopAppState.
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
    }
}
