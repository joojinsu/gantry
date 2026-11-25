use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use gantry_adapters::LocalPathsAdapter;
use gantry_app::{AppResult, PlatformApi, PlatformApp, RequestContext};
use gantry_storage::{DatabaseConfig, SqliteStorage};

#[derive(Debug, Parser)]
#[command(
    name = "gantry",
    version,
    about = "Gantry Engineering Platform CLI (Mission 01 Foundation)"
)]
struct Cli {
    /// Optional path to the SQLite runtime database (defaults to platform local DB path).
    #[arg(long, global = true, value_name = "PATH")]
    db: Option<PathBuf>,

    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Inspect Engineering Platform runtime metadata.
    Platform {
        #[command(subcommand)]
        action: PlatformSubcommand,
    },
    /// Inspect SQLite storage health and migrations.
    Storage {
        #[command(subcommand)]
        action: StorageSubcommand,
    },
}

#[derive(Debug, Subcommand)]
enum PlatformSubcommand {
    /// Show platform version, layers, and execution mode.
    Info,
}

#[derive(Debug, Subcommand)]
enum StorageSubcommand {
    /// Show SQLite WAL, foreign key, integrity check, and canonical table status.
    Status,
}

fn compose_app(db_override: Option<PathBuf>) -> AppResult<PlatformApp> {
    let db_path = LocalPathsAdapter::resolve_database_path(db_override)?;
    let storage = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path))?;
    Ok(PlatformApp::new(Arc::new(storage)))
}

fn run(cli: Cli) -> AppResult<String> {
    let app = compose_app(cli.db)?;
    let ctx = RequestContext::for_cli("gantry-cli");

    match cli.command {
        TopCommand::Platform {
            action: PlatformSubcommand::Info,
        } => {
            let info = app.get_platform_info(&ctx)?;
            if cli.json {
                Ok(serde_json::to_string_pretty(&info).expect("PlatformInfo is JSON-serializable"))
            } else {
                Ok(format!(
                    "Product: {}\nVersion: {}\nPackage Prefix: {}\nExecution Mode: {}\nCanonical Tables: {}\nLayers:\n  - {}\nServer Time (UTC): {}",
                    info.product_name,
                    info.version,
                    info.package_prefix,
                    info.execution_mode,
                    info.canonical_table_count,
                    info.architecture_layers.join("\n  - "),
                    info.server_time_utc,
                ))
            }
        }
        TopCommand::Storage {
            action: StorageSubcommand::Status,
        } => {
            let status = app.get_storage_status(&ctx)?;
            if cli.json {
                Ok(serde_json::to_string_pretty(&status)
                    .expect("StorageStatus is JSON-serializable"))
            } else {
                let migrations = status
                    .applied_migrations
                    .iter()
                    .map(|m| format!("v{} ({})", m.version, m.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!(
                    "Driver: {}\nDatabase Path: {}\nJournal Mode: {}\nForeign Keys Enabled: {}\nBusy Timeout (ms): {}\nQuick Check OK: {}\nCanonical Tables: {}/{}\nMissing Tables: {}\nApplied Migrations: {}\nChecked At (UTC): {}",
                    status.driver,
                    status.database_path,
                    status.journal_mode,
                    status.foreign_keys_enabled,
                    status.busy_timeout_ms,
                    status.quick_check_ok,
                    status.canonical_tables_present,
                    status.canonical_tables_expected,
                    if status.missing_tables.is_empty() {
                        "none".to_string()
                    } else {
                        status.missing_tables.join(", ")
                    },
                    migrations,
                    status.checked_at_utc,
                ))
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
