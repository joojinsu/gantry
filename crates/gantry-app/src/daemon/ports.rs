use std::path::{Path, PathBuf};
use std::sync::Arc;

use gantry_domain::UtcTimestamp;

use crate::error::AppResult;
use crate::service::PlatformApi;

/// Result of OS-level process liveness inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessLiveness {
    Alive,
    Dead,
    Uncertain,
}

/// Canonical profile identity metadata produced by `gantry-adapters::ProfileIdentity`
/// and passed to OS singleton and transport layers. Never contains secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileIdentityRef {
    pub profile_hash: String,
    pub canonical_db_path: PathBuf,
    pub runtime_dir: PathBuf,
    pub lock_file_path: PathBuf,
    pub mutex_name: String,
    pub pipe_name: String,
    pub db_path_sha256: String,
}

/// Deterministic clock abstraction allowing virtual-clock testing of 15-minute idle TTL
/// and 30-second drain timeout without real-time sleeps.
pub trait ClockPort: Send + Sync {
    fn now_utc(&self) -> UtcTimestamp;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl ClockPort for SystemClock {
    fn now_utc(&self) -> UtcTimestamp {
        UtcTimestamp::now()
    }
}

/// Thread-affine OS singleton guard (`!Send`, `!Sync`).
///
/// Windows `ReleaseMutex` must execute on the exact thread that acquired the mutex;
/// `OsSingletonGuard` deliberately omits `Send` and `Sync` auto-traits.
///
/// ```compile_fail
/// fn require_send<T: Send>() {}
/// require_send::<Box<dyn gantry_app::OsSingletonGuard>>();
/// ```
///
/// ```compile_fail
/// fn require_sync<T: Sync>() {}
/// require_sync::<Box<dyn gantry_app::OsSingletonGuard>>();
/// ```
pub trait OsSingletonGuard {
    fn profile_hash(&self) -> &str;
    fn lock_file_path(&self) -> &Path;
    fn release(self: Box<Self>) -> AppResult<()>;
}

pub enum SingletonAcquireOutcome {
    Acquired {
        guard: Box<dyn OsSingletonGuard>,
        prior_abandoned_crash: bool,
    },
    AlreadyHeldByLiveDaemon,
}

/// Transport- and OS-neutral singleton acquisition and OS process liveness port.
///
/// Trust Boundary (TCB): Production binaries (`apps/daemon`) statically inject
/// `gantry_adapters::WindowsOsSingletonAdapter`. Mock implementations belong strictly in `tests/`.
pub trait OsSingletonPort: Send + Sync {
    fn acquire_profile_singleton(
        &self,
        identity: &ProfileIdentityRef,
        instance_id: &str,
        pid: u32,
    ) -> AppResult<SingletonAcquireOutcome>;

    fn verify_process_liveness(&self, pid: u32, started_at_unix_ms: Option<i64>)
        -> ProcessLiveness;
}

/// Boot metadata handed to `DaemonTransportHook::bind_endpoint` before SQLite is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonBootContext {
    pub identity: ProfileIdentityRef,
    pub instance_id: String,
    pub pid: u32,
    pub started_at: UtcTimestamp,
}

/// Safe, secret-free runtime status summary exposed over `DaemonControlHandle`
/// for `engine_status` responses (explicitly excludes `fencing_token`,
/// `ownership_gate`, `DbReleaseGatePhase`, raw diagnostic strings, paths, and secrets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonStatusSnapshot {
    pub mode: crate::daemon::DaemonMode,
    pub state: crate::daemon::DaemonState,
    pub shutdown_phase: crate::daemon::ShutdownPhase,
    pub instance_id: String,
    pub profile_hash: String,
    pub pid: u32,
    pub connected_clients: usize,
    pub in_flight_work: usize,
    pub active_workers: usize,
    pub runtime_diagnostic_count: usize,
}

/// Control handle exposed by the daemon runtime to the transport serving layer (Phase B-2).
pub trait DaemonControlHandle: Send + Sync {
    fn state(&self) -> crate::daemon::DaemonState;
    fn shutdown_phase(&self) -> crate::daemon::ShutdownPhase;
    fn instance_id(&self) -> &str;
    fn profile_hash(&self) -> &str;
    fn singleton_fencing_token(&self) -> i64;
    fn platform_api(&self) -> Arc<dyn PlatformApi>;
    fn latest_event_seq(&self) -> AppResult<i64>;
    fn record_client_connected(&self) -> usize;
    fn record_client_disconnected(&self) -> usize;
    fn record_engine_activity(&self);
    fn try_admit_work(&self) -> AppResult<crate::daemon::WorkAdmissionGuard>;
    /// Submits or coalesces a canonical shutdown request without performing blocking cleanup inline.
    ///
    /// Returns `Ok(ShutdownOutcome::RequestAccepted)` when queued or coalesced; `DrainCompleted`
    /// and `StoppedCleanly` are reached only later inside the daemon lifecycle loop after
    /// quiescence and canonical cleanup succeed.
    fn request_shutdown(
        &self,
        mode: crate::daemon::ShutdownMode,
    ) -> AppResult<crate::daemon::ShutdownOutcome>;

    /// Returns a bounded, secret-free daemon status snapshot for IPC `engine_status`.
    fn status_snapshot(&self) -> DaemonStatusSnapshot;

    /// Inspects a `PlatformApi` error and escalates fatal singleton fencing errors without
    /// leaking secrets or accessing `ownership_gate` directly from outside `gantry-app`.
    fn notify_if_fatal_fencing(&self, err: &crate::error::AppError);

    /// Escalates an incomplete/unconfirmed transport teardown (`TeardownReport::Incomplete`)
    /// so `OwnedDaemonSession::cleanup_canonical()` skips heartbeat join, seals/skips DB
    /// singleton release, retains OS Mutex/`LockFileEx` handles, and forces `FailedClosed`.
    fn signal_transport_teardown_incomplete(&self, error_code: &str, summary: &str);
}

/// Two-stage transport boundary reconciling early pipe reservation (`bind_endpoint`) with
/// post-recovery readiness publication (`start_serving`). All cleanup calls must be idempotent.
pub trait DaemonTransportHook: Send + Sync {
    /// Step 5: Reserve/bind endpoint after OS singleton guard and before opening SQLite.
    /// Must NOT accept client requests yet.
    fn bind_endpoint(&self, ctx: &DaemonBootContext) -> AppResult<()>;

    /// Step 11: Publish discovery metadata and begin accepting client connections ONLY after
    /// SQLite integrity, singleton claim, and startup recovery have completed.
    fn start_serving(&self, control: Arc<dyn DaemonControlHandle>) -> AppResult<()>;

    /// Enter draining mode: reject new mutating/start operations.
    fn begin_draining(&self);

    /// Abort draining (e.g., 30s timeout or uncertain quiescence) and return to Ready acceptance.
    fn resume_ready(&self);

    /// Idempotent teardown across all shutdown and `FailedClosed` paths.
    fn stop_and_cleanup(&self);
}

/// Phase B-1 no-op transport hook used before Phase B-2 Named Pipe implementation.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopTransportHook;

impl DaemonTransportHook for NoopTransportHook {
    fn bind_endpoint(&self, _ctx: &DaemonBootContext) -> AppResult<()> {
        Ok(())
    }

    fn start_serving(&self, _control: Arc<dyn DaemonControlHandle>) -> AppResult<()> {
        Ok(())
    }

    fn begin_draining(&self) {}

    fn resume_ready(&self) {}

    fn stop_and_cleanup(&self) {}
}
