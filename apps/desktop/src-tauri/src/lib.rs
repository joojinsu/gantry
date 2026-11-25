use std::path::PathBuf;
use std::sync::Arc;

use gantry_adapters::LocalPathsAdapter;
use gantry_app::{
    AppError, AppResult, PlatformApi, PlatformApp, PlatformInfo, RequestContext, StorageStatus,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};
use tauri::State;

/// Thin Desktop composition state holding the exact same `PlatformApi` trait object as CLI.
pub struct DesktopAppState {
    pub api: Arc<dyn PlatformApi>,
}

impl DesktopAppState {
    pub fn initialize(db_override: Option<PathBuf>) -> AppResult<Self> {
        let db_path = LocalPathsAdapter::resolve_database_path(db_override)?;
        let storage = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path))?;
        let app = PlatformApp::new(Arc::new(storage));
        Ok(Self { api: Arc::new(app) })
    }

    pub fn platform_info(&self) -> AppResult<PlatformInfo> {
        self.api
            .get_platform_info(&RequestContext::for_gui("gantry-desktop"))
    }

    pub fn storage_status(&self) -> AppResult<StorageStatus> {
        self.api
            .get_storage_status(&RequestContext::for_gui("gantry-desktop"))
    }
}

#[tauri::command]
fn get_platform_info(state: State<'_, DesktopAppState>) -> Result<PlatformInfo, AppError> {
    state.platform_info()
}

#[tauri::command]
fn get_storage_status(state: State<'_, DesktopAppState>) -> Result<StorageStatus, AppError> {
    state.storage_status()
}

pub fn run() {
    let app_state = DesktopAppState::initialize(None)
        .expect("failed to initialize Gantry desktop application state");

    tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_platform_info,
            get_storage_status
        ])
        .run(tauri::generate_context!())
        .expect("error while running Gantry desktop application");
}

#[cfg(test)]
mod tests {
    use super::DesktopAppState;
    use tempfile::TempDir;

    #[test]
    fn desktop_state_uses_shared_application_layer_and_sqlite_storage() {
        let dir = TempDir::new().expect("temp dir");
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
        assert!(status.missing_tables.is_empty());
    }
}
