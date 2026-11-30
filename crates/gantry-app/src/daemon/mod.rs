pub mod ports;
pub mod recovery;
pub mod singleton;

use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use gantry_domain::{CorrelationId, UtcTimestamp};

use crate::commands::RequestContext;
use crate::error::{AppError, AppResult};
use crate::ports::{ExecutionLockInfo, StoragePort, SINGLETON_LOCK_KEY};
use crate::service::PlatformApi;

pub use ports::{
    ClockPort, DaemonBootContext, DaemonControlHandle, DaemonTransportHook, NoopTransportHook,
    OsSingletonGuard, OsSingletonPort, ProcessLiveness, ProfileIdentityRef,
    SingletonAcquireOutcome, SystemClock,
};
pub use recovery::{StartupRecoveryCoordinator, StartupRecoveryReport};
pub use singleton::{
    ClaimedSingletonLease, DaemonOwnerId, HeartbeatHandle, SingletonCoordinator,
    VerifiedDeadOwnerProof,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonMode {
    Auto,
    Explicit,
}

/// Configuration for the Phase B-1 daemon runtime.
/// Timeout overrides are strictly restricted to this documented configuration contract;
/// undocumented environment variables are never consulted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonConfig {
    pub mode: DaemonMode,
    pub idle_timeout_secs: u64,
    pub singleton_ttl_secs: i64,
    pub heartbeat_interval_secs: u64,
    pub drain_poll_ms: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            mode: DaemonMode::Explicit,
            idle_timeout_secs: 900, // 15 minutes (OQ-M05-03)
            singleton_ttl_secs: 30,
            heartbeat_interval_secs: 10,
            drain_poll_ms: 50,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonState {
    Starting,
    Recovering,
    Ready,
    Draining,
    Stopped,
    FailedClosed,
}

impl DaemonState {
    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Starting, Self::Recovering)
                | (Self::Starting, Self::Stopped)
                | (Self::Starting, Self::FailedClosed)
                | (Self::Recovering, Self::Ready)
                | (Self::Recovering, Self::Stopped)
                | (Self::Recovering, Self::FailedClosed)
                | (Self::Ready, Self::Draining)
                | (Self::Ready, Self::Stopped)
                | (Self::Ready, Self::FailedClosed)
                | (Self::Draining, Self::Ready)
                | (Self::Draining, Self::Stopped)
                | (Self::Draining, Self::FailedClosed)
        )
    }

    pub fn transition_to(self, next: Self) -> AppResult<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(AppError::Conflict {
                kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                message: format!("cannot transition daemon state from {self:?} to {next:?}"),
            })
        }
    }
}

/// Shutdown modes permitted under OQ-M05-02 (`--force-stop` is intentionally absent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownMode {
    RefuseIfBusy,
    Drain { timeout_secs: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownOutcome {
    StoppedCleanly,
    DrainCompleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonControlEvent {
    Shutdown(ShutdownMode),
    HeartbeatLost(String),
    FatalStorageFencing(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbSingletonOwnership {
    NotHeld,
    VerifiedOwned,
    LostOrUncertain,
}

struct SharedControlState {
    instance_id: String,
    profile_hash: String,
    fencing_token: i64,
    owner_id: String,
    state: Mutex<DaemonState>,
    connected_clients: AtomicUsize,
    active_workers: AtomicUsize,
    last_activity_utc: Mutex<UtcTimestamp>,
    early_shutdown_requested: AtomicBool,
    storage: Arc<dyn StoragePort>,
    api: Arc<dyn PlatformApi>,
    clock: Arc<dyn ClockPort>,
    control_tx: Sender<DaemonControlEvent>,
}

/// Thread-safe handle exposed to B-2 transport listeners and signal handlers.
#[derive(Clone)]
pub struct DaemonControlRef {
    inner: Arc<SharedControlState>,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DaemonControlRef>();
    assert_send_sync::<Arc<dyn DaemonControlHandle>>();
};

impl DaemonControlRef {
    pub fn set_active_workers(&self, count: usize) {
        self.inner.active_workers.store(count, Ordering::SeqCst);
        self.record_engine_activity();
    }

    pub fn active_workers(&self) -> usize {
        self.inner.active_workers.load(Ordering::SeqCst)
    }

    pub fn connected_clients(&self) -> usize {
        self.inner.connected_clients.load(Ordering::SeqCst)
    }

    pub fn owner_id(&self) -> &str {
        &self.inner.owner_id
    }

    pub fn signal_fatal_fencing(&self, reason: impl Into<String>) {
        let _ = self
            .inner
            .control_tx
            .send(DaemonControlEvent::FatalStorageFencing(reason.into()));
    }

    pub fn request_early_or_runtime_shutdown(&self, mode: ShutdownMode) {
        self.inner
            .early_shutdown_requested
            .store(true, Ordering::SeqCst);
        let _ = self
            .inner
            .control_tx
            .send(DaemonControlEvent::Shutdown(mode));
    }

    fn current_state(&self) -> DaemonState {
        *self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_state(&self, next: DaemonState) -> AppResult<()> {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = guard.transition_to(next)?;
        Ok(())
    }

    fn check_quiescent(&self) -> AppResult<Result<(), String>> {
        let workers = self.inner.active_workers.load(Ordering::SeqCst);
        if workers > 0 {
            return Ok(Err(format!("{workers} active worker(s) still running")));
        }
        let now = self.inner.clock.now_utc();
        let locks: Vec<ExecutionLockInfo> = self.inner.storage.list_execution_locks()?;
        for lock in locks {
            if lock.resource_key == SINGLETON_LOCK_KEY {
                continue;
            }
            let expires_at = UtcTimestamp::parse_rfc3339(&lock.expires_at).map_err(|err| {
                AppError::Conflict {
                    kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                    message: format!(
                        "cannot prove quiescence for lock '{}' with malformed expires_at '{}': {err}",
                        lock.resource_key, lock.expires_at
                    ),
                }
            })?;
            if expires_at >= now {
                return Ok(Err(format!(
                    "active non-singleton lock '{}' held by '{}' until {}",
                    lock.resource_key, lock.owner_id, lock.expires_at
                )));
            }
        }
        Ok(Ok(()))
    }
}

impl DaemonControlHandle for DaemonControlRef {
    fn state(&self) -> DaemonState {
        self.current_state()
    }

    fn instance_id(&self) -> &str {
        &self.inner.instance_id
    }

    fn profile_hash(&self) -> &str {
        &self.inner.profile_hash
    }

    fn singleton_fencing_token(&self) -> i64 {
        self.inner.fencing_token
    }

    fn platform_api(&self) -> Arc<dyn PlatformApi> {
        Arc::clone(&self.inner.api)
    }

    fn latest_event_seq(&self) -> AppResult<i64> {
        let ctx = RequestContext::for_system_recovery(format!("daemon:{}", self.inner.instance_id));
        let poll = self.inner.api.poll_events(&ctx, None, i64::MAX, 0)?;
        Ok(poll.latest_seq)
    }

    fn record_client_connected(&self) -> usize {
        let count = self.inner.connected_clients.fetch_add(1, Ordering::SeqCst) + 1;
        let now = self.inner.clock.now_utc();
        *self
            .inner
            .last_activity_utc
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
        count
    }

    fn record_client_disconnected(&self) -> usize {
        let prev = self
            .inner
            .connected_clients
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            })
            .unwrap_or(0);
        let now = self.inner.clock.now_utc();
        *self
            .inner
            .last_activity_utc
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
        prev.saturating_sub(1)
    }

    fn record_engine_activity(&self) {
        let now = self.inner.clock.now_utc();
        *self
            .inner
            .last_activity_utc
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
    }

    fn request_shutdown(&self, mode: ShutdownMode) -> AppResult<ShutdownOutcome> {
        match mode {
            ShutdownMode::RefuseIfBusy => match self.check_quiescent()? {
                Ok(()) => {
                    self.inner
                        .control_tx
                        .send(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                        .map_err(|err| AppError::Conflict {
                            kind: "DAEMON_CONTROL_CHANNEL_CLOSED".to_string(),
                            message: err.to_string(),
                        })?;
                    Ok(ShutdownOutcome::StoppedCleanly)
                }
                Err(reason) => Err(AppError::Conflict {
                    kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                    message: format!("refusing daemon shutdown while active work exists: {reason}"),
                }),
            },
            ShutdownMode::Drain { timeout_secs } => {
                let st = self.current_state();
                if st != DaemonState::Ready && st != DaemonState::Draining {
                    return Err(AppError::Conflict {
                        kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                        message: format!("cannot start drain from state {st:?}"),
                    });
                }
                self.inner
                    .control_tx
                    .send(DaemonControlEvent::Shutdown(ShutdownMode::Drain {
                        timeout_secs,
                    }))
                    .map_err(|err| AppError::Conflict {
                        kind: "DAEMON_CONTROL_CHANNEL_CLOSED".to_string(),
                        message: err.to_string(),
                    })?;
                Ok(ShutdownOutcome::DrainCompleted)
            }
        }
    }
}

/// Callback invoked after OS Singleton + `bind_endpoint()` succeed, returning initialized
/// storage + `PlatformApi` and wiring the storage-level singleton fence.
pub type OpenVerifiedRuntimeFn = Box<
    dyn FnOnce(
        &ProfileIdentityRef,
    ) -> AppResult<(
        Arc<dyn StoragePort>,
        Arc<dyn PlatformApi>,
        Box<dyn FnOnce(&str, i64) + Send + Sync>,
    )>,
>;

/// Main-thread-affine daemon runtime session (`!Send`, `!Sync`).
///
/// ```compile_fail
/// fn require_send<T: Send>() {}
/// require_send::<gantry_app::OwnedDaemonSession>();
/// ```
///
/// ```compile_fail
/// fn require_sync<T: Sync>() {}
/// require_sync::<gantry_app::OwnedDaemonSession>();
/// ```
pub struct OwnedDaemonSession {
    config: DaemonConfig,
    identity: ProfileIdentityRef,
    owner_id: String,
    fencing_token: i64,
    db_ownership: DbSingletonOwnership,
    os_guard: Option<Box<dyn OsSingletonGuard>>,
    transport: Arc<dyn DaemonTransportHook>,
    storage: Option<Arc<dyn StoragePort>>,
    clock: Arc<dyn ClockPort>,
    heartbeat: Option<HeartbeatHandle>,
    control: Option<DaemonControlRef>,
    control_rx: Receiver<DaemonControlEvent>,
    recovery_report: Option<StartupRecoveryReport>,
    cleanup_errors: Vec<String>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl OwnedDaemonSession {
    /// Executes the 12-step Phase B-1 startup sequence on the calling main thread:
    /// 1. Starting
    /// 2. Profile Identity validated
    /// 3. OS Mutex + 4. LockFileEx (via `os_port.acquire_profile_singleton`)
    /// 5. `transport.bind_endpoint()` BEFORE opening SQLite
    /// 6. Open verified SQLite (`PRAGMA quick_check` before migration)
    /// 7. `SingletonCoordinator::claim_singleton` + attach DB write fence
    /// 8. Spawn Heartbeat thread
    /// 9. Transition to `Recovering`
    /// 10. Startup Recovery (fail closed on unexpired/malformed non-singleton lock)
    /// 11. `transport.start_serving(control)`
    /// 12. Transition to `Ready`
    #[allow(clippy::too_many_arguments)]
    pub fn boot(
        config: DaemonConfig,
        identity: ProfileIdentityRef,
        pid: u32,
        started_at_unix_ms: i64,
        os_port: Arc<dyn OsSingletonPort>,
        transport: Arc<dyn DaemonTransportHook>,
        clock: Arc<dyn ClockPort>,
        early_shutdown_signal: Option<Arc<AtomicBool>>,
        open_runtime: OpenVerifiedRuntimeFn,
    ) -> Result<Self, BootFailure> {
        let instance_id = format!("ins_{}", CorrelationId::new());
        let (control_tx, control_rx) = mpsc::channel();
        let started_at = clock.now_utc();
        let mut session = Self {
            config: config.clone(),
            identity: identity.clone(),
            owner_id: DaemonOwnerId::new(&instance_id, pid, started_at_unix_ms).format_owner_id(),
            fencing_token: 0,
            db_ownership: DbSingletonOwnership::NotHeld,
            os_guard: None,
            transport,
            storage: None,
            clock: Arc::clone(&clock),
            heartbeat: None,
            control: None,
            control_rx,
            recovery_report: None,
            cleanup_errors: Vec::new(),
            _not_send_sync: PhantomData,
        };

        let check_early_shutdown = || -> bool {
            early_shutdown_signal
                .as_ref()
                .map(|flag| flag.load(Ordering::SeqCst))
                .unwrap_or(false)
        };

        // Step 3 & 4: Acquire OS Mutex + LockFileEx on the owning main thread.
        let guard = match os_port.acquire_profile_singleton(&identity, &instance_id, pid) {
            Ok(SingletonAcquireOutcome::Acquired { guard, .. }) => guard,
            Ok(SingletonAcquireOutcome::AlreadyHeldByLiveDaemon) => {
                return Err(BootFailure {
                    state: DaemonState::Stopped,
                    error: AppError::Conflict {
                        kind: "SINGLETON_ALREADY_HELD".to_string(),
                        message: format!("another daemon owns profile '{}'", identity.profile_hash),
                    },
                    cleanup_errors: Vec::new(),
                });
            }
            Err(err) => {
                return Err(BootFailure {
                    state: DaemonState::FailedClosed,
                    error: err,
                    cleanup_errors: Vec::new(),
                });
            }
        };
        session.os_guard = Some(guard);

        // Step 5: Bind transport endpoint BEFORE touching SQLite.
        let boot_ctx = DaemonBootContext {
            identity: identity.clone(),
            instance_id: instance_id.clone(),
            pid,
            started_at,
        };
        if let Err(err) = session.transport.bind_endpoint(&boot_ctx) {
            session.cleanup_canonical(DaemonState::FailedClosed);
            return Err(BootFailure {
                state: DaemonState::FailedClosed,
                error: err,
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        if check_early_shutdown() {
            session.cleanup_canonical(DaemonState::Stopped);
            return Err(BootFailure {
                state: DaemonState::Stopped,
                error: AppError::Conflict {
                    kind: "EARLY_SHUTDOWN".to_string(),
                    message: "shutdown requested before Ready".to_string(),
                },
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        // Step 6: Open verified SQLite storage & PlatformApi.
        let (storage, api, attach_fence) = match open_runtime(&identity) {
            Ok(v) => v,
            Err(err) => {
                session.cleanup_canonical(DaemonState::FailedClosed);
                return Err(BootFailure {
                    state: DaemonState::FailedClosed,
                    error: err,
                    cleanup_errors: session.cleanup_errors.clone(),
                });
            }
        };
        session.storage = Some(Arc::clone(&storage));

        // Step 7: Singleton claim via two-level sealed SingletonCoordinator.
        let coordinator = SingletonCoordinator::new(
            Arc::clone(&storage),
            Arc::clone(&os_port),
            Arc::clone(&clock),
        );
        let owner_spec = DaemonOwnerId::new(&instance_id, pid, started_at_unix_ms);
        let lease = match coordinator.claim_singleton(&owner_spec, config.singleton_ttl_secs) {
            Ok(l) => l,
            Err(err) => {
                session.cleanup_canonical(DaemonState::FailedClosed);
                return Err(BootFailure {
                    state: DaemonState::FailedClosed,
                    error: err,
                    cleanup_errors: session.cleanup_errors.clone(),
                });
            }
        };
        session.fencing_token = lease.fencing_token;
        session.db_ownership = DbSingletonOwnership::VerifiedOwned;
        attach_fence(&lease.owner_id, lease.fencing_token);

        let control = DaemonControlRef {
            inner: Arc::new(SharedControlState {
                instance_id: instance_id.clone(),
                profile_hash: identity.profile_hash.clone(),
                fencing_token: lease.fencing_token,
                owner_id: lease.owner_id.clone(),
                state: Mutex::new(DaemonState::Starting),
                connected_clients: AtomicUsize::new(0),
                active_workers: AtomicUsize::new(0),
                last_activity_utc: Mutex::new(clock.now_utc()),
                early_shutdown_requested: AtomicBool::new(false),
                storage: Arc::clone(&storage),
                api: Arc::clone(&api),
                clock: Arc::clone(&clock),
                control_tx: control_tx.clone(),
            }),
        };
        session.control = Some(control.clone());

        // Step 8: Start heartbeat renewal thread.
        let hb = match HeartbeatHandle::spawn(
            Arc::clone(&storage),
            Arc::clone(&clock),
            lease.owner_id,
            lease.fencing_token,
            config.singleton_ttl_secs,
            Duration::from_secs(config.heartbeat_interval_secs.max(1)),
            control_tx,
        ) {
            Ok(h) => h,
            Err(err) => {
                session.cleanup_canonical(DaemonState::FailedClosed);
                return Err(BootFailure {
                    state: DaemonState::FailedClosed,
                    error: err,
                    cleanup_errors: session.cleanup_errors.clone(),
                });
            }
        };
        session.heartbeat = Some(hb);

        // Step 9 & 10: Recovering -> Startup Recovery.
        if let Err(err) = control.set_state(DaemonState::Recovering) {
            session.cleanup_canonical(DaemonState::FailedClosed);
            return Err(BootFailure {
                state: DaemonState::FailedClosed,
                error: err,
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        if check_early_shutdown()
            || control
                .inner
                .early_shutdown_requested
                .load(Ordering::SeqCst)
        {
            let _ = control.set_state(DaemonState::Stopped);
            session.cleanup_canonical(DaemonState::Stopped);
            return Err(BootFailure {
                state: DaemonState::Stopped,
                error: AppError::Conflict {
                    kind: "EARLY_SHUTDOWN".to_string(),
                    message: "shutdown requested before Ready".to_string(),
                },
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        let recovery_report = match StartupRecoveryCoordinator::run_startup_recovery(
            &*storage,
            &*api,
            &*clock,
            &instance_id,
        ) {
            Ok(rep) => rep,
            Err(err) => {
                let _ = control.set_state(DaemonState::FailedClosed);
                session.cleanup_canonical(DaemonState::FailedClosed);
                return Err(BootFailure {
                    state: DaemonState::FailedClosed,
                    error: err,
                    cleanup_errors: session.cleanup_errors.clone(),
                });
            }
        };
        session.recovery_report = Some(recovery_report);

        if check_early_shutdown()
            || control
                .inner
                .early_shutdown_requested
                .load(Ordering::SeqCst)
        {
            let _ = control.set_state(DaemonState::Stopped);
            session.cleanup_canonical(DaemonState::Stopped);
            return Err(BootFailure {
                state: DaemonState::Stopped,
                error: AppError::Conflict {
                    kind: "EARLY_SHUTDOWN".to_string(),
                    message: "shutdown requested before Ready".to_string(),
                },
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        // Step 11: Publish readiness metadata & start serving AFTER recovery completes.
        let control_arc: Arc<dyn DaemonControlHandle> = Arc::new(control.clone());
        if let Err(err) = session.transport.start_serving(control_arc) {
            let _ = control.set_state(DaemonState::FailedClosed);
            session.cleanup_canonical(DaemonState::FailedClosed);
            return Err(BootFailure {
                state: DaemonState::FailedClosed,
                error: err,
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        // Step 12: Transition Recovering -> Ready.
        if let Err(err) = control.set_state(DaemonState::Ready) {
            session.cleanup_canonical(DaemonState::FailedClosed);
            return Err(BootFailure {
                state: DaemonState::FailedClosed,
                error: err,
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        Ok(session)
    }

    pub fn state(&self) -> DaemonState {
        self.control
            .as_ref()
            .map(DaemonControlRef::current_state)
            .unwrap_or(DaemonState::Stopped)
    }

    pub fn instance_id(&self) -> &str {
        self.control
            .as_ref()
            .map(|c| c.inner.instance_id.as_str())
            .unwrap_or("")
    }

    pub fn fencing_token(&self) -> i64 {
        self.fencing_token
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub fn identity(&self) -> &ProfileIdentityRef {
        &self.identity
    }

    pub fn recovery_report(&self) -> Option<&StartupRecoveryReport> {
        self.recovery_report.as_ref()
    }

    pub fn control_handle(&self) -> Option<DaemonControlRef> {
        self.control.clone()
    }

    pub fn cleanup_errors(&self) -> &[String] {
        &self.cleanup_errors
    }

    /// Evaluates whether an `Auto`-mode daemon has crossed its continuous idle timeout
    /// without connected clients and without non-quiescent engine activity.
    /// Does not keep the daemon resident solely for verified `WaitingApproval` or `Paused` states.
    pub fn check_idle_shutdown(&mut self) -> AppResult<Option<DaemonState>> {
        if self.config.mode != DaemonMode::Auto {
            return Ok(None);
        }
        let Some(control) = self.control.as_ref() else {
            return Ok(None);
        };
        if control.current_state() != DaemonState::Ready {
            return Ok(None);
        }
        if control.connected_clients() > 0 {
            return Ok(None);
        }
        let now = self.clock.now_utc();
        let last_activity = *control
            .inner
            .last_activity_utc
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let deadline = UtcTimestamp::from_datetime(
            last_activity.as_datetime()
                + ChronoDuration::seconds(self.config.idle_timeout_secs as i64),
        );
        if now < deadline {
            return Ok(None);
        }

        // Must verify there are no active workers or non-quiescent locks before stopping.
        match control.check_quiescent() {
            Ok(Ok(())) => {
                control.set_state(DaemonState::Draining)?;
                self.transport.begin_draining();
                control.set_state(DaemonState::Stopped)?;
                self.cleanup_canonical(DaemonState::Stopped);
                Ok(Some(DaemonState::Stopped))
            }
            Ok(Err(_)) | Err(_) => Ok(None),
        }
    }

    /// Processes a single pending control event if present, returning `Some(final_state)` if terminated.
    pub fn process_control_event(
        &mut self,
        event: DaemonControlEvent,
    ) -> AppResult<Option<DaemonState>> {
        match event {
            DaemonControlEvent::HeartbeatLost(reason)
            | DaemonControlEvent::FatalStorageFencing(reason) => {
                self.cleanup_errors.push(reason);
                self.db_ownership = DbSingletonOwnership::LostOrUncertain;
                if let Some(c) = self.control.as_ref() {
                    let _ = c.set_state(DaemonState::FailedClosed);
                }
                self.cleanup_canonical(DaemonState::FailedClosed);
                Ok(Some(DaemonState::FailedClosed))
            }
            DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy) => {
                let control = self.control.clone().expect("control initialized");
                match control.check_quiescent()? {
                    Ok(()) => {
                        control.set_state(DaemonState::Stopped)?;
                        self.cleanup_canonical(DaemonState::Stopped);
                        Ok(Some(DaemonState::Stopped))
                    }
                    Err(reason) => Err(AppError::Conflict {
                        kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                        message: format!(
                            "refusing daemon shutdown while active work exists: {reason}"
                        ),
                    }),
                }
            }
            DaemonControlEvent::Shutdown(ShutdownMode::Drain { timeout_secs }) => {
                let control = self.control.clone().expect("control initialized");
                control.set_state(DaemonState::Draining)?;
                self.transport.begin_draining();

                let deadline = UtcTimestamp::from_datetime(
                    self.clock.now_utc().as_datetime()
                        + ChronoDuration::seconds(timeout_secs as i64),
                );
                loop {
                    match control.check_quiescent() {
                        Ok(Ok(())) => {
                            control.set_state(DaemonState::Stopped)?;
                            self.cleanup_canonical(DaemonState::Stopped);
                            return Ok(Some(DaemonState::Stopped));
                        }
                        Ok(Err(reason)) => {
                            if self.clock.now_utc() >= deadline {
                                // OQ-M05-02: Never force-terminate on timeout or uncertainty.
                                control.set_state(DaemonState::Ready)?;
                                self.transport.resume_ready();
                                return Err(AppError::Conflict {
                                    kind: "ABORT_SHUTDOWN_UNCERTAIN".to_string(),
                                    message: format!(
                                        "drain timeout ({timeout_secs}s) expired before quiescence: {reason}; keeping daemon alive"
                                    ),
                                });
                            }
                            thread::sleep(Duration::from_millis(self.config.drain_poll_ms.max(1)));
                        }
                        Err(err) => {
                            // Lock / quiescence uncertain -> abort shutdown and keep daemon alive.
                            control.set_state(DaemonState::Ready)?;
                            self.transport.resume_ready();
                            return Err(AppError::Conflict {
                                kind: "ABORT_SHUTDOWN_UNCERTAIN".to_string(),
                                message: format!(
                                    "quiescence check failed ({err}); aborting shutdown and keeping daemon alive"
                                ),
                            });
                        }
                    }
                }
            }
        }
    }

    /// Runs the main-thread lifecycle loop until `Stopped` or `FailedClosed`, holding the
    /// thread-affine OS Mutex on this exact thread and releasing it cleanly at exit.
    pub fn run_until_stopped(&mut self, external_stop_flag: Option<&AtomicBool>) -> DaemonState {
        loop {
            if let Some(flag) = external_stop_flag {
                if flag.load(Ordering::SeqCst) {
                    let _ = self.process_control_event(DaemonControlEvent::Shutdown(
                        ShutdownMode::Drain { timeout_secs: 30 },
                    ));
                    if matches!(
                        self.state(),
                        DaemonState::Stopped | DaemonState::FailedClosed
                    ) {
                        return self.state();
                    }
                }
            }

            match self.control_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ev) => {
                    if let Ok(Some(final_state)) = self.process_control_event(ev) {
                        return final_state;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Ok(Some(final_state)) = self.check_idle_shutdown() {
                        return final_state;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.cleanup_canonical(DaemonState::FailedClosed);
                    return DaemonState::FailedClosed;
                }
            }
        }
    }

    /// Canonical 5-step teardown executed on the owning main thread:
    /// 1. Transport `stop_and_cleanup()` (idempotent)
    /// 2. Heartbeat `stop_and_join()`
    /// 3. DB Singleton CAS in-place release (ONLY when `VerifiedOwned` and normal/recovery stop)
    /// 4. LockFileEx Unlock + Handle Close + 5. OS Mutex ReleaseMutex + CloseHandle (via `os_guard.release`)
    pub fn shutdown_for_tests(&mut self) -> DaemonState {
        self.cleanup_canonical(DaemonState::Stopped);
        if let Some(c) = self.control.as_ref() {
            let _ = c.set_state(DaemonState::Stopped);
        }
        DaemonState::Stopped
    }

    fn cleanup_canonical(&mut self, target_terminal: DaemonState) {
        // 1. Transport cleanup (idempotent)
        self.transport.stop_and_cleanup();

        // 2. Heartbeat thread stop & join
        if let Some(mut hb) = self.heartbeat.take() {
            hb.stop_and_join();
        }

        // 3. Conditional DB singleton in-place CAS release
        if target_terminal != DaemonState::FailedClosed
            || matches!(self.db_ownership, DbSingletonOwnership::VerifiedOwned)
        {
            let allow_db_release = target_terminal == DaemonState::Stopped
                && self.db_ownership == DbSingletonOwnership::VerifiedOwned;
            // Even when recovering/start_serving failedClosed BEFORE losing ownership,
            // only release if ownership was explicitly verified and NOT HeartbeatLost/STALE.
            let allow_pre_ready_failed_release = target_terminal == DaemonState::FailedClosed
                && self.db_ownership == DbSingletonOwnership::VerifiedOwned
                && matches!(
                    self.control.as_ref().map(DaemonControlRef::current_state),
                    Some(
                        DaemonState::Starting | DaemonState::Recovering | DaemonState::FailedClosed
                    )
                )
                && self.cleanup_errors.is_empty();

            if allow_db_release || allow_pre_ready_failed_release {
                if let Some(storage) = self.storage.as_ref() {
                    let now_utc = self.clock.now_utc().to_rfc3339_utc();
                    if let Err(err) = storage.release_singleton_lock_in_place(
                        &self.owner_id,
                        self.fencing_token,
                        &now_utc,
                    ) {
                        self.cleanup_errors
                            .push(format!("db singleton in-place release failed: {err}"));
                    }
                    self.db_ownership = DbSingletonOwnership::NotHeld;
                }
            }
        }

        // 4 & 5. OS LockFileEx Unlock+CloseHandle then Mutex ReleaseMutex+CloseHandle on owning thread
        if let Some(guard) = self.os_guard.take() {
            if let Err(err) = guard.release() {
                self.cleanup_errors
                    .push(format!("os singleton guard release failed: {err}"));
            }
        }
    }
}

impl Drop for OwnedDaemonSession {
    fn drop(&mut self) {
        if self.os_guard.is_some() || self.heartbeat.is_some() {
            let terminal = match self.state() {
                DaemonState::FailedClosed => DaemonState::FailedClosed,
                _ => DaemonState::Stopped,
            };
            self.cleanup_canonical(terminal);
        }
    }
}

#[derive(Debug, Clone)]
pub struct BootFailure {
    pub state: DaemonState,
    pub error: AppError,
    pub cleanup_errors: Vec<String>,
}
