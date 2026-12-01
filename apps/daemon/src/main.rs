use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, ValueEnum};
use gantry_adapters::{
    current_process_started_at_unix_ms, BuiltinToolExecutor, LocalFilesystemAdapter,
    MockAgentProvider, ProfileIdentity, WindowsOsSingletonAdapter,
};
use gantry_app::daemon::{ExternalStopSignal, SeedRuntimeFn};
use gantry_app::{
    AppResult, DaemonConfig, DaemonMode, DaemonState, NoopTransportHook, OwnedDaemonSession,
    PlatformApi, PlatformApp, ProfileIdentityRef, StoragePort, SystemClock,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};

static CONSOLE_SHUTDOWN_SIGNAL: ExternalStopSignal = ExternalStopSignal::new();

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ModeArg {
    Auto,
    Explicit,
}

#[derive(Debug, Parser)]
#[command(
    name = "gantry-daemon",
    version,
    about = "Gantry Local Engine Daemon (Thin Composition Root)"
)]
struct DaemonCliArgs {
    /// Optional path to SQLite runtime database (highest identity precedence).
    #[arg(long, value_name = "PATH")]
    db: Option<PathBuf>,

    /// Optional named Gantry profile (^[a-z0-9][a-z0-9_-]{0,31}$).
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,

    /// Startup mode (`auto` enables 15-minute idle auto-shutdown; `explicit` stays resident).
    #[arg(long, value_enum, default_value_t = ModeArg::Explicit)]
    mode: ModeArg,

    /// Idle timeout in seconds for `--mode auto` (documented config contract; defaults to 900s).
    #[arg(long, default_value_t = 900)]
    idle_timeout_secs: u64,
}

#[cfg(target_os = "windows")]
fn install_console_ctrl_handler() -> AppResult<()> {
    use windows_sys::Win32::System::Console::{
        SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
        CTRL_SHUTDOWN_EVENT,
    };

    unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> windows_sys::core::BOOL {
        match ctrl_type {
            CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT
            | CTRL_SHUTDOWN_EVENT => {
                CONSOLE_SHUTDOWN_SIGNAL.notify();
                1 // TRUE: handled cleanly on canonical main thread loop
            }
            _ => 0,
        }
    }

    let ok = unsafe { SetConsoleCtrlHandler(Some(ctrl_handler), 1) };
    if ok == 0 {
        return Err(gantry_app::AppError::Configuration {
            message: format!(
                "SetConsoleCtrlHandler failed: {}",
                std::io::Error::last_os_error()
            ),
        });
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn install_console_ctrl_handler() -> AppResult<()> {
    Ok(())
}

fn project_cleanup_error_category(raw: &str) -> &'static str {
    if raw.starts_with("db singleton in-place release failed:") {
        "db_singleton_release_failed"
    } else if raw.starts_with("os singleton guard release failed:") {
        "os_singleton_guard_release_failed"
    } else if raw.starts_with("control channel disconnected") {
        "control_channel_disconnected"
    } else if raw.contains("heartbeat") || raw.contains("fencing") || raw.contains("STALE") {
        "heartbeat_or_fencing_lost"
    } else {
        "canonical_cleanup_failed"
    }
}

fn run_daemon(args: DaemonCliArgs) -> u8 {
    let identity = match ProfileIdentity::resolve(args.db, args.profile.as_deref()) {
        Ok(id) => id,
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                serde_json::json!({
                    "event": "daemon_failed_closed",
                    "error": err,
                })
            );
            return err.exit_code();
        }
    };

    if let Err(err) = install_console_ctrl_handler() {
        let _ = writeln!(
            std::io::stderr(),
            "{}",
            serde_json::json!({
                "event": "daemon_failed_closed",
                "error": err,
            })
        );
        return err.exit_code();
    }

    let pid = std::process::id();
    let started_at_unix_ms = match current_process_started_at_unix_ms() {
        Ok(ts) => ts,
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                serde_json::json!({
                    "event": "daemon_failed_closed",
                    "error": err,
                })
            );
            return err.exit_code();
        }
    };

    let config = DaemonConfig {
        mode: match args.mode {
            ModeArg::Auto => DaemonMode::Auto,
            ModeArg::Explicit => DaemonMode::Explicit,
        },
        idle_timeout_secs: args.idle_timeout_secs,
        ..DaemonConfig::default()
    };

    // Production TCB: statically inject the concrete Windows OS Singleton Adapter ONLY.
    let os_port = Arc::new(WindowsOsSingletonAdapter::new());
    let transport = Arc::new(NoopTransportHook);
    let clock = Arc::new(SystemClock);

    type FenceAttacher = Box<dyn FnOnce(&str, i64) + Send + Sync>;
    type RuntimeBundle = (Arc<dyn StoragePort>, Arc<dyn PlatformApi>, FenceAttacher);
    let app_slot: Arc<std::sync::Mutex<Option<Arc<PlatformApp>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let app_slot_open = Arc::clone(&app_slot);
    let open_runtime = Box::new(move |id: &ProfileIdentityRef| -> AppResult<RuntimeBundle> {
        let storage = Arc::new(SqliteStorage::open_verified_and_migrate(
            DatabaseConfig::for_path(id.canonical_db_path.clone()),
        )?);
        let app = Arc::new(
            PlatformApp::with_runtime(
                Arc::clone(&storage) as Arc<dyn StoragePort>,
                Arc::new(LocalFilesystemAdapter::new()),
                Arc::new(BuiltinToolExecutor::new()),
                Arc::new(MockAgentProvider::new()),
            )
            .with_execution_mode("LocalEngineDaemon (Windows Named Pipe IPC)"),
        );
        *app_slot_open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&app));

        let storage_for_fence = Arc::clone(&storage);
        let attach_fence = Box::new(move |owner_id: &str, fencing_token: i64| {
            storage_for_fence.attach_singleton_fence(owner_id, fencing_token);
        });
        Ok((storage, app, attach_fence))
    });

    // NB-01: Execute idempotent catalog seeding inside boot() Step 10.5 BEFORE start_serving/Ready.
    let app_slot_seed = Arc::clone(&app_slot);
    let seed_runtime: SeedRuntimeFn = Box::new(move || {
        if let Some(app) = app_slot_seed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            app.seed_builtin_catalog(
                &BuiltinToolExecutor::builtin_tool_definitions(),
                &MockAgentProvider::default_provider_profiles(),
            )?;
        }
        Ok(())
    });

    let mut session = match OwnedDaemonSession::boot_with_hooks(
        config,
        identity.as_ref_dto(),
        pid,
        started_at_unix_ms,
        os_port,
        transport,
        clock,
        None,
        Some(&CONSOLE_SHUTDOWN_SIGNAL),
        Some(seed_runtime),
        open_runtime,
    ) {
        Ok(sess) => sess,
        Err(fail) => {
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                serde_json::json!({
                    "event": "daemon_boot_aborted",
                    "state": format!("{:?}", fail.state),
                    "error": fail.error,
                    "cleanup_errors": fail.cleanup_errors,
                })
            );
            return fail.error.exit_code();
        }
    };

    // Emit single non-secret JSON readiness marker for parent process observation (AFTER seed + Ready).
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "event": "daemon_ready",
            "instance_id": session.instance_id(),
            "pid": pid,
            "fencing_token": session.fencing_token(),
            "profile_hash": identity.profile_hash,
        })
    );
    let _ = std::io::stdout().flush();

    let final_state = session.run_until_stopped_with_signal(Some(&CONSOLE_SHUTDOWN_SIGNAL));
    let runtime_diagnostics = session.runtime_diagnostics();
    let cleanup_errors = session.cleanup_errors();
    if !runtime_diagnostics.is_empty()
        || !cleanup_errors.is_empty()
        || final_state == DaemonState::FailedClosed
    {
        let cleanup_categories: Vec<&'static str> = cleanup_errors
            .iter()
            .map(|e| project_cleanup_error_category(e))
            .collect();
        let projected_diagnostics: Vec<serde_json::Value> = runtime_diagnostics
            .iter()
            .map(|d| {
                serde_json::json!({
                    "source": d.source,
                    "error_category": d.error_category,
                    "error_code": d.error_code,
                    "summary": d.summary,
                    "occurred_at": d.occurred_at,
                    "occurrences": d.occurrences,
                    "superseded_by_drain": d.superseded_by_drain,
                })
            })
            .collect();
        let event_name = if final_state == DaemonState::FailedClosed {
            "daemon_failed_closed"
        } else {
            "daemon_exited_with_diagnostics"
        };
        let _ = writeln!(
            std::io::stderr(),
            "{}",
            serde_json::json!({
                "event": event_name,
                "state": format!("{final_state:?}"),
                "instance_id": session.instance_id(),
                "cleanup_error_count": cleanup_errors.len(),
                "cleanup_error_categories": cleanup_categories,
                "runtime_diagnostics": projected_diagnostics,
            })
        );
        let _ = std::io::stderr().flush();
    }

    match final_state {
        DaemonState::Stopped => 0,
        DaemonState::FailedClosed => 1,
        _ => 1,
    }
}

fn main() -> ExitCode {
    let args = DaemonCliArgs::parse();
    ExitCode::from(run_daemon(args))
}
