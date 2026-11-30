use std::collections::HashSet;
use std::fs;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use gantry_app::{
    AppError, AppResult, AppliedMigrationInfo, StorageStatus, CANONICAL_TABLE_COUNT,
    SINGLETON_LOCK_KEY, SINGLETON_RELEASED_OWNER_PREFIX,
};
use gantry_domain::UtcTimestamp;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::config::DatabaseConfig;
use crate::migrations::{sha256_hex, CANONICAL_TABLES, MIGRATIONS};

const SCHEMA_MIGRATIONS_DDL: &str = "
CREATE TABLE IF NOT EXISTS schema_migrations (
    version         INTEGER PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    checksum_sha256 TEXT NOT NULL,
    applied_at      TEXT NOT NULL
);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingletonFenceExpectation {
    pub owner_id: String,
    pub fencing_token: i64,
}

/// Concrete SQLite storage adapter implementing `gantry_app::StoragePort`.
/// Uses `rusqlite` (bundled SQLite) with WAL mode, mandatory `PRAGMA foreign_keys = ON`,
/// busy timeout, and explicit `BEGIN IMMEDIATE` write transactions.
#[derive(Debug, Clone)]
pub struct SqliteStorage {
    config: DatabaseConfig,
    singleton_fence: Arc<RwLock<Option<SingletonFenceExpectation>>>,
}

impl SqliteStorage {
    /// Opens (creating parent directories if needed) a file-backed SQLite database,
    /// verifies connection pragmas, and runs all pending forward-only SQL migrations.
    pub fn open_and_migrate(config: DatabaseConfig) -> AppResult<Self> {
        Self::open_and_migrate_up_to(config, i64::MAX)
    }

    /// Integrity-first daemon open path (ADR-0010 Step 6):
    /// 1. Ensures directory exists and opens connection with `busy_timeout` + `foreign_keys = ON`.
    /// 2. Executes `PRAGMA quick_check` BEFORE enabling WAL or writing `schema_migrations`.
    /// 3. Verifies no unsupported future migration versions (> max known version) exist.
    /// 4. Applies/verifies approved migrations (`0001..0004`) and verifies `StorageStatus`.
    pub fn open_verified_and_migrate(config: DatabaseConfig) -> AppResult<Self> {
        if let Some(parent) = config.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|err| AppError::Storage {
                    operation: "create_db_directory".to_string(),
                    message: format!("failed to create directory '{}': {err}", parent.display()),
                })?;
            }
        }

        // Open pre-check connection without mutating WAL/schema on a corrupt DB.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&config.path, flags)
            .map_err(|err| map_sql_err("open_verified_connection", err))?;
        conn.busy_timeout(Duration::from_millis(u64::from(config.busy_timeout_ms)))
            .map_err(|err| map_sql_err("set_busy_timeout", err))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|err| map_sql_err("enable_foreign_keys", err))?;

        let quick_check: String = conn
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .map_err(|err| AppError::Storage {
                operation: "STORAGE_CORRUPT_OR_UNAVAILABLE".to_string(),
                message: format!("PRAGMA quick_check failed before migration: {err}"),
            })?;
        if !quick_check.eq_ignore_ascii_case("ok") {
            return Err(AppError::Storage {
                operation: "STORAGE_CORRUPT_OR_UNAVAILABLE".to_string(),
                message: format!("SQLite quick_check failed: {quick_check}"),
            });
        }

        let has_mig_table: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
                [],
                |row| row.get(0),
            )
            .map_err(|err| map_sql_err("check_schema_migrations_exists", err))?;
        if has_mig_table {
            let max_known = MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0);
            let max_applied: Option<i64> = conn
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                    row.get(0)
                })
                .map_err(|err| map_sql_err("query_max_migration_version", err))?;
            if let Some(found) = max_applied {
                if found > max_known {
                    return Err(AppError::Storage {
                        operation: "UNSUPPORTED_SCHEMA_VERSION".to_string(),
                        message: format!(
                            "database has unsupported future migration version {found} (max supported {max_known})"
                        ),
                    });
                }
            }
        }
        drop(conn);

        let storage = Self {
            config,
            singleton_fence: Arc::new(RwLock::new(None)),
        };
        storage.run_migrations_up_to(i64::MAX)?;

        let status = storage.query_storage_status()?;
        if !status.quick_check_ok
            || !status.foreign_keys_enabled
            || !status.missing_tables.is_empty()
            || (storage.config.enable_wal && status.journal_mode != "wal")
        {
            return Err(AppError::Storage {
                operation: "STORAGE_CORRUPT_OR_UNAVAILABLE".to_string(),
                message: format!(
                    "SQLite post-open verification failed (wal={}, fk={}, quick_check={}, missing={:?})",
                    status.journal_mode,
                    status.foreign_keys_enabled,
                    status.quick_check_ok,
                    status.missing_tables
                ),
            });
        }

        Ok(storage)
    }

    /// Opens a file-backed database and applies migrations up to `max_version` (inclusive).
    /// Useful for upgrade tests from Mission 01 schema v1 to Mission 02 schema v2.
    pub fn open_and_migrate_up_to(config: DatabaseConfig, max_version: i64) -> AppResult<Self> {
        if let Some(parent) = config.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|err| AppError::Storage {
                    operation: "create_db_directory".to_string(),
                    message: format!("failed to create directory '{}': {err}", parent.display()),
                })?;
            }
        }

        let storage = Self {
            config,
            singleton_fence: Arc::new(RwLock::new(None)),
        };
        storage.run_migrations_up_to(max_version)?;
        Ok(storage)
    }

    pub fn config(&self) -> &DatabaseConfig {
        &self.config
    }

    pub fn attach_singleton_fence(&self, owner_id: impl Into<String>, fencing_token: i64) {
        let mut guard = self
            .singleton_fence
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(SingletonFenceExpectation {
            owner_id: owner_id.into(),
            fencing_token,
        });
    }

    pub fn clear_singleton_fence(&self) {
        let mut guard = self
            .singleton_fence
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    /// Opens a fresh connection with mandatory PRAGMAs configured and verified.
    pub fn open_connection(&self) -> AppResult<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&self.config.path, flags)
            .map_err(|err| map_sql_err("open_connection", err))?;

        configure_connection(&conn, &self.config)?;
        Ok(conn)
    }

    /// Begins a `BEGIN IMMEDIATE` transaction and enforces `system:engine:singleton`
    /// fencing atomically inside the transaction boundary.
    pub(crate) fn begin_fenced_immediate_tx<'c>(
        &self,
        conn: &'c mut Connection,
        operation: &str,
    ) -> AppResult<rusqlite::Transaction<'c>> {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| map_sql_err(operation, err))?;

        let fence = self
            .singleton_fence
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();

        let existing: Option<(String, i64, String)> = tx
            .query_row(
                "SELECT owner_id, fencing_token, expires_at
                 FROM execution_locks WHERE resource_key = ?1",
                params![SINGLETON_LOCK_KEY],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|err| map_sql_err("verify_singleton_fence", err))?;

        let now = UtcTimestamp::now();
        match fence {
            Some(expected) => match existing {
                Some((cur_owner, cur_token, cur_expires)) => {
                    let exp = UtcTimestamp::parse_rfc3339(&cur_expires).map_err(|_| {
                        AppError::Conflict {
                            kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                            message: format!(
                                "singleton lock expires_at '{cur_expires}' is malformed during {operation}"
                            ),
                        }
                    })?;
                    if cur_owner != expected.owner_id
                        || cur_token != expected.fencing_token
                        || exp < now
                    {
                        return Err(AppError::Conflict {
                            kind: "STALE_SINGLETON_FENCING".to_string(),
                            message: format!(
                                "stale singleton owner rejected during '{operation}': expected '{}' token {}, found '{}' token {} (expires {cur_expires})",
                                expected.owner_id, expected.fencing_token, cur_owner, cur_token
                            ),
                        });
                    }
                }
                None => {
                    return Err(AppError::Conflict {
                        kind: "STALE_SINGLETON_FENCING".to_string(),
                        message: format!(
                            "singleton lock row missing before '{operation}' (expected token {})",
                            expected.fencing_token
                        ),
                    });
                }
            },
            None => {
                if let Some((cur_owner, cur_token, cur_expires)) = existing {
                    if !cur_owner.starts_with(SINGLETON_RELEASED_OWNER_PREFIX) {
                        let exp_valid_and_active = UtcTimestamp::parse_rfc3339(&cur_expires)
                            .map(|exp| exp >= now)
                            .unwrap_or(true);
                        if exp_valid_and_active {
                            return Err(AppError::Conflict {
                                kind: "ENGINE_DAEMON_ACTIVE".to_string(),
                                message: format!(
                                    "cannot perform unfenced direct SQLite write '{operation}': active daemon singleton '{cur_owner}' (token {cur_token}) owns database"
                                ),
                            });
                        }
                    }
                }
            }
        }

        Ok(tx)
    }

    /// Executes a write closure inside a singleton-fenced `BEGIN IMMEDIATE` transaction.
    /// Rolls back automatically if the closure returns an error.
    pub fn in_immediate_transaction<T, F>(&self, operation: &str, f: F) -> AppResult<T>
    where
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T, rusqlite::Error>,
    {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, operation)?;

        let value = f(&tx).map_err(|err| map_sql_err(operation, err))?;
        tx.commit().map_err(|err| map_sql_err(operation, err))?;
        Ok(value)
    }

    pub(crate) fn query_storage_status(&self) -> AppResult<StorageStatus> {
        let conn = self.open_connection()?;

        let journal_mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .map_err(|err| map_sql_err("query_journal_mode", err))?;

        let foreign_keys: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .map_err(|err| map_sql_err("query_foreign_keys", err))?;

        let busy_timeout: u32 = conn
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .map_err(|err| map_sql_err("query_busy_timeout", err))?;

        let quick_check: String = conn
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .map_err(|err| map_sql_err("pragma_quick_check", err))?;

        let mut table_stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .map_err(|err| map_sql_err("list_tables", err))?;
        let existing_tables: HashSet<String> = table_stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|err| map_sql_err("query_tables", err))?
            .collect::<Result<HashSet<_>, _>>()
            .map_err(|err| map_sql_err("collect_tables", err))?;

        let missing_tables: Vec<String> = CANONICAL_TABLES
            .iter()
            .filter(|table| !existing_tables.contains(**table))
            .map(|table| (*table).to_string())
            .collect();

        let canonical_tables_present = CANONICAL_TABLES.len() - missing_tables.len();

        let mut mig_stmt = conn
            .prepare(
                "SELECT version, name, checksum_sha256, applied_at
                 FROM schema_migrations
                 ORDER BY version ASC",
            )
            .map_err(|err| map_sql_err("prepare_migrations_query", err))?;
        let applied_migrations = mig_stmt
            .query_map([], |row| {
                Ok(AppliedMigrationInfo {
                    version: row.get(0)?,
                    name: row.get(1)?,
                    checksum_sha256: row.get(2)?,
                    applied_at: row.get(3)?,
                })
            })
            .map_err(|err| map_sql_err("query_migrations", err))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| map_sql_err("collect_migrations", err))?;

        Ok(StorageStatus {
            driver: format!("rusqlite (bundled SQLite {})", rusqlite::version()),
            database_path: self.config.path.display().to_string(),
            file_backed: true,
            journal_mode: journal_mode.to_ascii_lowercase(),
            foreign_keys_enabled: foreign_keys == 1,
            busy_timeout_ms: busy_timeout,
            quick_check_ok: quick_check.eq_ignore_ascii_case("ok"),
            canonical_tables_expected: CANONICAL_TABLE_COUNT,
            canonical_tables_present,
            missing_tables,
            applied_migrations,
            checked_at_utc: UtcTimestamp::now(),
        })
    }

    fn run_migrations_up_to(&self, max_version: i64) -> AppResult<()> {
        let mut conn = self.open_connection()?;
        conn.execute_batch(SCHEMA_MIGRATIONS_DDL)
            .map_err(|err| map_sql_err("ensure_schema_migrations", err))?;

        for migration in MIGRATIONS {
            if migration.version > max_version {
                continue;
            }
            let expected_checksum = sha256_hex(migration.sql);

            let existing: Option<String> = conn
                .query_row(
                    "SELECT checksum_sha256 FROM schema_migrations WHERE version = ?1",
                    params![migration.version],
                    |row| row.get(0),
                )
                .map(Some)
                .or_else(|err| match err {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    other => Err(map_sql_err("check_migration_version", other)),
                })?;

            if let Some(recorded_checksum) = existing {
                if recorded_checksum != expected_checksum {
                    return Err(AppError::Storage {
                        operation: "verify_migration_checksum".to_string(),
                        message: format!(
                            "migration {} ({}) checksum mismatch: expected {}, found {}",
                            migration.version, migration.name, expected_checksum, recorded_checksum
                        ),
                    });
                }
                continue;
            }

            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| map_sql_err("begin_migration_tx", err))?;

            tx.execute_batch(migration.sql)
                .map_err(|err| map_sql_err(migration.name, err))?;

            let applied_at = UtcTimestamp::now().to_rfc3339_utc();
            tx.execute(
                "INSERT INTO schema_migrations (version, name, checksum_sha256, applied_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    migration.version,
                    migration.name,
                    expected_checksum,
                    applied_at
                ],
            )
            .map_err(|err| map_sql_err("record_migration", err))?;

            tx.commit()
                .map_err(|err| map_sql_err("commit_migration_tx", err))?;
        }

        Ok(())
    }
}

fn configure_connection(conn: &Connection, config: &DatabaseConfig) -> AppResult<()> {
    conn.busy_timeout(Duration::from_millis(u64::from(config.busy_timeout_ms)))
        .map_err(|err| map_sql_err("set_busy_timeout", err))?;

    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|err| map_sql_err("enable_foreign_keys", err))?;

    let fk_enabled: i64 = conn
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .map_err(|err| map_sql_err("verify_foreign_keys", err))?;
    if fk_enabled != 1 {
        return Err(AppError::Storage {
            operation: "verify_foreign_keys".to_string(),
            message: "PRAGMA foreign_keys did not activate on SQLite connection".to_string(),
        });
    }

    if config.enable_wal {
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .map_err(|err| map_sql_err("check_journal_mode", err))?;
        if !mode.eq_ignore_ascii_case("wal") {
            let updated: String = conn
                .query_row("PRAGMA journal_mode = WAL;", [], |row| row.get(0))
                .map_err(|err| map_sql_err("enable_wal", err))?;
            if !updated.eq_ignore_ascii_case("wal") {
                return Err(AppError::Storage {
                    operation: "enable_wal".to_string(),
                    message: format!("expected WAL journal_mode, got '{updated}'"),
                });
            }
        }
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|err| map_sql_err("set_synchronous", err))?;
    }

    Ok(())
}

pub(crate) fn map_sql_err(operation: &str, err: rusqlite::Error) -> AppError {
    if let rusqlite::Error::SqliteFailure(code, _) = &err {
        if code.code == rusqlite::ErrorCode::ConstraintViolation {
            return AppError::Conflict {
                kind: "SQLITE_CONSTRAINT".to_string(),
                message: format!("{operation}: {err}"),
            };
        }
    }
    AppError::Storage {
        operation: operation.to_string(),
        message: err.to_string(),
    }
}
