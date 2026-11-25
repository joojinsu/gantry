use gantry_domain::UtcTimestamp;
use serde::{Deserialize, Serialize};

use crate::error::AppResult;

/// Platform metadata returned by `GetPlatformInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformInfo {
    pub product_name: String,
    pub version: String,
    pub package_prefix: String,
    pub execution_mode: String,
    pub architecture_layers: Vec<String>,
    pub canonical_table_count: usize,
    pub server_time_utc: UtcTimestamp,
}

/// Summary of an applied SQL migration recorded in `schema_migrations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedMigrationInfo {
    pub version: i64,
    pub name: String,
    pub checksum_sha256: String,
    pub applied_at: String,
}

/// Runtime SQLite storage health and migration report returned by `GetStorageStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageStatus {
    pub driver: String,
    pub database_path: String,
    pub file_backed: bool,
    pub journal_mode: String,
    pub foreign_keys_enabled: bool,
    pub busy_timeout_ms: u32,
    pub quick_check_ok: bool,
    pub canonical_tables_expected: usize,
    pub canonical_tables_present: usize,
    pub missing_tables: Vec<String>,
    pub applied_migrations: Vec<AppliedMigrationInfo>,
    pub checked_at_utc: UtcTimestamp,
}

/// Port implemented by `gantry-storage`. Keeps `gantry-app` decoupled from SQLite drivers.
pub trait StoragePort: Send + Sync {
    fn get_storage_status(&self) -> AppResult<StorageStatus>;
}
