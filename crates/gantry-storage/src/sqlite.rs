use std::collections::HashSet;
use std::fs;
use std::time::Duration;

use gantry_app::{AppError, AppResult, AppliedMigrationInfo, StorageStatus, CANONICAL_TABLE_COUNT};
use gantry_domain::UtcTimestamp;
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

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

/// Concrete SQLite storage adapter implementing `gantry_app::StoragePort`.
/// Uses `rusqlite` (bundled SQLite) with WAL mode, mandatory `PRAGMA foreign_keys = ON`,
/// busy timeout, and explicit `BEGIN IMMEDIATE` write transactions.
#[derive(Debug, Clone)]
pub struct SqliteStorage {
    config: DatabaseConfig,
}

impl SqliteStorage {
    /// Opens (creating parent directories if needed) a file-backed SQLite database,
    /// verifies connection pragmas, and runs all pending forward-only SQL migrations.
    pub fn open_and_migrate(config: DatabaseConfig) -> AppResult<Self> {
        Self::open_and_migrate_up_to(config, i64::MAX)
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

        let storage = Self { config };
        storage.run_migrations_up_to(max_version)?;
        Ok(storage)
    }

    pub fn config(&self) -> &DatabaseConfig {
        &self.config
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

    /// Executes a write closure inside an explicit `BEGIN IMMEDIATE` transaction.
    /// Rolls back automatically if the closure returns an error.
    pub fn in_immediate_transaction<T, F>(&self, operation: &str, f: F) -> AppResult<T>
    where
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T, rusqlite::Error>,
    {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| map_sql_err(operation, err))?;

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
