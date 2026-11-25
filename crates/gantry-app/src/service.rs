use std::sync::Arc;

use gantry_domain::UtcTimestamp;

use crate::commands::RequestContext;
use crate::error::AppResult;
use crate::ports::{PlatformInfo, StoragePort, StorageStatus};

/// Number of canonical logical tables ratified by Mission 00 / REV-04.
pub const CANONICAL_TABLE_COUNT: usize = 20;

/// Transport-neutral Application API contract (ADR-0002, ADR-0003).
/// Implemented in-process by `PlatformApp` today; prepared for a future local IPC adapter.
pub trait PlatformApi: Send + Sync {
    fn get_platform_info(&self, ctx: &RequestContext) -> AppResult<PlatformInfo>;
    fn get_storage_status(&self, ctx: &RequestContext) -> AppResult<StorageStatus>;
}

/// Shared Application composition service wired by CLI and Desktop composition roots.
pub struct PlatformApp {
    storage: Arc<dyn StoragePort>,
    product_version: String,
}

impl PlatformApp {
    pub fn new(storage: Arc<dyn StoragePort>) -> Self {
        Self {
            storage,
            product_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    pub fn with_version(storage: Arc<dyn StoragePort>, version: impl Into<String>) -> Self {
        Self {
            storage,
            product_version: version.into(),
        }
    }
}

impl PlatformApi for PlatformApp {
    fn get_platform_info(&self, _ctx: &RequestContext) -> AppResult<PlatformInfo> {
        Ok(PlatformInfo {
            product_name: "Gantry Engineering Platform".to_string(),
            version: self.product_version.clone(),
            package_prefix: "gantry-".to_string(),
            execution_mode: "EmbeddedLibrary (Hybrid Seam Ready)".to_string(),
            architecture_layers: vec![
                "Project Harness (gantry-harness)".to_string(),
                "Engineering Loop (gantry-loop)".to_string(),
                "Graph Runtime (gantry-graph)".to_string(),
            ],
            canonical_table_count: CANONICAL_TABLE_COUNT,
            server_time_utc: UtcTimestamp::now(),
        })
    }

    fn get_storage_status(&self, _ctx: &RequestContext) -> AppResult<StorageStatus> {
        self.storage.get_storage_status()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{PlatformApi, PlatformApp, CANONICAL_TABLE_COUNT};
    use crate::commands::RequestContext;
    use crate::error::AppResult;
    use crate::ports::{StoragePort, StorageStatus};
    use gantry_domain::UtcTimestamp;

    struct FakeStorage;

    impl StoragePort for FakeStorage {
        fn get_storage_status(&self) -> AppResult<StorageStatus> {
            Ok(StorageStatus {
                driver: "rusqlite (fake)".to_string(),
                database_path: "/tmp/test.db".to_string(),
                file_backed: true,
                journal_mode: "wal".to_string(),
                foreign_keys_enabled: true,
                busy_timeout_ms: 5000,
                quick_check_ok: true,
                canonical_tables_expected: CANONICAL_TABLE_COUNT,
                canonical_tables_present: CANONICAL_TABLE_COUNT,
                missing_tables: vec![],
                applied_migrations: vec![],
                checked_at_utc: UtcTimestamp::now(),
            })
        }
    }

    #[test]
    fn platform_app_returns_consistent_info_for_cli_and_gui() {
        let app = PlatformApp::new(Arc::new(FakeStorage));
        let cli_info = app
            .get_platform_info(&RequestContext::for_cli("cli-test"))
            .expect("cli info");
        let gui_info = app
            .get_platform_info(&RequestContext::for_gui("gui-test"))
            .expect("gui info");

        assert_eq!(cli_info.product_name, gui_info.product_name);
        assert_eq!(cli_info.version, gui_info.version);
        assert_eq!(cli_info.package_prefix, "gantry-");
        assert_eq!(cli_info.canonical_table_count, 20);

        let status = app
            .get_storage_status(&RequestContext::for_gui("gui-test"))
            .expect("storage status");
        assert!(status.foreign_keys_enabled);
        assert_eq!(status.canonical_tables_present, 20);
    }
}
