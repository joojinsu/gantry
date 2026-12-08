use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, ValueEnum};
use gantry_adapters::{
    current_process_started_at_unix_ms, BuiltinToolExecutor, LocalFilesystemAdapter,
    LocalGitAdapter, LocalProcessExecutor, MockAgentProvider, ProfileIdentity,
    WindowsOsSingletonAdapter,
};
use gantry_app::daemon::{project_safe_error, ExternalStopSignal, SeedRuntimeFn};
use gantry_app::{
    AppResult, DaemonConfig, DaemonMode, DaemonState, OwnedDaemonSession, PlatformApi, PlatformApp,
    ProfileIdentityRef, StoragePort, SystemClock,
};
use gantry_ipc::{RuntimeDaemonMode, WindowsNamedPipeTransportHook};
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
        "OTHER"
    }
}

fn build_boot_failure_stderr_json(
    event: &'static str,
    stage: &'static str,
    state: DaemonState,
    err: &gantry_app::AppError,
    cleanup_errors: &[String],
) -> serde_json::Value {
    let safe = project_safe_error(err);
    let cleanup_categories: Vec<&'static str> = cleanup_errors
        .iter()
        .map(|e| project_cleanup_error_category(e))
        .collect();
    serde_json::json!({
        "event": event,
        "stage": stage,
        "state": format!("{state:?}"),
        "error_category": safe.error_category,
        "error_code": safe.error_code,
        "summary": safe.summary,
        "cleanup_error_count": cleanup_errors.len(),
        "cleanup_error_categories": cleanup_categories,
    })
}

fn emit_boot_failure_stderr_json(
    event: &'static str,
    stage: &'static str,
    state: DaemonState,
    err: &gantry_app::AppError,
    cleanup_errors: &[String],
) {
    let payload = build_boot_failure_stderr_json(event, stage, state, err, cleanup_errors);
    let _ = writeln!(std::io::stderr(), "{payload}");
    let _ = std::io::stderr().flush();
}

fn run_daemon(args: DaemonCliArgs) -> u8 {
    let identity = match ProfileIdentity::resolve(args.db, args.profile.as_deref()) {
        Ok(id) => id,
        Err(err) => {
            emit_boot_failure_stderr_json(
                "daemon_failed_closed",
                "profile_resolve",
                DaemonState::FailedClosed,
                &err,
                &[],
            );
            return err.exit_code();
        }
    };

    if let Err(err) = install_console_ctrl_handler() {
        emit_boot_failure_stderr_json(
            "daemon_failed_closed",
            "console_handler",
            DaemonState::FailedClosed,
            &err,
            &[],
        );
        return err.exit_code();
    }

    let pid = std::process::id();
    let started_at_unix_ms = match current_process_started_at_unix_ms() {
        Ok(ts) => ts,
        Err(err) => {
            emit_boot_failure_stderr_json(
                "daemon_failed_closed",
                "process_start_time",
                DaemonState::FailedClosed,
                &err,
                &[],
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

    // Production TCB: statically inject the concrete Windows OS Singleton Adapter + Named Pipe Transport.
    let os_port = Arc::new(WindowsOsSingletonAdapter::new());
    let runtime_mode = match args.mode {
        ModeArg::Auto => RuntimeDaemonMode::Auto,
        ModeArg::Explicit => RuntimeDaemonMode::Explicit,
    };
    let transport = match WindowsNamedPipeTransportHook::new(runtime_mode) {
        Ok(hook) => Arc::new(hook),
        Err(err) => {
            emit_boot_failure_stderr_json(
                "daemon_failed_closed",
                "transport_init",
                DaemonState::FailedClosed,
                &err,
                &[],
            );
            return err.exit_code();
        }
    };
    let transport_for_teardown = Arc::clone(&transport);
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
            .with_mvp_adapters(
                Arc::new(LocalProcessExecutor::new()),
                Arc::new(LocalGitAdapter::new()),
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
            emit_boot_failure_stderr_json(
                "daemon_boot_aborted",
                "session_boot",
                fail.state,
                &fail.error,
                &fail.cleanup_errors,
            );
            if transport_for_teardown.has_incomplete_teardown() {
                let _ = std::io::stderr().flush();
                terminate_process_incomplete_exit();
            }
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
    let incomplete_terminal_exit = session.is_os_guard_retained_incomplete()
        || transport_for_teardown.has_incomplete_teardown();
    if incomplete_terminal_exit {
        // Leak retained OS guard (Named Mutex + LockFileEx) & unjoined heartbeat handle cleanly
        // prior to best-effort diagnostic flush and TerminateProcess(GetCurrentProcess(), 1).
        session.leak_retained_terminal_handles_for_process_exit();
    }

    let runtime_diagnostics = session.runtime_diagnostics();
    let cleanup_errors = session.cleanup_errors();
    if !runtime_diagnostics.is_empty()
        || !cleanup_errors.is_empty()
        || final_state == DaemonState::FailedClosed
        || incomplete_terminal_exit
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
        let event_name = if final_state == DaemonState::FailedClosed || incomplete_terminal_exit {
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

    if incomplete_terminal_exit {
        terminate_process_incomplete_exit();
    }

    match final_state {
        DaemonState::Stopped => 0,
        DaemonState::FailedClosed => 1,
        _ => 1,
    }
}

fn terminate_process_incomplete_exit() -> ! {
    #[cfg(target_os = "windows")]
    unsafe {
        windows_sys::Win32::System::Threading::TerminateProcess(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            1,
        );
    }
    #[allow(unreachable_code)]
    std::process::exit(1);
}

fn main() -> ExitCode {
    let args = DaemonCliArgs::parse();
    ExitCode::from(run_daemon(args))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use gantry_app::AppError;

    use super::*;

    fn allowed_boot_stderr_keys() -> BTreeSet<&'static str> {
        [
            "event",
            "stage",
            "state",
            "error_category",
            "error_code",
            "summary",
            "cleanup_error_count",
            "cleanup_error_categories",
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn reaud04_boot_failure_stderr_json_allowlist_and_secret_redaction() {
        let sensitive = "C:\\Users\\alice\\runtime.db SELECT * FROM execution_locks daemon:secret:pid:4242:ts:99 BAD!!";
        let stages = [
            (
                "daemon_failed_closed",
                "profile_resolve",
                DaemonState::FailedClosed,
                AppError::Configuration {
                    message: format!("invalid profile at {sensitive}"),
                },
                vec![],
                "configuration",
                "CONFIGURATION_ERROR",
            ),
            (
                "daemon_failed_closed",
                "console_handler",
                DaemonState::FailedClosed,
                AppError::Configuration {
                    message: format!("SetConsoleCtrlHandler failed: {sensitive}"),
                },
                vec![],
                "configuration",
                "CONFIGURATION_ERROR",
            ),
            (
                "daemon_failed_closed",
                "process_start_time",
                DaemonState::FailedClosed,
                AppError::Configuration {
                    message: format!("GetProcessTimes failed: {sensitive}"),
                },
                vec![],
                "configuration",
                "CONFIGURATION_ERROR",
            ),
            (
                "daemon_boot_aborted",
                "session_boot",
                DaemonState::FailedClosed,
                AppError::Conflict {
                    kind: "SINGLETON_OWNER_ALIVE".to_string(),
                    message: format!("alive owner {sensitive}"),
                },
                vec![
                    format!("db singleton in-place release failed: {sensitive}"),
                    format!("unexpected cleanup failure at {sensitive}"),
                ],
                "conflict",
                "SINGLETON_OWNER_ALIVE",
            ),
        ];

        let allow = allowed_boot_stderr_keys();
        for (event, stage, state, err, cleanup, exp_cat, exp_code) in &stages {
            let val = build_boot_failure_stderr_json(event, stage, *state, err, cleanup);
            let obj = val.as_object().expect("stderr json must be object");
            let keys: BTreeSet<&str> = obj.keys().map(|k| k.as_str()).collect();
            assert_eq!(keys, allow, "stage={stage}");
            assert_eq!(obj["event"], *event);
            assert_eq!(obj["stage"], *stage);
            assert_eq!(obj["state"], format!("{state:?}"));
            assert_eq!(obj["error_category"], *exp_cat);
            assert_eq!(obj["error_code"], *exp_code);
            assert_eq!(obj["cleanup_error_count"], cleanup.len());

            let serialized = serde_json::to_string(&val).unwrap();
            assert!(!serialized.contains("runtime.db"), "{serialized}");
            assert!(!serialized.contains("C:\\Users"), "{serialized}");
            assert!(!serialized.contains("SELECT"), "{serialized}");
            assert!(!serialized.contains("pid:4242"), "{serialized}");
            assert!(!serialized.contains("BAD!!"), "{serialized}");
        }

        // Verify uncategorized cleanup error maps strictly to "OTHER".
        assert_eq!(
            project_cleanup_error_category("arbitrary internal failure at C:\\secret\\runtime.db"),
            "OTHER"
        );
    }
}
