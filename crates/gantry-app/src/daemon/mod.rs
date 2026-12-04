pub mod ports;
pub mod recovery;
pub mod singleton;

use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use gantry_domain::{CorrelationId, UtcTimestamp};

use crate::commands::RequestContext;
use crate::error::{AppError, AppResult};
use crate::ports::{ExecutionLockInfo, StoragePort, SINGLETON_LOCK_KEY};
use crate::service::PlatformApi;

pub use ports::{
    ClockPort, DaemonBootContext, DaemonControlHandle, DaemonStatusSnapshot, DaemonTransportHook,
    NoopTransportHook, OsSingletonGuard, OsSingletonPort, ProcessLiveness, ProfileIdentityRef,
    SingletonAcquireOutcome, SystemClock,
};
pub use recovery::{StartupRecoveryCoordinator, StartupRecoveryReport};
pub use singleton::{
    ClaimedSingletonLease, DaemonOwnerId, HeartbeatHandle, SingletonCoordinator,
    VerifiedDeadOwnerProof,
};

/// Maximum drain timeout allowed by OQ-M05-02 / B-2.1 contract.
pub const MAX_DRAIN_TIMEOUT_SECS: u64 = 300;

/// Maximum number of deduplicated runtime diagnostic records retained in memory.
const MAX_RUNTIME_DIAGNOSTICS: usize = 32;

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

/// Distinct lifecycle milestones for daemon shutdown (Work Order §4.2).
///
/// `RequestAccepted` never implies `DrainCompleted`, and `DrainCompleted` never implies
/// `StoppedCleanly` until canonical cleanup completes without errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownOutcome {
    RequestAccepted,
    DrainCompleted,
    StoppedCleanly,
}

/// Externally observable shutdown progression phase guarded by the admission mutex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownPhase {
    Active,
    RequestAccepted,
    DrainCompleted,
    StoppedCleanly,
    FailedClosed,
}

/// Non-blocking, signal-handler-safe external stop signal using saturating generation counters
/// plus an atomic overflow latch once generation reaches `u64::MAX`.
///
/// A signal handler only updates atomics via [`ExternalStopSignal::notify`].
/// Drain timeout cleanup consumes ONLY up to the observed generation (or one overflow latch cycle)
/// so a newer signal arriving concurrently with timeout handling is never lost.
#[derive(Debug)]
pub struct ExternalStopSignal {
    requested_gen: AtomicU64,
    overflow_pending: AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignalAttempt {
    Generation(u64),
    OverflowLatch,
}

impl ExternalStopSignal {
    pub const fn new() -> Self {
        Self {
            requested_gen: AtomicU64::new(0),
            overflow_pending: AtomicBool::new(false),
        }
    }

    /// Lock-free, allocation-free signal notification safe for Win32 console ctrl handlers.
    ///
    /// Saturates at `u64::MAX` without wrapping and latches `overflow_pending` once saturated.
    pub fn notify(&self) -> u64 {
        loop {
            let cur = self.requested_gen.load(Ordering::SeqCst);
            if cur == u64::MAX {
                self.overflow_pending.store(true, Ordering::SeqCst);
                return u64::MAX;
            }
            if self
                .requested_gen
                .compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return cur + 1;
            }
        }
    }

    pub fn current_generation(&self) -> u64 {
        self.requested_gen.load(Ordering::SeqCst)
    }

    pub fn has_pending_since(&self, consumed_gen: u64) -> bool {
        self.requested_gen.load(Ordering::SeqCst) > consumed_gen
            || self.overflow_pending.load(Ordering::SeqCst)
    }

    fn take_pending_attempt(&self, consumed_gen: u64) -> Option<SignalAttempt> {
        let observed = self.requested_gen.load(Ordering::SeqCst);
        if observed > consumed_gen {
            return Some(SignalAttempt::Generation(observed));
        }
        if self.overflow_pending.swap(false, Ordering::SeqCst) {
            return Some(SignalAttempt::OverflowLatch);
        }
        None
    }
}

impl Default for ExternalStopSignal {
    fn default() -> Self {
        Self::new()
    }
}

/// Safe, bounded non-fatal runtime diagnostic snapshot kept strictly separate from `cleanup_errors`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RuntimeDiagnostic {
    pub source: &'static str,
    pub error_category: &'static str,
    pub error_code: String,
    pub summary: String,
    pub occurred_at: String,
    pub occurrences: u64,
    pub superseded_by_drain: bool,
}

/// Safe, bounded, secret-free error projection shared by runtime diagnostics and daemon boot stderr output.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SafeErrorProjection {
    pub error_category: &'static str,
    pub error_code: String,
    pub summary: String,
}

fn is_expected_busy_error(err: &AppError) -> bool {
    matches!(
        err,
        AppError::Conflict { kind, .. }
            if kind == "ENGINE_BUSY_ACTIVE_WORK" || kind == "ENGINE_DRAINING"
    )
}

fn is_fatal_singleton_fencing_error(err: &AppError) -> bool {
    matches!(
        err,
        AppError::Conflict { kind, .. }
            if kind == "STALE_SINGLETON_FENCING" || kind == "LOCK_OWNERSHIP_UNCERTAIN"
    )
}

fn sanitize_safe_error_code(raw: &str) -> String {
    if !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
    {
        raw.to_string()
    } else {
        "UNSPECIFIED_CODE".to_string()
    }
}

pub fn project_safe_error(err: &AppError) -> SafeErrorProjection {
    let (error_category, error_code, summary) = match err {
        AppError::Storage { operation, .. } => {
            let code = sanitize_safe_error_code(operation);
            let summary = format!("storage error during {code}");
            ("storage", code, summary)
        }
        AppError::Conflict { kind, .. } => {
            let code = sanitize_safe_error_code(kind);
            let summary = format!("conflict: {code}");
            ("conflict", code, summary)
        }
        AppError::Filesystem { operation, .. } => {
            let code = sanitize_safe_error_code(operation);
            let summary = format!("filesystem error during {code}");
            ("filesystem", code, summary)
        }
        AppError::PolicyViolation { rule, .. } => {
            let code = sanitize_safe_error_code(rule);
            let summary = format!("policy violation: {code}");
            ("policy_violation", code, summary)
        }
        AppError::Domain { .. } => (
            "domain",
            "DOMAIN_ERROR".to_string(),
            "domain invariant error".to_string(),
        ),
        AppError::ValidationFailed { .. } => (
            "validation_failed",
            "VALIDATION_FAILED".to_string(),
            "validation failed".to_string(),
        ),
        AppError::ApprovalError { .. } => (
            "approval_error",
            "APPROVAL_ERROR".to_string(),
            "approval error".to_string(),
        ),
        AppError::Configuration { .. } => (
            "configuration",
            "CONFIGURATION_ERROR".to_string(),
            "configuration error".to_string(),
        ),
        AppError::NotFound { entity, .. } => {
            let code = sanitize_safe_error_code(entity);
            let summary = format!("entity not found: {code}");
            ("not_found", code, summary)
        }
    };
    SafeErrorProjection {
        error_category,
        error_code,
        summary,
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RollbackOutcome {
    RolledBackToReady,
    SupersededByDrain {
        timeout_secs: u64,
    },
    AlreadyTerminal(DaemonState),
    AttemptMismatch {
        state: DaemonState,
        mode: Option<ShutdownMode>,
        current_attempt_id: u64,
    },
}

#[derive(Debug, Clone)]
struct AdmissionState {
    daemon_state: DaemonState,
    in_flight_work: usize,
    active_workers: usize,
    shutdown_phase: ShutdownPhase,
    shutdown_in_progress: bool,
    active_shutdown_mode: Option<ShutdownMode>,
    shutdown_attempt_id: u64,
}

impl AdmissionState {
    fn next_attempt_id(&self) -> AppResult<u64> {
        self.shutdown_attempt_id
            .checked_add(1)
            .ok_or_else(|| AppError::Conflict {
                kind: "SHUTDOWN_ATTEMPT_ID_OVERFLOW".to_string(),
                message:
                    "shutdown attempt counter exhausted at u64::MAX; refusing new attempt fail-closed"
                        .to_string(),
            })
    }
}

const OWNERSHIP_GATE_POISONED_CODE: &str = "OWNERSHIP_GATE_MUTEX_POISONED";
const OWNERSHIP_GATE_POISONED_REASON: &str =
    "ownership_gate mutex poisoned; fencing ownership uncertain";
const POST_RELEASE_FATAL_FENCING_CODE: &str = "POST_RELEASE_FATAL_FENCING";
const CONTROL_CHANNEL_DISCONNECTED_CODE: &str = "CONTROL_CHANNEL_DISCONNECTED";
const MAX_POST_RELEASE_FATAL_REASONS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DbReleaseGatePhase {
    #[default]
    Open,
    Releasing,
    Sealed,
}

#[derive(Debug, Clone, Default)]
struct OwnershipGateState {
    fatal_reason: Option<String>,
    /// True once DB release authorization has been linearized (`Releasing` or `Sealed`).
    /// Read by `signal_fatal_fencing()` and `observe_fatal_events_during_cleanup()`.
    db_release_sealed: bool,
    phase: DbReleaseGatePhase,
    post_release_fatal_reasons: Vec<String>,
}

impl OwnershipGateState {
    fn record_post_release_reason(&mut self, reason: String) {
        if self.post_release_fatal_reasons.iter().any(|r| r == &reason) {
            return;
        }
        if self.post_release_fatal_reasons.len() >= MAX_POST_RELEASE_FATAL_REASONS {
            self.post_release_fatal_reasons.remove(0);
        }
        self.post_release_fatal_reasons.push(reason);
    }
}

struct SharedControlState {
    instance_id: String,
    profile_hash: String,
    mode: DaemonMode,
    pid: u32,
    fencing_token: i64,
    owner_id: String,
    admission: Mutex<AdmissionState>,
    ownership_gate: Mutex<OwnershipGateState>,
    connected_clients: AtomicUsize,
    last_activity_utc: Mutex<UtcTimestamp>,
    early_shutdown_requested: AtomicBool,
    incomplete_teardown_signaled: AtomicBool,
    runtime_diagnostics: Mutex<VecDeque<RuntimeDiagnostic>>,
    storage: Arc<dyn StoragePort>,
    api: Arc<dyn PlatformApi>,
    clock: Arc<dyn ClockPort>,
    control_tx: Sender<DaemonControlEvent>,
}

/// RAII admission guard held across an active daemon work item or IPC operation.
///
/// Prevents `Draining` quiescence and `RefuseIfBusy` admission until dropped.
pub struct WorkAdmissionGuard {
    inner: Arc<SharedControlState>,
}

impl Drop for WorkAdmissionGuard {
    fn drop(&mut self) {
        {
            let mut adm = self
                .inner
                .admission
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            adm.in_flight_work = adm.in_flight_work.saturating_sub(1);
        }
        let now = self.inner.clock.now_utc();
        *self
            .inner
            .last_activity_utc
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
    }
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
    assert_send_sync::<WorkAdmissionGuard>();
    assert_send_sync::<ExternalStopSignal>();
};

impl DaemonControlRef {
    fn lock_admission(&self) -> std::sync::MutexGuard<'_, AdmissionState> {
        self.inner
            .admission
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_active_workers(&self, count: usize) {
        {
            let mut adm = self.lock_admission();
            adm.active_workers = count;
        }
        self.record_engine_activity();
    }

    pub fn active_workers(&self) -> usize {
        self.lock_admission().active_workers
    }

    pub fn in_flight_work(&self) -> usize {
        self.lock_admission().in_flight_work
    }

    pub fn connected_clients(&self) -> usize {
        self.inner.connected_clients.load(Ordering::SeqCst)
    }

    pub fn owner_id(&self) -> &str {
        &self.inner.owner_id
    }

    pub fn signal_fatal_fencing(&self, reason: impl Into<String>) {
        enum SignalGateOutcome {
            RecordedOpen,
            RecordedDuringRelease,
            RecordedPostSeal,
            Poisoned,
        }

        let reason_str = reason.into();
        let outcome = match self.inner.ownership_gate.lock() {
            Ok(mut gate) => {
                if !gate.db_release_sealed && gate.phase == DbReleaseGatePhase::Open {
                    if gate.fatal_reason.is_none() {
                        gate.fatal_reason = Some(reason_str.clone());
                    }
                    SignalGateOutcome::RecordedOpen
                } else if gate.phase == DbReleaseGatePhase::Releasing {
                    gate.record_post_release_reason(reason_str.clone());
                    SignalGateOutcome::RecordedDuringRelease
                } else {
                    gate.record_post_release_reason(reason_str.clone());
                    SignalGateOutcome::RecordedPostSeal
                }
            }
            Err(_) => SignalGateOutcome::Poisoned,
        };

        match outcome {
            SignalGateOutcome::RecordedOpen => {
                if self
                    .inner
                    .control_tx
                    .send(DaemonControlEvent::FatalStorageFencing(reason_str))
                    .is_err()
                {
                    self.record_runtime_diagnostic(
                        "signal_fatal_fencing.channel_disconnected",
                        &AppError::Conflict {
                            kind: CONTROL_CHANNEL_DISCONNECTED_CODE.to_string(),
                            message: "control channel send failed after fatal gate record"
                                .to_string(),
                        },
                        false,
                    );
                }
            }
            SignalGateOutcome::RecordedDuringRelease => {
                self.record_runtime_diagnostic(
                    "signal_fatal_fencing.during_release",
                    &AppError::Conflict {
                        kind: POST_RELEASE_FATAL_FENCING_CODE.to_string(),
                        message: "fatal singleton fencing signaled while DB release was in flight"
                            .to_string(),
                    },
                    false,
                );
            }
            SignalGateOutcome::RecordedPostSeal => {
                self.record_runtime_diagnostic(
                    "signal_fatal_fencing.post_release",
                    &AppError::Conflict {
                        kind: POST_RELEASE_FATAL_FENCING_CODE.to_string(),
                        message: "fatal singleton fencing signaled after DB release gate sealed"
                            .to_string(),
                    },
                    false,
                );
            }
            SignalGateOutcome::Poisoned => {
                self.record_runtime_diagnostic(
                    "signal_fatal_fencing.gate_poisoned",
                    &AppError::Conflict {
                        kind: OWNERSHIP_GATE_POISONED_CODE.to_string(),
                        message: "ownership gate mutex poisoned".to_string(),
                    },
                    false,
                );
                let _ = self
                    .inner
                    .control_tx
                    .send(DaemonControlEvent::FatalStorageFencing(
                        OWNERSHIP_GATE_POISONED_REASON.to_string(),
                    ));
            }
        }
    }

    #[cfg(test)]
    fn ownership_gate_phase_for_test(&self) -> Result<(DbReleaseGatePhase, bool), ()> {
        match self.inner.ownership_gate.lock() {
            Ok(gate) => Ok((gate.phase, gate.db_release_sealed)),
            Err(_) => Err(()),
        }
    }

    #[cfg(test)]
    fn post_release_fatal_reasons_for_test(&self) -> Result<Vec<String>, ()> {
        match self.inner.ownership_gate.lock() {
            Ok(gate) => Ok(gate.post_release_fatal_reasons.clone()),
            Err(_) => Err(()),
        }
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
        self.lock_admission().daemon_state
    }

    fn current_shutdown_phase(&self) -> ShutdownPhase {
        self.lock_admission().shutdown_phase
    }

    fn set_state(&self, next: DaemonState) -> AppResult<()> {
        let mut guard = self.lock_admission();
        guard.daemon_state = guard.daemon_state.transition_to(next)?;
        match next {
            DaemonState::Ready => {
                guard.shutdown_phase = ShutdownPhase::Active;
                guard.shutdown_in_progress = false;
                guard.active_shutdown_mode = None;
            }
            DaemonState::FailedClosed => {
                guard.shutdown_phase = ShutdownPhase::FailedClosed;
                guard.shutdown_in_progress = false;
                guard.active_shutdown_mode = None;
            }
            DaemonState::Stopped => {
                guard.shutdown_phase = ShutdownPhase::StoppedCleanly;
                guard.shutdown_in_progress = false;
                guard.active_shutdown_mode = None;
            }
            _ => {}
        }
        Ok(())
    }

    fn set_shutdown_phase(&self, phase: ShutdownPhase) {
        self.lock_admission().shutdown_phase = phase;
    }

    pub fn runtime_diagnostics(&self) -> Vec<RuntimeDiagnostic> {
        self.inner
            .runtime_diagnostics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    fn record_runtime_diagnostic(
        &self,
        source: &'static str,
        err: &AppError,
        superseded_by_drain: bool,
    ) {
        if is_expected_busy_error(err) {
            return;
        }
        let SafeErrorProjection {
            error_category,
            error_code,
            summary,
        } = project_safe_error(err);
        let occurred_at = self.inner.clock.now_utc().to_rfc3339_utc();
        let mut guard = self
            .inner
            .runtime_diagnostics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(last) = guard.back_mut() {
            if last.source == source
                && last.error_category == error_category
                && last.error_code == error_code
                && last.superseded_by_drain == superseded_by_drain
            {
                last.occurrences = last.occurrences.saturating_add(1);
                last.occurred_at = occurred_at;
                return;
            }
        }
        if guard.len() >= MAX_RUNTIME_DIAGNOSTICS {
            guard.pop_front();
        }
        guard.push_back(RuntimeDiagnostic {
            source,
            error_category,
            error_code,
            summary,
            occurred_at,
            occurrences: 1,
            superseded_by_drain,
        });
    }

    fn rollback_shutdown_if_attempt(
        &self,
        expected_attempt_id: u64,
        expected_mode: ShutdownMode,
    ) -> RollbackOutcome {
        let mut adm = self.lock_admission();
        if matches!(
            adm.daemon_state,
            DaemonState::Stopped | DaemonState::FailedClosed
        ) {
            return RollbackOutcome::AlreadyTerminal(adm.daemon_state);
        }
        if adm.daemon_state == DaemonState::Draining
            && adm.shutdown_in_progress
            && adm.active_shutdown_mode == Some(expected_mode)
            && adm.shutdown_attempt_id == expected_attempt_id
        {
            adm.daemon_state = DaemonState::Ready;
            adm.shutdown_phase = ShutdownPhase::Active;
            adm.shutdown_in_progress = false;
            adm.active_shutdown_mode = None;
            return RollbackOutcome::RolledBackToReady;
        }
        if adm.daemon_state == DaemonState::Draining && adm.shutdown_in_progress {
            if let Some(ShutdownMode::Drain { timeout_secs }) = adm.active_shutdown_mode {
                return RollbackOutcome::SupersededByDrain { timeout_secs };
            }
        }
        RollbackOutcome::AttemptMismatch {
            state: adm.daemon_state,
            mode: adm.active_shutdown_mode,
            current_attempt_id: adm.shutdown_attempt_id,
        }
    }

    fn check_quiescent_db_locks(&self) -> AppResult<Result<(), String>> {
        let now = self.inner.clock.now_utc();
        let locks: Vec<ExecutionLockInfo> = self.inner.storage.list_execution_locks()?;
        for lock in locks {
            if lock.resource_key == SINGLETON_LOCK_KEY {
                continue;
            }
            let expires_at = UtcTimestamp::parse_rfc3339(&lock.expires_at).map_err(|err| {
                AppError::Conflict {
                    kind: "MALFORMED_EXECUTION_LOCK".to_string(),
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

    fn check_quiescent(&self) -> AppResult<Result<(), String>> {
        {
            let adm = self.lock_admission();
            if adm.in_flight_work > 0 {
                return Ok(Err(format!(
                    "{} in-flight admitted work item(s) still running",
                    adm.in_flight_work
                )));
            }
            if adm.active_workers > 0 {
                return Ok(Err(format!(
                    "{} active worker(s) still running",
                    adm.active_workers
                )));
            }
        }
        self.check_quiescent_db_locks()
    }
}

impl DaemonControlHandle for DaemonControlRef {
    fn state(&self) -> DaemonState {
        self.current_state()
    }

    fn shutdown_phase(&self) -> ShutdownPhase {
        self.current_shutdown_phase()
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

    fn try_admit_work(&self) -> AppResult<WorkAdmissionGuard> {
        {
            let mut adm = self.lock_admission();
            match adm.daemon_state {
                DaemonState::Ready if !adm.shutdown_in_progress => {
                    adm.in_flight_work += 1;
                }
                DaemonState::Draining | DaemonState::Ready => {
                    return Err(AppError::Conflict {
                        kind: "ENGINE_DRAINING".to_string(),
                        message: "daemon is draining and cannot admit new work".to_string(),
                    });
                }
                st => {
                    return Err(AppError::Conflict {
                        kind: "DAEMON_UNAVAILABLE".to_string(),
                        message: format!("daemon is in state {st:?} and cannot admit work"),
                    });
                }
            }
        }
        self.record_engine_activity();
        Ok(WorkAdmissionGuard {
            inner: Arc::clone(&self.inner),
        })
    }

    fn request_shutdown(&self, mode: ShutdownMode) -> AppResult<ShutdownOutcome> {
        match mode {
            ShutdownMode::RefuseIfBusy => {
                {
                    let adm = self.lock_admission();
                    match adm.daemon_state {
                        DaemonState::Stopped | DaemonState::FailedClosed => {
                            return Err(AppError::Conflict {
                                kind: "DAEMON_UNAVAILABLE".to_string(),
                                message: format!(
                                    "cannot request shutdown in terminal state {:?}",
                                    adm.daemon_state
                                ),
                            });
                        }
                        DaemonState::Starting | DaemonState::Recovering => {
                            return Err(AppError::Conflict {
                                kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                                message: format!(
                                    "cannot request RefuseIfBusy shutdown from state {:?}",
                                    adm.daemon_state
                                ),
                            });
                        }
                        DaemonState::Draining => {
                            if adm.shutdown_in_progress
                                && adm.active_shutdown_mode == Some(ShutdownMode::RefuseIfBusy)
                            {
                                return Ok(ShutdownOutcome::RequestAccepted);
                            }
                            return Err(AppError::Conflict {
                                kind: "ENGINE_DRAINING".to_string(),
                                message: "daemon is already draining".to_string(),
                            });
                        }
                        DaemonState::Ready => {
                            if adm.in_flight_work > 0 || adm.active_workers > 0 {
                                return Err(AppError::Conflict {
                                    kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                                    message: format!(
                                        "refusing daemon shutdown while active work exists (in_flight={}, workers={})",
                                        adm.in_flight_work, adm.active_workers
                                    ),
                                });
                            }
                        }
                    }
                }

                // Check durable locks outside the admission mutex before closing admission.
                match self.check_quiescent_db_locks() {
                    Ok(Ok(())) => {}
                    Ok(Err(reason)) => {
                        return Err(AppError::Conflict {
                            kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                            message: format!(
                                "refusing daemon shutdown while active work exists: {reason}"
                            ),
                        });
                    }
                    Err(err) => {
                        if is_fatal_singleton_fencing_error(&err) {
                            let safe = project_safe_error(&err);
                            self.signal_fatal_fencing(format!(
                                "fatal singleton fencing error during quiescence check: {}",
                                safe.error_code
                            ));
                        }
                        return Err(err);
                    }
                }

                // Re-verify in-memory admission atomically and close the admission gate.
                {
                    let mut adm = self.lock_admission();
                    match adm.daemon_state {
                        DaemonState::Stopped | DaemonState::FailedClosed => {
                            return Err(AppError::Conflict {
                                kind: "DAEMON_UNAVAILABLE".to_string(),
                                message: format!(
                                    "cannot request shutdown in terminal state {:?}",
                                    adm.daemon_state
                                ),
                            });
                        }
                        DaemonState::Draining => {
                            if adm.shutdown_in_progress
                                && adm.active_shutdown_mode == Some(ShutdownMode::RefuseIfBusy)
                            {
                                return Ok(ShutdownOutcome::RequestAccepted);
                            }
                            return Err(AppError::Conflict {
                                kind: "ENGINE_DRAINING".to_string(),
                                message: "daemon entered draining concurrently".to_string(),
                            });
                        }
                        DaemonState::Starting | DaemonState::Recovering => {
                            return Err(AppError::Conflict {
                                kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                                message: format!(
                                    "cannot request shutdown from state {:?}",
                                    adm.daemon_state
                                ),
                            });
                        }
                        DaemonState::Ready => {
                            if adm.in_flight_work > 0 || adm.active_workers > 0 {
                                return Err(AppError::Conflict {
                                    kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                                    message: format!(
                                        "refusing daemon shutdown while active work exists (in_flight={}, workers={})",
                                        adm.in_flight_work, adm.active_workers
                                    ),
                                });
                            }
                            let next_id = match adm.next_attempt_id() {
                                Ok(id) => id,
                                Err(err) => {
                                    drop(adm);
                                    self.record_runtime_diagnostic("request_shutdown", &err, false);
                                    return Err(err);
                                }
                            };
                            self.inner
                                .control_tx
                                .send(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                                .map_err(|err| AppError::Conflict {
                                    kind: "DAEMON_CONTROL_CHANNEL_CLOSED".to_string(),
                                    message: err.to_string(),
                                })?;
                            adm.daemon_state = DaemonState::Draining;
                            adm.shutdown_in_progress = true;
                            adm.active_shutdown_mode = Some(ShutdownMode::RefuseIfBusy);
                            adm.shutdown_phase = ShutdownPhase::RequestAccepted;
                            adm.shutdown_attempt_id = next_id;
                        }
                    }
                }
                Ok(ShutdownOutcome::RequestAccepted)
            }
            ShutdownMode::Drain { timeout_secs } => {
                if timeout_secs == 0 || timeout_secs > MAX_DRAIN_TIMEOUT_SECS {
                    return Err(AppError::ValidationFailed {
                        message: format!(
                            "drain timeout_secs ({timeout_secs}) must be within 1..={MAX_DRAIN_TIMEOUT_SECS}"
                        ),
                        diagnostics: Vec::new(),
                    });
                }
                {
                    let mut adm = self.lock_admission();
                    match adm.daemon_state {
                        DaemonState::Stopped | DaemonState::FailedClosed => {
                            return Err(AppError::Conflict {
                                kind: "DAEMON_UNAVAILABLE".to_string(),
                                message: format!(
                                    "cannot start drain from terminal state {:?}",
                                    adm.daemon_state
                                ),
                            });
                        }
                        DaemonState::Starting | DaemonState::Recovering => {
                            return Err(AppError::Conflict {
                                kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                                message: format!(
                                    "cannot start drain from state {:?}",
                                    adm.daemon_state
                                ),
                            });
                        }
                        DaemonState::Draining => {
                            if !adm.shutdown_in_progress {
                                return Err(AppError::Conflict {
                                    kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                                    message: "daemon is in Draining state without active shutdown_in_progress".to_string(),
                                });
                            }
                            match adm.active_shutdown_mode {
                                Some(ShutdownMode::Drain { .. }) => {
                                    // Coalesce duplicate drain request onto active drain without extending deadline.
                                    return Ok(ShutdownOutcome::RequestAccepted);
                                }
                                Some(ShutdownMode::RefuseIfBusy) => {
                                    // Promote RefuseIfBusy -> Drain atomically with send-before-mutate.
                                    let next_id = match adm.next_attempt_id() {
                                        Ok(id) => id,
                                        Err(err) => {
                                            drop(adm);
                                            self.record_runtime_diagnostic(
                                                "request_shutdown",
                                                &err,
                                                false,
                                            );
                                            return Err(err);
                                        }
                                    };
                                    self.inner
                                        .control_tx
                                        .send(DaemonControlEvent::Shutdown(ShutdownMode::Drain {
                                            timeout_secs,
                                        }))
                                        .map_err(|err| AppError::Conflict {
                                            kind: "DAEMON_CONTROL_CHANNEL_CLOSED".to_string(),
                                            message: err.to_string(),
                                        })?;
                                    adm.active_shutdown_mode =
                                        Some(ShutdownMode::Drain { timeout_secs });
                                    adm.shutdown_phase = ShutdownPhase::RequestAccepted;
                                    adm.shutdown_attempt_id = next_id;
                                    return Ok(ShutdownOutcome::RequestAccepted);
                                }
                                None => {
                                    return Err(AppError::Conflict {
                                        kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                                        message: "daemon is in Draining state without active_shutdown_mode".to_string(),
                                    });
                                }
                            }
                        }
                        DaemonState::Ready => {
                            let next_id = match adm.next_attempt_id() {
                                Ok(id) => id,
                                Err(err) => {
                                    drop(adm);
                                    self.record_runtime_diagnostic("request_shutdown", &err, false);
                                    return Err(err);
                                }
                            };
                            self.inner
                                .control_tx
                                .send(DaemonControlEvent::Shutdown(ShutdownMode::Drain {
                                    timeout_secs,
                                }))
                                .map_err(|err| AppError::Conflict {
                                    kind: "DAEMON_CONTROL_CHANNEL_CLOSED".to_string(),
                                    message: err.to_string(),
                                })?;
                            adm.daemon_state = DaemonState::Draining;
                            adm.shutdown_in_progress = true;
                            adm.active_shutdown_mode = Some(ShutdownMode::Drain { timeout_secs });
                            adm.shutdown_phase = ShutdownPhase::RequestAccepted;
                            adm.shutdown_attempt_id = next_id;
                        }
                    }
                }
                Ok(ShutdownOutcome::RequestAccepted)
            }
        }
    }

    fn status_snapshot(&self) -> DaemonStatusSnapshot {
        let diag_count = self
            .inner
            .runtime_diagnostics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len();
        let adm = self.lock_admission();
        DaemonStatusSnapshot {
            mode: self.inner.mode,
            state: adm.daemon_state,
            shutdown_phase: adm.shutdown_phase,
            instance_id: self.inner.instance_id.clone(),
            profile_hash: self.inner.profile_hash.clone(),
            pid: self.inner.pid,
            connected_clients: self.inner.connected_clients.load(Ordering::SeqCst),
            in_flight_work: adm.in_flight_work,
            active_workers: adm.active_workers,
            runtime_diagnostic_count: diag_count,
        }
    }

    fn notify_if_fatal_fencing(&self, err: &AppError) {
        if is_fatal_singleton_fencing_error(err) {
            let safe = project_safe_error(err);
            self.signal_fatal_fencing(format!(
                "fatal singleton fencing error during RPC: {}",
                safe.error_code
            ));
        }
    }

    fn signal_transport_teardown_incomplete(&self, error_code: &str, summary: &str) {
        self.inner
            .incomplete_teardown_signaled
            .store(true, Ordering::SeqCst);
        let safe_code = sanitize_safe_error_code(error_code);
        let conflict = AppError::Conflict {
            kind: safe_code.clone(),
            message: summary.to_string(),
        };
        self.record_runtime_diagnostic("transport", &conflict, false);
        self.signal_fatal_fencing(format!("{safe_code}: {summary}"));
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

/// Idempotent catalog/metadata seed callback executed strictly after startup recovery and
/// strictly before `start_serving` / `Ready` exposure (NB-01).
pub type SeedRuntimeFn = Box<dyn FnOnce() -> AppResult<()>>;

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
    pending_control_events: VecDeque<DaemonControlEvent>,
    recovery_report: Option<StartupRecoveryReport>,
    cleanup_errors: Vec<String>,
    cleanup_executed: bool,
    os_guard_retained_incomplete: bool,
    post_release_fatal_observed: bool,
    last_shutdown_outcome: Option<ShutdownOutcome>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl OwnedDaemonSession {
    /// Executes the startup sequence on the calling main thread:
    /// 1. Starting -> 2. Profile Identity -> 3-4. OS Mutex + LockFileEx ->
    ///    5. `transport.bind_endpoint()` BEFORE opening SQLite ->
    ///    6. Open verified SQLite -> 7. `claim_singleton` + attach DB write fence ->
    ///    8. Spawn Heartbeat -> 9. `Recovering` -> 10. Startup Recovery ->
    ///    10.5. Optional idempotent Seed -> 11. `transport.start_serving(control)` -> 12. `Ready`.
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
        Self::boot_with_hooks(
            config,
            identity,
            pid,
            started_at_unix_ms,
            os_port,
            transport,
            clock,
            early_shutdown_signal,
            None,
            None,
            open_runtime,
        )
    }

    /// Extended boot entry point integrating generation-based external stop signals (NB-02/NB-03)
    /// and pre-serving catalog seeding (NB-01).
    #[allow(clippy::too_many_arguments)]
    pub fn boot_with_hooks(
        config: DaemonConfig,
        identity: ProfileIdentityRef,
        pid: u32,
        started_at_unix_ms: i64,
        os_port: Arc<dyn OsSingletonPort>,
        transport: Arc<dyn DaemonTransportHook>,
        clock: Arc<dyn ClockPort>,
        early_shutdown_signal: Option<Arc<AtomicBool>>,
        external_stop_signal: Option<&ExternalStopSignal>,
        seed_runtime: Option<SeedRuntimeFn>,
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
            pending_control_events: VecDeque::new(),
            recovery_report: None,
            cleanup_errors: Vec::new(),
            cleanup_executed: false,
            os_guard_retained_incomplete: false,
            post_release_fatal_observed: false,
            last_shutdown_outcome: None,
            _not_send_sync: PhantomData,
        };

        let check_early_shutdown = || -> bool {
            let legacy = early_shutdown_signal
                .as_ref()
                .map(|flag| flag.load(Ordering::SeqCst))
                .unwrap_or(false);
            let gen_sig = external_stop_signal
                .map(|sig| sig.has_pending_since(0))
                .unwrap_or(false);
            legacy || gen_sig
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
            let fail_state = if session.cleanup_errors.is_empty() {
                DaemonState::Stopped
            } else {
                DaemonState::FailedClosed
            };
            return Err(BootFailure {
                state: fail_state,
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
                mode: config.mode,
                pid,
                fencing_token: lease.fencing_token,
                owner_id: lease.owner_id.clone(),
                admission: Mutex::new(AdmissionState {
                    daemon_state: DaemonState::Starting,
                    in_flight_work: 0,
                    active_workers: 0,
                    shutdown_phase: ShutdownPhase::Active,
                    shutdown_in_progress: false,
                    active_shutdown_mode: None,
                    shutdown_attempt_id: 0,
                }),
                ownership_gate: Mutex::new(OwnershipGateState::default()),
                connected_clients: AtomicUsize::new(0),
                last_activity_utc: Mutex::new(clock.now_utc()),
                early_shutdown_requested: AtomicBool::new(false),
                incomplete_teardown_signaled: AtomicBool::new(false),
                runtime_diagnostics: Mutex::new(VecDeque::new()),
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
            session.apply_pre_ready_boot_error(&err);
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
            session.cleanup_canonical(DaemonState::Stopped);
            let fail_state = if session.db_ownership == DbSingletonOwnership::LostOrUncertain
                || session.post_release_fatal_observed
                || !session.cleanup_errors.is_empty()
            {
                let _ = control.set_state(DaemonState::FailedClosed);
                DaemonState::FailedClosed
            } else {
                let _ = control.set_state(DaemonState::Stopped);
                DaemonState::Stopped
            };
            return Err(BootFailure {
                state: fail_state,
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
                session.apply_pre_ready_boot_error(&err);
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
            session.cleanup_canonical(DaemonState::Stopped);
            let fail_state = if session.db_ownership == DbSingletonOwnership::LostOrUncertain
                || session.post_release_fatal_observed
                || !session.cleanup_errors.is_empty()
            {
                let _ = control.set_state(DaemonState::FailedClosed);
                DaemonState::FailedClosed
            } else {
                let _ = control.set_state(DaemonState::Stopped);
                DaemonState::Stopped
            };
            return Err(BootFailure {
                state: fail_state,
                error: AppError::Conflict {
                    kind: "EARLY_SHUTDOWN".to_string(),
                    message: "shutdown requested before Ready".to_string(),
                },
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        // Step 10.5: Idempotent catalog seeding MUST finish BEFORE start_serving and Ready (NB-01).
        if let Some(seed_fn) = seed_runtime {
            if let Err(err) = seed_fn() {
                session.apply_pre_ready_boot_error(&err);
                let _ = control.set_state(DaemonState::FailedClosed);
                session.cleanup_canonical(DaemonState::FailedClosed);
                return Err(BootFailure {
                    state: DaemonState::FailedClosed,
                    error: err,
                    cleanup_errors: session.cleanup_errors.clone(),
                });
            }
        }

        if check_early_shutdown()
            || control
                .inner
                .early_shutdown_requested
                .load(Ordering::SeqCst)
        {
            session.cleanup_canonical(DaemonState::Stopped);
            let fail_state = if session.db_ownership == DbSingletonOwnership::LostOrUncertain
                || session.post_release_fatal_observed
                || !session.cleanup_errors.is_empty()
            {
                let _ = control.set_state(DaemonState::FailedClosed);
                DaemonState::FailedClosed
            } else {
                let _ = control.set_state(DaemonState::Stopped);
                DaemonState::Stopped
            };
            return Err(BootFailure {
                state: fail_state,
                error: AppError::Conflict {
                    kind: "EARLY_SHUTDOWN".to_string(),
                    message: "shutdown requested before Ready".to_string(),
                },
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        // Step 11: Publish readiness metadata & start serving AFTER recovery & seed complete.
        let control_arc: Arc<dyn DaemonControlHandle> = Arc::new(control.clone());
        if let Err(err) = session.transport.start_serving(control_arc) {
            session.apply_pre_ready_boot_error(&err);
            let _ = control.set_state(DaemonState::FailedClosed);
            session.cleanup_canonical(DaemonState::FailedClosed);
            if session.is_os_guard_retained_incomplete() {
                session.leak_retained_terminal_handles_for_process_exit();
            }
            return Err(BootFailure {
                state: DaemonState::FailedClosed,
                error: err,
                cleanup_errors: session.cleanup_errors.clone(),
            });
        }

        // Step 12: Transition Recovering -> Ready.
        if let Err(err) = control.set_state(DaemonState::Ready) {
            session.apply_pre_ready_boot_error(&err);
            let _ = control.set_state(DaemonState::FailedClosed);
            session.cleanup_canonical(DaemonState::FailedClosed);
            if session.is_os_guard_retained_incomplete() {
                session.leak_retained_terminal_handles_for_process_exit();
            }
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

    pub fn shutdown_phase(&self) -> ShutdownPhase {
        self.control
            .as_ref()
            .map(DaemonControlRef::current_shutdown_phase)
            .unwrap_or(ShutdownPhase::StoppedCleanly)
    }

    pub fn last_shutdown_outcome(&self) -> Option<ShutdownOutcome> {
        self.last_shutdown_outcome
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

    pub fn is_os_guard_retained_incomplete(&self) -> bool {
        self.os_guard_retained_incomplete
    }

    /// Leaks any retained terminal OS singleton guard and unjoined heartbeat handle into process
    /// lifetime strictly prior to `TerminateProcess(GetCurrentProcess(), 1)` on incomplete teardown.
    pub fn leak_retained_terminal_handles_for_process_exit(&mut self) {
        if let Some(guard) = self.os_guard.take() {
            std::mem::forget(guard);
        }
        if let Some(hb) = self.heartbeat.take() {
            std::mem::forget(hb);
        }
    }

    pub fn cleanup_errors(&self) -> &[String] {
        &self.cleanup_errors
    }

    pub fn runtime_diagnostics(&self) -> Vec<RuntimeDiagnostic> {
        self.control
            .as_ref()
            .map(DaemonControlRef::runtime_diagnostics)
            .unwrap_or_default()
    }

    fn apply_pre_ready_boot_error(&mut self, err: &AppError) {
        if is_fatal_singleton_fencing_error(err) {
            self.db_ownership = DbSingletonOwnership::LostOrUncertain;
        }
    }

    fn record_fatal_cleanup_reason(&mut self, reason: String) {
        if !self.cleanup_errors.iter().any(|e| e == &reason) {
            self.cleanup_errors.push(reason);
        }
        self.db_ownership = DbSingletonOwnership::LostOrUncertain;
        self.last_shutdown_outcome = None;
        if let Some(c) = self.control.as_ref() {
            let _ = c.set_state(DaemonState::FailedClosed);
        }
    }

    fn pop_pending_or_channel_fatal_event(&mut self) -> Option<String> {
        let mut idx = 0usize;
        while idx < self.pending_control_events.len() {
            if matches!(
                self.pending_control_events[idx],
                DaemonControlEvent::HeartbeatLost(_) | DaemonControlEvent::FatalStorageFencing(_)
            ) {
                let ev = self
                    .pending_control_events
                    .remove(idx)
                    .expect("indexed element exists");
                return match ev {
                    DaemonControlEvent::HeartbeatLost(r)
                    | DaemonControlEvent::FatalStorageFencing(r) => Some(r),
                    DaemonControlEvent::Shutdown(_) => unreachable!(),
                };
            }
            idx += 1;
        }
        while let Ok(ev) = self.control_rx.try_recv() {
            match ev {
                DaemonControlEvent::HeartbeatLost(reason)
                | DaemonControlEvent::FatalStorageFencing(reason) => {
                    return Some(reason);
                }
                other => {
                    self.pending_control_events.push_back(other);
                }
            }
        }
        if let Some(c) = self.control.as_ref() {
            match c.inner.ownership_gate.lock() {
                Ok(gate) => {
                    if let Some(reason) = gate.fatal_reason.clone() {
                        return Some(reason);
                    }
                }
                Err(_) => {
                    c.record_runtime_diagnostic(
                        "ownership_gate",
                        &AppError::Conflict {
                            kind: OWNERSHIP_GATE_POISONED_CODE.to_string(),
                            message: OWNERSHIP_GATE_POISONED_REASON.to_string(),
                        },
                        false,
                    );
                    return Some(OWNERSHIP_GATE_POISONED_REASON.to_string());
                }
            }
        }
        None
    }

    fn observe_fatal_events_during_cleanup(&mut self, target_terminal: DaemonState) -> bool {
        let mut fatal_reasons = Vec::new();
        let mut kept_pending = VecDeque::with_capacity(self.pending_control_events.len());
        while let Some(ev) = self.pending_control_events.pop_front() {
            match ev {
                DaemonControlEvent::HeartbeatLost(r)
                | DaemonControlEvent::FatalStorageFencing(r) => fatal_reasons.push(r),
                other => kept_pending.push_back(other),
            }
        }
        self.pending_control_events = kept_pending;
        while let Ok(ev) = self.control_rx.try_recv() {
            match ev {
                DaemonControlEvent::HeartbeatLost(r)
                | DaemonControlEvent::FatalStorageFencing(r) => fatal_reasons.push(r),
                other => self.pending_control_events.push_back(other),
            }
        }

        // Compute admission/local eligibility BEFORE locking `ownership_gate` so
        // `admission` and `ownership_gate` are never acquired together.
        let allow_db_release = target_terminal == DaemonState::Stopped
            && self.db_ownership == DbSingletonOwnership::VerifiedOwned;
        let allow_pre_ready_failed_release = target_terminal == DaemonState::FailedClosed
            && self.db_ownership == DbSingletonOwnership::VerifiedOwned
            && matches!(
                self.control.as_ref().map(DaemonControlRef::current_state),
                Some(DaemonState::Starting | DaemonState::Recovering | DaemonState::FailedClosed)
            )
            && self.cleanup_errors.is_empty();
        let local_release_eligible = fatal_reasons.is_empty()
            && self.storage.is_some()
            && (allow_db_release || allow_pre_ready_failed_release);

        let mut release_authorized = false;
        let mut poisoned_gate = false;
        if let Some(c) = self.control.as_ref() {
            match c.inner.ownership_gate.lock() {
                Ok(mut gate) => {
                    if let Some(reason) = gate.fatal_reason.clone() {
                        gate.db_release_sealed = true;
                        gate.phase = DbReleaseGatePhase::Sealed;
                        if !fatal_reasons.iter().any(|r| r == &reason) {
                            fatal_reasons.push(reason);
                        }
                    } else if local_release_eligible
                        && !gate.db_release_sealed
                        && gate.phase == DbReleaseGatePhase::Open
                    {
                        gate.db_release_sealed = true;
                        gate.phase = DbReleaseGatePhase::Releasing;
                        release_authorized = true;
                    } else {
                        gate.db_release_sealed = true;
                        gate.phase = DbReleaseGatePhase::Sealed;
                    }
                }
                Err(_) => {
                    poisoned_gate = true;
                }
            }
            if poisoned_gate {
                c.record_runtime_diagnostic(
                    "ownership_gate",
                    &AppError::Conflict {
                        kind: OWNERSHIP_GATE_POISONED_CODE.to_string(),
                        message: OWNERSHIP_GATE_POISONED_REASON.to_string(),
                    },
                    false,
                );
                if !fatal_reasons
                    .iter()
                    .any(|r| r == OWNERSHIP_GATE_POISONED_REASON)
                {
                    fatal_reasons.push(OWNERSHIP_GATE_POISONED_REASON.to_string());
                }
            }
        }
        for reason in fatal_reasons {
            self.record_fatal_cleanup_reason(reason);
        }
        release_authorized
    }

    fn finalize_db_release_gate(&mut self, release_res: AppResult<()>) {
        // DB release actually ran once on StoragePort; honestly mark ownership as NotHeld.
        self.db_ownership = DbSingletonOwnership::NotHeld;
        if let Err(err) = release_res {
            self.cleanup_errors
                .push(format!("db singleton in-place release failed: {err}"));
        }
        if let Some(c) = self.control.clone() {
            enum PostReleaseGateCheck {
                Clean,
                ObservedDuringRelease,
                Poisoned,
            }
            let outcome = match c.inner.ownership_gate.lock() {
                Ok(mut gate) => {
                    gate.phase = DbReleaseGatePhase::Sealed;
                    gate.db_release_sealed = true;
                    if gate.post_release_fatal_reasons.is_empty() {
                        PostReleaseGateCheck::Clean
                    } else {
                        PostReleaseGateCheck::ObservedDuringRelease
                    }
                }
                Err(_) => PostReleaseGateCheck::Poisoned,
            };
            match outcome {
                PostReleaseGateCheck::Clean => {}
                PostReleaseGateCheck::ObservedDuringRelease => {
                    self.post_release_fatal_observed = true;
                    self.last_shutdown_outcome = None;
                    let _ = c.set_state(DaemonState::FailedClosed);
                }
                PostReleaseGateCheck::Poisoned => {
                    c.record_runtime_diagnostic(
                        "ownership_gate",
                        &AppError::Conflict {
                            kind: OWNERSHIP_GATE_POISONED_CODE.to_string(),
                            message: OWNERSHIP_GATE_POISONED_REASON.to_string(),
                        },
                        false,
                    );
                    if !self
                        .cleanup_errors
                        .iter()
                        .any(|e| e == OWNERSHIP_GATE_POISONED_REASON)
                    {
                        self.cleanup_errors
                            .push(OWNERSHIP_GATE_POISONED_REASON.to_string());
                    }
                    self.post_release_fatal_observed = true;
                    self.last_shutdown_outcome = None;
                    let _ = c.set_state(DaemonState::FailedClosed);
                }
            }
        }
    }

    /// Evaluates whether an `Auto`-mode daemon has crossed its continuous idle timeout
    /// without connected clients and without non-quiescent engine activity.
    /// Does not keep the daemon resident solely for verified `WaitingApproval` or `Paused` states.
    pub fn check_idle_shutdown(&mut self) -> AppResult<Option<DaemonState>> {
        if let Some(fatal_state) = self.drain_fatal_control_events_first() {
            return Ok(Some(fatal_state));
        }
        if self.config.mode != DaemonMode::Auto {
            return Ok(None);
        }
        let Some(control) = self.control.clone() else {
            return Ok(None);
        };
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

        // Atomically close admission before verifying durable locks.
        let attempt_id = {
            let mut adm = control.lock_admission();
            if adm.daemon_state != DaemonState::Ready
                || adm.shutdown_in_progress
                || adm.in_flight_work > 0
                || adm.active_workers > 0
            {
                return Ok(None);
            }
            let next_id = match adm.next_attempt_id() {
                Ok(id) => id,
                Err(err) => {
                    drop(adm);
                    control.record_runtime_diagnostic("check_idle_shutdown", &err, false);
                    return Err(err);
                }
            };
            adm.daemon_state = DaemonState::Draining;
            adm.shutdown_in_progress = true;
            adm.active_shutdown_mode = Some(ShutdownMode::RefuseIfBusy);
            adm.shutdown_phase = ShutdownPhase::RequestAccepted;
            adm.shutdown_attempt_id = next_id;
            next_id
        };
        self.transport.begin_draining();

        // Must verify there are no active workers or non-quiescent locks before stopping.
        let quiescence_result = control.check_quiescent();
        if let Some(fatal_state) = self.drain_fatal_control_events_first() {
            return Ok(Some(fatal_state));
        }
        match quiescence_result {
            Ok(Ok(())) => {
                control.set_shutdown_phase(ShutdownPhase::DrainCompleted);
                self.cleanup_canonical(DaemonState::Stopped);
                if self.db_ownership == DbSingletonOwnership::LostOrUncertain
                    || self.post_release_fatal_observed
                    || !self.cleanup_errors.is_empty()
                {
                    let _ = control.set_state(DaemonState::FailedClosed);
                    self.last_shutdown_outcome = None;
                    Ok(Some(DaemonState::FailedClosed))
                } else {
                    control.set_state(DaemonState::Stopped)?;
                    self.last_shutdown_outcome = Some(ShutdownOutcome::StoppedCleanly);
                    Ok(Some(DaemonState::Stopped))
                }
            }
            Ok(Err(_)) => {
                match control.rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy) {
                    RollbackOutcome::RolledBackToReady => {
                        self.transport.resume_ready();
                        Ok(None)
                    }
                    RollbackOutcome::AlreadyTerminal(terminal) => Ok(Some(terminal)),
                    RollbackOutcome::SupersededByDrain { .. }
                    | RollbackOutcome::AttemptMismatch { .. } => Ok(None),
                }
            }
            Err(err) => {
                if is_fatal_singleton_fencing_error(&err) {
                    let safe = project_safe_error(&err);
                    return Ok(self.handle_fatal_control_event(format!(
                        "fatal singleton fencing error during quiescence check: {}",
                        safe.error_code
                    )));
                }
                let outcome =
                    control.rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy);
                let superseded = matches!(outcome, RollbackOutcome::SupersededByDrain { .. });
                control.record_runtime_diagnostic("check_idle_shutdown", &err, superseded);
                if matches!(outcome, RollbackOutcome::RolledBackToReady) {
                    self.transport.resume_ready();
                }
                if let RollbackOutcome::AlreadyTerminal(terminal) = outcome {
                    return Ok(Some(terminal));
                }
                Err(err)
            }
        }
    }

    fn drain_fatal_control_events_first(&mut self) -> Option<DaemonState> {
        self.pop_pending_or_channel_fatal_event()
            .and_then(|reason| self.handle_fatal_control_event(reason))
    }

    fn finish_stop_after_quiescence(
        &mut self,
        control: &DaemonControlRef,
    ) -> AppResult<Option<DaemonState>> {
        if let Some(fatal_state) = self.drain_fatal_control_events_first() {
            return Ok(Some(fatal_state));
        }
        control.set_shutdown_phase(ShutdownPhase::DrainCompleted);
        self.cleanup_canonical(DaemonState::Stopped);
        if self.db_ownership == DbSingletonOwnership::LostOrUncertain
            || self.post_release_fatal_observed
        {
            let _ = control.set_state(DaemonState::FailedClosed);
            self.last_shutdown_outcome = None;
            return Ok(Some(DaemonState::FailedClosed));
        }
        if self.cleanup_errors.is_empty() {
            control.set_state(DaemonState::Stopped)?;
            self.last_shutdown_outcome = Some(ShutdownOutcome::StoppedCleanly);
            Ok(Some(DaemonState::Stopped))
        } else {
            let _ = control.set_state(DaemonState::FailedClosed);
            self.last_shutdown_outcome = None;
            Err(AppError::Conflict {
                kind: "CANONICAL_CLEANUP_FAILED".to_string(),
                message: self.cleanup_errors.join("; "),
            })
        }
    }

    fn handle_fatal_control_event(&mut self, reason: String) -> Option<DaemonState> {
        self.record_fatal_cleanup_reason(reason);
        self.cleanup_canonical(DaemonState::FailedClosed);
        Some(DaemonState::FailedClosed)
    }

    fn handle_external_signal_attempt_exhaustion(&mut self, err: AppError) -> DaemonState {
        if let Some(fatal_state) = self.drain_fatal_control_events_first() {
            return fatal_state;
        }
        if let Some(c) = self.control.as_ref() {
            c.record_runtime_diagnostic("external_stop_signal", &err, false);
            let _ = c.set_state(DaemonState::FailedClosed);
        }
        self.last_shutdown_outcome = None;
        // NOTE: Attempt ID exhaustion is NOT singleton ownership loss.
        // Preserve VerifiedOwned DB release when clean, and skip only if LostOrUncertain.
        self.cleanup_canonical(DaemonState::FailedClosed);
        // FailedClosed exit carries the terminal reason separately from cleanup failures,
        // never polluting cleanup_errors unless canonical cleanup itself failed.
        DaemonState::FailedClosed
    }

    /// Processes a single pending control event if present, returning `Some(final_state)` if terminated.
    pub fn process_control_event(
        &mut self,
        event: DaemonControlEvent,
    ) -> AppResult<Option<DaemonState>> {
        match event {
            DaemonControlEvent::HeartbeatLost(reason)
            | DaemonControlEvent::FatalStorageFencing(reason) => {
                Ok(self.handle_fatal_control_event(reason))
            }
            DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy) => {
                if let Some(fatal_state) = self.drain_fatal_control_events_first() {
                    return Ok(Some(fatal_state));
                }
                let control = self.control.clone().expect("control initialized");
                let attempt_id = {
                    let mut adm = control.lock_admission();
                    match adm.daemon_state {
                        DaemonState::Ready => {
                            if adm.in_flight_work > 0 || adm.active_workers > 0 {
                                return Err(AppError::Conflict {
                                    kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                                    message: format!(
                                        "refusing daemon shutdown while active work exists (in_flight={}, workers={})",
                                        adm.in_flight_work, adm.active_workers
                                    ),
                                });
                            }
                            let next_id = match adm.next_attempt_id() {
                                Ok(id) => id,
                                Err(err) => {
                                    drop(adm);
                                    control.record_runtime_diagnostic(
                                        "process_control_event.refuse_if_busy",
                                        &err,
                                        false,
                                    );
                                    return Err(err);
                                }
                            };
                            adm.daemon_state = DaemonState::Draining;
                            adm.shutdown_in_progress = true;
                            adm.active_shutdown_mode = Some(ShutdownMode::RefuseIfBusy);
                            adm.shutdown_phase = ShutdownPhase::RequestAccepted;
                            adm.shutdown_attempt_id = next_id;
                            next_id
                        }
                        DaemonState::Draining
                            if adm.shutdown_in_progress
                                && adm.active_shutdown_mode == Some(ShutdownMode::RefuseIfBusy) =>
                        {
                            // Already atomically closed by request_shutdown(RefuseIfBusy).
                            adm.shutdown_attempt_id
                        }
                        DaemonState::Draining => {
                            return Err(AppError::Conflict {
                                kind: "ENGINE_DRAINING".to_string(),
                                message: "daemon is already draining".to_string(),
                            });
                        }
                        DaemonState::Stopped => return Ok(Some(DaemonState::Stopped)),
                        DaemonState::FailedClosed => return Ok(Some(DaemonState::FailedClosed)),
                        st => {
                            return Err(AppError::Conflict {
                                kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                                message: format!("cannot stop from state {st:?}"),
                            });
                        }
                    }
                };

                let quiescence_result = control.check_quiescent();
                if let Some(fatal_state) = self.drain_fatal_control_events_first() {
                    return Ok(Some(fatal_state));
                }
                match quiescence_result {
                    Ok(Ok(())) => self.finish_stop_after_quiescence(&control),
                    Ok(Err(reason)) => {
                        match control
                            .rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy)
                        {
                            RollbackOutcome::RolledBackToReady => Err(AppError::Conflict {
                                kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                                message: format!(
                                    "refusing daemon shutdown while active work exists: {reason}"
                                ),
                            }),
                            RollbackOutcome::AlreadyTerminal(terminal) => Ok(Some(terminal)),
                            RollbackOutcome::SupersededByDrain { .. }
                            | RollbackOutcome::AttemptMismatch { .. } => Err(AppError::Conflict {
                                kind: "ENGINE_DRAINING".to_string(),
                                message: format!(
                                    "RefuseIfBusy superseded while active work exists: {reason}"
                                ),
                            }),
                        }
                    }
                    Err(err) => {
                        if is_fatal_singleton_fencing_error(&err) {
                            let safe = project_safe_error(&err);
                            return Ok(self.handle_fatal_control_event(format!(
                                "fatal singleton fencing error during quiescence check: {}",
                                safe.error_code
                            )));
                        }
                        let outcome = control
                            .rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy);
                        let superseded =
                            matches!(outcome, RollbackOutcome::SupersededByDrain { .. });
                        control.record_runtime_diagnostic(
                            "process_control_event.refuse_if_busy",
                            &err,
                            superseded,
                        );
                        if let RollbackOutcome::AlreadyTerminal(terminal) = outcome {
                            return Ok(Some(terminal));
                        }
                        Err(err)
                    }
                }
            }
            DaemonControlEvent::Shutdown(ShutdownMode::Drain { timeout_secs }) => {
                self.process_drain_event(timeout_secs, "process_control_event.drain")
            }
        }
    }

    fn process_drain_event(
        &mut self,
        timeout_secs: u64,
        diagnostic_source: &'static str,
    ) -> AppResult<Option<DaemonState>> {
        if let Some(fatal_state) = self.drain_fatal_control_events_first() {
            return Ok(Some(fatal_state));
        }
        if timeout_secs == 0 || timeout_secs > MAX_DRAIN_TIMEOUT_SECS {
            return Err(AppError::ValidationFailed {
                message: format!(
                    "drain timeout_secs ({timeout_secs}) must be within 1..={MAX_DRAIN_TIMEOUT_SECS}"
                ),
                diagnostics: Vec::new(),
            });
        }
        let control = self.control.clone().expect("control initialized");
        let (attempt_id, effective_timeout_secs) = {
            let mut adm = control.lock_admission();
            match adm.daemon_state {
                DaemonState::Ready => {
                    let next_id = match adm.next_attempt_id() {
                        Ok(id) => id,
                        Err(err) => {
                            drop(adm);
                            if diagnostic_source != "external_stop_signal" {
                                control.record_runtime_diagnostic(diagnostic_source, &err, false);
                            }
                            return Err(err);
                        }
                    };
                    adm.daemon_state = DaemonState::Draining;
                    adm.shutdown_in_progress = true;
                    adm.active_shutdown_mode = Some(ShutdownMode::Drain { timeout_secs });
                    adm.shutdown_phase = ShutdownPhase::RequestAccepted;
                    adm.shutdown_attempt_id = next_id;
                    (next_id, timeout_secs)
                }
                DaemonState::Draining => {
                    if !adm.shutdown_in_progress {
                        return Err(AppError::Conflict {
                            kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                            message:
                                "daemon is in Draining state without active shutdown_in_progress"
                                    .to_string(),
                        });
                    }
                    match adm.active_shutdown_mode {
                        Some(ShutdownMode::Drain {
                            timeout_secs: existing_timeout_secs,
                        }) => {
                            // Preserve pre-accepted Drain timeout and attempt ID.
                            (adm.shutdown_attempt_id, existing_timeout_secs)
                        }
                        Some(ShutdownMode::RefuseIfBusy) => {
                            let next_id = match adm.next_attempt_id() {
                                Ok(id) => id,
                                Err(err) => {
                                    drop(adm);
                                    if diagnostic_source != "external_stop_signal" {
                                        control.record_runtime_diagnostic(
                                            diagnostic_source,
                                            &err,
                                            false,
                                        );
                                    }
                                    return Err(err);
                                }
                            };
                            adm.active_shutdown_mode = Some(ShutdownMode::Drain { timeout_secs });
                            adm.shutdown_phase = ShutdownPhase::RequestAccepted;
                            adm.shutdown_attempt_id = next_id;
                            (next_id, timeout_secs)
                        }
                        None => {
                            return Err(AppError::Conflict {
                                kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                                message: "daemon is in Draining state without active_shutdown_mode"
                                    .to_string(),
                            });
                        }
                    }
                }
                DaemonState::Stopped => return Ok(Some(DaemonState::Stopped)),
                DaemonState::FailedClosed => return Ok(Some(DaemonState::FailedClosed)),
                st => {
                    return Err(AppError::Conflict {
                        kind: "ILLEGAL_DAEMON_STATE_TRANSITION".to_string(),
                        message: format!("cannot drain from state {st:?}"),
                    });
                }
            }
        };
        self.transport.begin_draining();

        let deadline = UtcTimestamp::from_datetime(
            self.clock.now_utc().as_datetime()
                + ChronoDuration::seconds(effective_timeout_secs as i64),
        );
        loop {
            if let Some(fatal_state) = self.drain_fatal_control_events_first() {
                return Ok(Some(fatal_state));
            }
            while let Some(pending) = self.pending_control_events.pop_front() {
                match pending {
                    DaemonControlEvent::HeartbeatLost(reason)
                    | DaemonControlEvent::FatalStorageFencing(reason) => {
                        return Ok(self.handle_fatal_control_event(reason));
                    }
                    DaemonControlEvent::Shutdown(_) => {
                        // Coalesce duplicate shutdown signals while drain is in progress.
                    }
                }
            }

            let quiescence_result = control.check_quiescent();
            if let Some(fatal_state) = self.drain_fatal_control_events_first() {
                return Ok(Some(fatal_state));
            }
            match quiescence_result {
                Ok(Ok(())) => return self.finish_stop_after_quiescence(&control),
                Ok(Err(reason)) => {
                    if self.clock.now_utc() >= deadline {
                        // OQ-M05-02: Never force-terminate on timeout or uncertainty.
                        let outcome = control.rollback_shutdown_if_attempt(
                            attempt_id,
                            ShutdownMode::Drain {
                                timeout_secs: effective_timeout_secs,
                            },
                        );
                        let err = AppError::Conflict {
                            kind: "ABORT_SHUTDOWN_UNCERTAIN".to_string(),
                            message: format!(
                                "drain timeout ({effective_timeout_secs}s) expired before quiescence: {reason}; keeping daemon alive"
                            ),
                        };
                        control.record_runtime_diagnostic(diagnostic_source, &err, false);
                        if matches!(outcome, RollbackOutcome::RolledBackToReady) {
                            self.transport.resume_ready();
                        }
                        if let RollbackOutcome::AlreadyTerminal(terminal) = outcome {
                            return Ok(Some(terminal));
                        }
                        return Err(err);
                    }
                    match self
                        .control_rx
                        .recv_timeout(Duration::from_millis(self.config.drain_poll_ms.max(1)))
                    {
                        Ok(
                            DaemonControlEvent::HeartbeatLost(reason)
                            | DaemonControlEvent::FatalStorageFencing(reason),
                        ) => {
                            return Ok(self.handle_fatal_control_event(reason));
                        }
                        Ok(DaemonControlEvent::Shutdown(_)) => {
                            // Coalesce while active drain continues toward original deadline.
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => {
                            return Ok(self.handle_fatal_control_event(
                                "control channel disconnected during drain".to_string(),
                            ));
                        }
                    }
                }
                Err(err) => {
                    if is_fatal_singleton_fencing_error(&err) {
                        let safe = project_safe_error(&err);
                        return Ok(self.handle_fatal_control_event(format!(
                            "fatal singleton fencing error during quiescence check: {}",
                            safe.error_code
                        )));
                    }
                    // Lock / quiescence uncertain -> abort shutdown and keep daemon alive.
                    let outcome = control.rollback_shutdown_if_attempt(
                        attempt_id,
                        ShutdownMode::Drain {
                            timeout_secs: effective_timeout_secs,
                        },
                    );
                    control.record_runtime_diagnostic(diagnostic_source, &err, false);
                    if matches!(outcome, RollbackOutcome::RolledBackToReady) {
                        self.transport.resume_ready();
                    }
                    if let RollbackOutcome::AlreadyTerminal(terminal) = outcome {
                        return Ok(Some(terminal));
                    }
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

    /// Runs the main-thread lifecycle loop until `Stopped` or `FailedClosed`, holding the
    /// thread-affine OS Mutex on this exact thread and releasing it cleanly at exit.
    pub fn run_until_stopped(&mut self, external_stop_flag: Option<&AtomicBool>) -> DaemonState {
        self.run_until_stopped_inner(external_stop_flag, None)
    }

    /// Runs the main-thread lifecycle loop using generation-tracked [`ExternalStopSignal`]
    /// so stale drain requests are consumed without erasing newer concurrent stop signals (NB-03).
    pub fn run_until_stopped_with_signal(
        &mut self,
        external_stop_signal: Option<&ExternalStopSignal>,
    ) -> DaemonState {
        self.run_until_stopped_inner(None, external_stop_signal)
    }

    fn run_until_stopped_inner(
        &mut self,
        external_stop_flag: Option<&AtomicBool>,
        external_stop_signal: Option<&ExternalStopSignal>,
    ) -> DaemonState {
        let mut consumed_gen: u64 = 0;

        loop {
            if let Some(fatal_state) = self.drain_fatal_control_events_first() {
                return fatal_state;
            }

            if let Some(flag) = external_stop_flag {
                if flag.swap(false, Ordering::SeqCst) {
                    let res = self.process_drain_event(30, "external_stop_signal");
                    if matches!(
                        self.state(),
                        DaemonState::Stopped | DaemonState::FailedClosed
                    ) {
                        return self.state();
                    }
                    if let Err(err) = res {
                        if matches!(
                            err,
                            AppError::Conflict { ref kind, .. }
                                if kind == "SHUTDOWN_ATTEMPT_ID_OVERFLOW"
                        ) {
                            return self.handle_external_signal_attempt_exhaustion(err);
                        }
                    }
                }
            }

            if let Some(sig) = external_stop_signal {
                if let Some(sig_attempt) = sig.take_pending_attempt(consumed_gen) {
                    let res = self.process_drain_event(30, "external_stop_signal");
                    if matches!(
                        self.state(),
                        DaemonState::Stopped | DaemonState::FailedClosed
                    ) {
                        return self.state();
                    }
                    if let SignalAttempt::Generation(attempt_gen) = sig_attempt {
                        // Consume only up to `attempt_gen`; any signal emitted during Drain or timeout
                        // cleanup has generation > `attempt_gen` (or `overflow_pending` latched) and
                        // remains observable on the next iteration.
                        consumed_gen = attempt_gen;
                    }
                    if let Err(err) = res {
                        if matches!(
                            err,
                            AppError::Conflict { ref kind, .. }
                                if kind == "SHUTDOWN_ATTEMPT_ID_OVERFLOW"
                        ) {
                            return self.handle_external_signal_attempt_exhaustion(err);
                        }
                    }
                }
            }

            if let Some(ev) = self.pending_control_events.pop_front() {
                match self.process_control_event(ev) {
                    Ok(Some(final_state)) => return final_state,
                    Ok(None) => {}
                    Err(_) => {
                        let st = self.state();
                        if matches!(st, DaemonState::Stopped | DaemonState::FailedClosed) {
                            return st;
                        }
                    }
                }
                continue;
            }

            match self.control_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ev) => {
                    if matches!(ev, DaemonControlEvent::Shutdown(_)) {
                        if let Some(fatal_state) = self.drain_fatal_control_events_first() {
                            return fatal_state;
                        }
                    }
                    match self.process_control_event(ev) {
                        Ok(Some(final_state)) => return final_state,
                        Ok(None) => {}
                        Err(_) => {
                            let st = self.state();
                            if matches!(st, DaemonState::Stopped | DaemonState::FailedClosed) {
                                return st;
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => match self.check_idle_shutdown() {
                    Ok(Some(final_state)) => return final_state,
                    Ok(None) => {}
                    Err(_) => {
                        let st = self.state();
                        if matches!(st, DaemonState::Stopped | DaemonState::FailedClosed) {
                            return st;
                        }
                    }
                },
                Err(RecvTimeoutError::Disconnected) => {
                    return self
                        .handle_fatal_control_event("control channel disconnected".to_string())
                        .unwrap_or(DaemonState::FailedClosed);
                }
            }
        }
    }

    fn cleanup_canonical(&mut self, target_terminal: DaemonState) {
        if self.cleanup_executed {
            return;
        }
        self.cleanup_executed = true;

        // 1. Transport cleanup (idempotent)
        self.transport.stop_and_cleanup();

        let incomplete_teardown = self
            .control
            .as_ref()
            .is_some_and(|c| c.inner.incomplete_teardown_signaled.load(Ordering::SeqCst));

        if incomplete_teardown {
            // Incomplete teardown contract:
            // - Skip HeartbeatHandle::stop_and_join() (detached worker may hold SQLite busy locks)
            // - Seal DbReleaseGatePhase and skip DB singleton release
            // - Retain OS Mutex + LockFileEx handles without calling os_guard.release()
            // - Force DaemonState::FailedClosed
            let _ = self.observe_fatal_events_during_cleanup(DaemonState::FailedClosed);
            self.record_fatal_cleanup_reason("TRANSPORT_TEARDOWN_INCOMPLETE".to_string());
            if self.os_guard.is_some() {
                self.os_guard_retained_incomplete = true;
            }
            return;
        }

        // 2. Heartbeat thread stop & join
        if let Some(mut hb) = self.heartbeat.take() {
            hb.stop_and_join();
        }

        // 2.5 & 3. Linearized gate authorization + conditional DB singleton in-place CAS release.
        let release_authorized = self.observe_fatal_events_during_cleanup(target_terminal);
        if release_authorized {
            let mut flight_guard = DbReleaseFlightGuard {
                control: self.control.as_ref(),
                disarmed: false,
            };
            let release_res = if let Some(storage) = self.storage.as_ref() {
                let now_utc = self.clock.now_utc().to_rfc3339_utc();
                storage.release_singleton_lock_in_place(
                    &self.owner_id,
                    self.fencing_token,
                    &now_utc,
                )
            } else {
                Ok(())
            };
            flight_guard.disarmed = true;
            drop(flight_guard);
            self.finalize_db_release_gate(release_res);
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
        if !self.cleanup_executed && (self.os_guard.is_some() || self.heartbeat.is_some()) {
            let terminal = match self.state() {
                DaemonState::FailedClosed => DaemonState::FailedClosed,
                _ => DaemonState::Stopped,
            };
            self.cleanup_canonical(terminal);
        }
    }
}

struct DbReleaseFlightGuard<'a> {
    control: Option<&'a DaemonControlRef>,
    disarmed: bool,
}

impl Drop for DbReleaseFlightGuard<'_> {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Some(c) = self.control {
            if let Ok(mut gate) = c.inner.ownership_gate.lock() {
                gate.phase = DbReleaseGatePhase::Sealed;
                gate.db_release_sealed = true;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct BootFailure {
    pub state: DaemonState,
    pub error: AppError,
    pub cleanup_errors: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar};
    use std::thread;
    use std::time::Instant;

    struct TimedBarrier {
        parties: usize,
        label: &'static str,
        state: Mutex<(usize, usize, bool)>,
        cv: Condvar,
    }

    impl TimedBarrier {
        fn new(parties: usize, label: &'static str) -> Self {
            Self {
                parties,
                label,
                state: Mutex::new((0, 0, false)),
                cv: Condvar::new(),
            }
        }

        fn wait(&self) {
            let timeout = Duration::from_secs(5);
            let deadline = Instant::now() + timeout;
            let mut g = match self.state.lock() {
                Ok(guard) => guard,
                Err(_) => panic!(
                    "TimedBarrier '{}' observed poisoned mutex after prior timeout",
                    self.label
                ),
            };
            if g.2 {
                let arrived = g.0;
                drop(g);
                panic!(
                    "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                    self.label, arrived, self.parties
                );
            }
            let gen = g.1;
            g.0 += 1;
            if g.0 >= self.parties {
                g.0 = 0;
                g.1 = gen + 1;
                self.cv.notify_all();
                return;
            }
            while g.1 == gen {
                if g.2 {
                    let arrived = g.0;
                    drop(g);
                    panic!(
                        "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                        self.label, arrived, self.parties
                    );
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let arrived = g.0;
                    g.2 = true;
                    self.cv.notify_all();
                    drop(g);
                    panic!(
                        "TimedBarrier '{}' timed out after {:?} ({}/{} arrived)",
                        self.label, timeout, arrived, self.parties
                    );
                }
                let (next_guard, res) = match self.cv.wait_timeout(g, remaining) {
                    Ok(v) => v,
                    Err(_) => panic!(
                        "TimedBarrier '{}' observed poisoned mutex while waiting",
                        self.label
                    ),
                };
                g = next_guard;
                if g.2 {
                    let arrived = g.0;
                    drop(g);
                    panic!(
                        "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                        self.label, arrived, self.parties
                    );
                }
                if res.timed_out() && g.1 == gen {
                    let arrived = g.0;
                    g.2 = true;
                    self.cv.notify_all();
                    drop(g);
                    panic!(
                        "TimedBarrier '{}' timed out after {:?} ({}/{} arrived)",
                        self.label, timeout, arrived, self.parties
                    );
                }
            }
        }
    }

    struct UnitFixedClock(Mutex<UtcTimestamp>);

    impl UnitFixedClock {
        fn new() -> Self {
            Self(Mutex::new(UtcTimestamp::now()))
        }
        fn advance_secs(&self, secs: i64) {
            let mut g = self.0.lock().unwrap();
            *g = UtcTimestamp::from_datetime(g.as_datetime() + ChronoDuration::seconds(secs));
        }
    }

    impl ClockPort for UnitFixedClock {
        fn now_utc(&self) -> UtcTimestamp {
            *self.0.lock().unwrap()
        }
    }

    struct UnitOsGuard {
        hash: String,
        path: PathBuf,
        released: Arc<AtomicUsize>,
    }

    impl OsSingletonGuard for UnitOsGuard {
        fn profile_hash(&self) -> &str {
            &self.hash
        }
        fn lock_file_path(&self) -> &Path {
            &self.path
        }
        fn release(self: Box<Self>) -> AppResult<()> {
            self.released.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct UnitOsPort {
        released: Arc<AtomicUsize>,
    }

    impl OsSingletonPort for UnitOsPort {
        fn acquire_profile_singleton(
            &self,
            identity: &ProfileIdentityRef,
            _instance_id: &str,
            _pid: u32,
        ) -> AppResult<SingletonAcquireOutcome> {
            Ok(SingletonAcquireOutcome::Acquired {
                guard: Box::new(UnitOsGuard {
                    hash: identity.profile_hash.clone(),
                    path: identity.lock_file_path.clone(),
                    released: Arc::clone(&self.released),
                }),
                prior_abandoned_crash: false,
            })
        }

        fn verify_process_liveness(
            &self,
            _pid: u32,
            _expected_started_at_unix_ms: Option<i64>,
        ) -> ProcessLiveness {
            ProcessLiveness::Dead
        }
    }

    type UnitVoidHook = Box<dyn FnOnce() + Send + Sync>;

    struct UnitTransport {
        resume_calls: AtomicUsize,
        cleanups: AtomicUsize,
        stop_cleanup_hooks: Mutex<VecDeque<UnitVoidHook>>,
        events: Mutex<Vec<&'static str>>,
    }

    impl UnitTransport {
        fn new() -> Self {
            Self {
                resume_calls: AtomicUsize::new(0),
                cleanups: AtomicUsize::new(0),
                stop_cleanup_hooks: Mutex::new(VecDeque::new()),
                events: Mutex::new(Vec::new()),
            }
        }
    }

    impl DaemonTransportHook for UnitTransport {
        fn bind_endpoint(&self, _: &DaemonBootContext) -> AppResult<()> {
            self.events.lock().unwrap().push("bind_endpoint");
            Ok(())
        }
        fn start_serving(&self, _: Arc<dyn DaemonControlHandle>) -> AppResult<()> {
            self.events.lock().unwrap().push("start_serving");
            Ok(())
        }
        fn begin_draining(&self) {
            self.events.lock().unwrap().push("begin_draining");
        }
        fn resume_ready(&self) {
            self.events.lock().unwrap().push("resume_ready");
            self.resume_calls.fetch_add(1, Ordering::SeqCst);
        }
        fn stop_and_cleanup(&self) {
            self.events.lock().unwrap().push("stop_and_cleanup");
            self.cleanups.fetch_add(1, Ordering::SeqCst);
            if let Some(hook) = self.stop_cleanup_hooks.lock().unwrap().pop_front() {
                hook();
            }
        }
    }

    type UnitListLocksHook = Box<dyn FnOnce() -> AppResult<Vec<ExecutionLockInfo>> + Send>;
    type UnitRenewHook = Box<dyn FnOnce() -> AppResult<crate::ports::RenewedLockInfo> + Send>;
    type UnitReleaseHook = Box<dyn FnOnce() -> AppResult<()> + Send>;

    struct UnitStubStorage {
        locks: Mutex<HashMap<String, ExecutionLockInfo>>,
        list_locks_results: Mutex<VecDeque<AppResult<Vec<ExecutionLockInfo>>>>,
        list_locks_hooks: Mutex<VecDeque<UnitListLocksHook>>,
        renew_hooks: Mutex<VecDeque<UnitRenewHook>>,
        release_hooks: Mutex<VecDeque<UnitReleaseHook>>,
        release_singleton_calls: AtomicUsize,
    }

    impl UnitStubStorage {
        fn new() -> Self {
            Self {
                locks: Mutex::new(HashMap::new()),
                list_locks_results: Mutex::new(VecDeque::new()),
                list_locks_hooks: Mutex::new(VecDeque::new()),
                renew_hooks: Mutex::new(VecDeque::new()),
                release_hooks: Mutex::new(VecDeque::new()),
                release_singleton_calls: AtomicUsize::new(0),
            }
        }
    }

    impl StoragePort for UnitStubStorage {
        fn get_storage_status(&self) -> AppResult<crate::ports::StorageStatus> {
            unimplemented!()
        }
        fn insert_project(
            &self,
            _: &crate::ports::NewProjectRow,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn list_projects(&self) -> AppResult<Vec<crate::dto::ProjectRecord>> {
            unimplemented!()
        }
        fn get_project(
            &self,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<Option<crate::dto::ProjectRecord>> {
            unimplemented!()
        }
        fn update_project_metadata(
            &self,
            _: &gantry_domain::ProjectId,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<&str>,
            _: &str,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn set_project_status(
            &self,
            _: &gantry_domain::ProjectId,
            _: gantry_domain::ProjectStatus,
            _: &str,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn commit_harness_scan(
            &self,
            _: &crate::ports::CommitScanPayload,
        ) -> AppResult<Vec<crate::dto::HarnessArtifactSummary>> {
            unimplemented!()
        }
        fn record_failed_scan(
            &self,
            _: &gantry_domain::ScanId,
            _: &gantry_domain::ProjectId,
            _: &str,
            _: &str,
            _: &str,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn list_harness_artifacts(
            &self,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<Vec<crate::dto::HarnessArtifactSummary>> {
            unimplemented!()
        }
        fn get_harness_artifact(
            &self,
            _: &gantry_domain::ProjectId,
            _: &str,
        ) -> AppResult<Option<crate::dto::HarnessArtifactSummary>> {
            unimplemented!()
        }
        fn get_latest_snapshot(
            &self,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<Option<crate::dto::HarnessSnapshotSummary>> {
            unimplemented!()
        }
        fn get_snapshot_by_id(
            &self,
            _: &gantry_domain::HarnessSnapshotId,
        ) -> AppResult<Option<crate::dto::HarnessSnapshotSummary>> {
            unimplemented!()
        }
        fn record_baseline_validation(
            &self,
            _: &gantry_domain::ValidationReportId,
            _: &gantry_domain::ProjectId,
            _: Option<&gantry_domain::HarnessSnapshotId>,
            _: gantry_domain::ValidationStatus,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn get_latest_baseline_validation(
            &self,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<Option<crate::dto::HarnessValidationResult>> {
            unimplemented!()
        }
        fn insert_change_request(
            &self,
            _: &crate::ports::NewChangeRequestRow,
        ) -> AppResult<crate::dto::ChangeRequestSummary> {
            unimplemented!()
        }
        fn get_change_request(
            &self,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<Option<crate::dto::ChangeRequestSummary>> {
            unimplemented!()
        }
        fn list_change_requests(
            &self,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::dto::ChangeRequestSummary>> {
            unimplemented!()
        }
        fn replace_change_plan(&self, _: &crate::ports::ReplacePlanPayload) -> AppResult<()> {
            unimplemented!()
        }
        fn list_change_items(
            &self,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<Vec<crate::dto::ChangeItemRecord>> {
            unimplemented!()
        }
        fn record_change_validation(
            &self,
            _: &crate::ports::NewChangeValidationRow,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn get_latest_change_validation(
            &self,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<Option<crate::dto::HarnessValidationResult>> {
            unimplemented!()
        }
        fn create_approval_request(
            &self,
            _: &crate::ports::NewApprovalRequestRow,
        ) -> AppResult<crate::dto::ApprovalRequestRecord> {
            unimplemented!()
        }
        fn list_approvals_for_change(
            &self,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<Vec<crate::dto::ApprovalRequestRecord>> {
            unimplemented!()
        }
        fn get_approval_request(
            &self,
            _: &gantry_domain::ApprovalRequestId,
        ) -> AppResult<Option<crate::dto::ApprovalRequestRecord>> {
            unimplemented!()
        }
        fn record_approval_decision(
            &self,
            _: &crate::dto::ApprovalDecisionRecord,
            _: gantry_domain::ApprovalRequestStatus,
            _: Option<gantry_domain::ChangeRequestStatus>,
            _: &str,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn invalidate_pending_approvals(
            &self,
            _: &gantry_domain::ChangeRequestId,
            _: &str,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn acquire_execution_lock(
            &self,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
            _: &str,
            _: i64,
            _: &str,
        ) -> AppResult<i64> {
            unimplemented!()
        }
        fn release_execution_lock(&self, _: &str, _: &str) -> AppResult<()> {
            unimplemented!()
        }
        fn update_change_status(
            &self,
            _: &gantry_domain::ChangeRequestId,
            _: gantry_domain::ChangeRequestStatus,
            _: Option<bool>,
            _: Option<&str>,
            _: &str,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn update_change_item_apply_state(
            &self,
            _: &gantry_domain::ChangeItemId,
            _: gantry_domain::ItemApplyState,
            _: Option<&str>,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn append_change_journal(
            &self,
            _: &gantry_domain::ChangeRequestId,
            _: &str,
            _: &str,
            _: &str,
        ) -> AppResult<crate::dto::JournalEntryRecord> {
            unimplemented!()
        }
        fn list_change_journal(
            &self,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<Vec<crate::dto::JournalEntryRecord>> {
            unimplemented!()
        }
        fn list_recovery_change_requests(
            &self,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::dto::ChangeRequestSummary>> {
            Ok(vec![])
        }
        fn append_audit_event(
            &self,
            _: &crate::ports::NewAuditEventRow,
        ) -> AppResult<crate::dto::AuditEventRecord> {
            unimplemented!()
        }
        fn list_audit_events(
            &self,
            _: Option<&gantry_domain::ProjectId>,
            _: usize,
        ) -> AppResult<Vec<crate::dto::AuditEventRecord>> {
            unimplemented!()
        }
        fn append_event_stream(&self, _: &crate::ports::NewEventStreamRow) -> AppResult<i64> {
            unimplemented!()
        }
        fn poll_event_stream(
            &self,
            _: Option<&gantry_domain::ProjectId>,
            _: i64,
            _: usize,
        ) -> AppResult<(Vec<crate::graph_dto::EventEnvelope>, i64)> {
            unimplemented!()
        }
        fn check_or_begin_idempotency(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
        ) -> AppResult<crate::ports::IdempotencyCheckOutcome> {
            unimplemented!()
        }
        fn complete_idempotency(&self, _: &str, _: &str, _: Option<&str>) -> AppResult<()> {
            unimplemented!()
        }
        fn verify_execution_lock_fencing(&self, _: &str, _: &str, _: i64) -> AppResult<()> {
            Ok(())
        }
        fn get_execution_lock_info(
            &self,
            resource_key: &str,
        ) -> AppResult<Option<ExecutionLockInfo>> {
            Ok(self.locks.lock().unwrap().get(resource_key).cloned())
        }
        fn list_execution_locks(&self) -> AppResult<Vec<ExecutionLockInfo>> {
            if let Some(hook) = self.list_locks_hooks.lock().unwrap().pop_front() {
                return hook();
            }
            if let Some(res) = self.list_locks_results.lock().unwrap().pop_front() {
                return res;
            }
            Ok(self.locks.lock().unwrap().values().cloned().collect())
        }
        fn renew_execution_lock(
            &self,
            resource_key: &str,
            owner_id: &str,
            expected_fencing_token: i64,
            ttl_seconds: i64,
            now_utc: &str,
        ) -> AppResult<crate::ports::RenewedLockInfo> {
            if let Some(hook) = self.renew_hooks.lock().unwrap().pop_front() {
                return hook();
            }
            let now_ts = UtcTimestamp::parse_rfc3339(now_utc).unwrap();
            let exp = UtcTimestamp::from_datetime(
                now_ts.as_datetime() + ChronoDuration::seconds(ttl_seconds.max(1)),
            )
            .to_rfc3339_utc();
            Ok(crate::ports::RenewedLockInfo {
                resource_key: resource_key.to_string(),
                owner_id: owner_id.to_string(),
                fencing_token: expected_fencing_token,
                heartbeat_at: now_utc.to_string(),
                expires_at: exp,
            })
        }
        fn claim_singleton_lock(
            &self,
            new_owner_id: &str,
            ttl_seconds: i64,
            now_utc: &str,
            _proof: Option<&VerifiedDeadOwnerProof>,
        ) -> AppResult<i64> {
            let now_ts = UtcTimestamp::parse_rfc3339(now_utc).unwrap();
            let exp = UtcTimestamp::from_datetime(
                now_ts.as_datetime() + ChronoDuration::seconds(ttl_seconds.max(1)),
            )
            .to_rfc3339_utc();
            self.locks.lock().unwrap().insert(
                SINGLETON_LOCK_KEY.to_string(),
                ExecutionLockInfo {
                    resource_key: SINGLETON_LOCK_KEY.to_string(),
                    owner_id: new_owner_id.to_string(),
                    fencing_token: 1,
                    heartbeat_at: now_utc.to_string(),
                    expires_at: exp,
                },
            );
            Ok(1)
        }
        fn release_singleton_lock_in_place(&self, _: &str, _: i64, _: &str) -> AppResult<()> {
            self.release_singleton_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(hook) = self.release_hooks.lock().unwrap().pop_front() {
                return hook();
            }
            Ok(())
        }
        fn insert_graph_run(
            &self,
            _: &crate::ports::NewGraphRunRow,
        ) -> AppResult<crate::graph_dto::GraphRunSummary> {
            unimplemented!()
        }
        fn get_graph_run_snapshot(
            &self,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<Option<crate::ports::GraphRunSnapshotRow>> {
            unimplemented!()
        }
        fn list_graph_runs(
            &self,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::graph_dto::GraphRunSummary>> {
            unimplemented!()
        }
        fn update_graph_run_state(
            &self,
            _: &gantry_domain::GraphRunId,
            _: gantry_domain::GraphRunStatus,
            _: i64,
            _: &gantry_graph::GraphRunUsage,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<i64>,
            _: &str,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn insert_node_execution(
            &self,
            _: &crate::ports::NewNodeExecutionRow,
        ) -> AppResult<crate::graph_dto::GraphNodeExecutionRecord> {
            unimplemented!()
        }
        fn update_node_execution(
            &self,
            _: &gantry_domain::NodeExecutionId,
            _: gantry_domain::NodeExecutionStatus,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<u64>,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<&str>,
            _: &str,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn list_node_executions(
            &self,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<Vec<crate::graph_dto::GraphNodeExecutionRecord>> {
            unimplemented!()
        }
        fn insert_tool_invocation(
            &self,
            _: &crate::ports::NewToolInvocationRow,
        ) -> AppResult<crate::graph_dto::ToolInvocationRecord> {
            unimplemented!()
        }
        fn list_tool_invocations(
            &self,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<Vec<crate::graph_dto::ToolInvocationRecord>> {
            unimplemented!()
        }
        fn insert_run_validation_report(
            &self,
            _: &crate::ports::NewRunValidationReportRow,
        ) -> AppResult<()> {
            unimplemented!()
        }
        fn insert_checkpoint(
            &self,
            _: &crate::ports::NewCheckpointRow,
        ) -> AppResult<crate::graph_dto::CheckpointRecord> {
            unimplemented!()
        }
        fn list_checkpoints(
            &self,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<Vec<crate::graph_dto::CheckpointRecord>> {
            unimplemented!()
        }
        fn append_graph_journal(
            &self,
            _: &gantry_domain::GraphRunId,
            _: &str,
            _: &str,
            _: &str,
        ) -> AppResult<crate::dto::JournalEntryRecord> {
            unimplemented!()
        }
        fn list_graph_journal(
            &self,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<Vec<crate::dto::JournalEntryRecord>> {
            unimplemented!()
        }
        fn create_node_approval_request(
            &self,
            _: &crate::ports::NewNodeApprovalRequestRow,
        ) -> AppResult<crate::dto::ApprovalRequestRecord> {
            unimplemented!()
        }
        fn list_approvals_for_run(
            &self,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<Vec<crate::dto::ApprovalRequestRecord>> {
            unimplemented!()
        }
        fn list_recovery_graph_runs(
            &self,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::graph_dto::GraphRunSummary>> {
            Ok(vec![])
        }
        fn upsert_tool_definition(
            &self,
            _: &gantry_graph::ToolDefinition,
            _: bool,
            _: &str,
        ) -> AppResult<(gantry_graph::ToolDefinition, String, String)> {
            unimplemented!()
        }
        fn list_tool_definitions(
            &self,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<(gantry_graph::ToolDefinition, String, String)>> {
            unimplemented!()
        }
        fn get_tool_definition(
            &self,
            _: &str,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Option<(gantry_graph::ToolDefinition, String, String)>> {
            unimplemented!()
        }
        fn set_tool_availability(
            &self,
            _: &str,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
            _: gantry_graph::ToolAvailability,
            _: &str,
        ) -> AppResult<(gantry_graph::ToolDefinition, String, String)> {
            unimplemented!()
        }
        fn upsert_provider_profile(
            &self,
            _: &gantry_graph::AgentProviderProfile,
            _: bool,
            _: &str,
        ) -> AppResult<(gantry_graph::AgentProviderProfile, String, String)> {
            unimplemented!()
        }
        fn list_provider_profiles(
            &self,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<(gantry_graph::AgentProviderProfile, String, String)>> {
            unimplemented!()
        }
        fn get_provider_profile(
            &self,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Option<(gantry_graph::AgentProviderProfile, String, String)>> {
            unimplemented!()
        }
        fn set_provider_availability(
            &self,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
            _: gantry_graph::ProviderAvailability,
            _: &str,
        ) -> AppResult<(gantry_graph::AgentProviderProfile, String, String)> {
            unimplemented!()
        }
        fn insert_mission(
            &self,
            _: &crate::ports::NewMissionRow,
        ) -> AppResult<crate::loop_dto::MissionSummary> {
            unimplemented!()
        }
        fn get_mission(
            &self,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Option<crate::loop_dto::MissionSummary>> {
            unimplemented!()
        }
        fn list_missions(
            &self,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::loop_dto::MissionSummary>> {
            Ok(vec![])
        }
        fn update_mission_metadata(
            &self,
            _: &gantry_domain::MissionId,
            _: u32,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<u32>,
            _: Option<&str>,
            _: Option<&str>,
            _: &str,
        ) -> AppResult<crate::loop_dto::MissionSummary> {
            unimplemented!()
        }
        fn update_mission_runtime_state(
            &self,
            _: &crate::ports::MissionStatePatch,
        ) -> AppResult<crate::loop_dto::MissionSummary> {
            unimplemented!()
        }
        fn insert_task(
            &self,
            _: &crate::ports::NewTaskRow,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn get_task(
            &self,
            _: &gantry_domain::TaskId,
        ) -> AppResult<Option<crate::loop_dto::TaskRecord>> {
            unimplemented!()
        }
        fn list_tasks_for_mission(
            &self,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Vec<crate::loop_dto::TaskRecord>> {
            unimplemented!()
        }
        fn update_task_metadata(
            &self,
            _: &gantry_domain::TaskId,
            _: u32,
            _: Option<&str>,
            _: Option<&str>,
            _: Option<u32>,
            _: Option<&str>,
            _: Option<&str>,
            _: &str,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn bind_task_graph_row(
            &self,
            _: &crate::ports::BindTaskGraphRow,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn reorder_mission_tasks(
            &self,
            _: &gantry_domain::MissionId,
            _: u32,
            _: &[gantry_domain::TaskId],
            _: &str,
        ) -> AppResult<Vec<crate::loop_dto::TaskRecord>> {
            unimplemented!()
        }
        fn update_task_runtime_state(
            &self,
            _: &crate::ports::TaskStatePatch,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn insert_task_attempt(
            &self,
            _: &crate::ports::NewTaskAttemptRow,
        ) -> AppResult<crate::loop_dto::TaskAttemptRecord> {
            unimplemented!()
        }
        fn update_task_attempt(
            &self,
            _: &crate::ports::TaskAttemptPatch,
        ) -> AppResult<crate::loop_dto::TaskAttemptRecord> {
            unimplemented!()
        }
        fn list_task_attempts_for_mission(
            &self,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Vec<crate::loop_dto::TaskAttemptRecord>> {
            unimplemented!()
        }
        fn list_task_attempts_for_task(
            &self,
            _: &gantry_domain::TaskId,
        ) -> AppResult<Vec<crate::loop_dto::TaskAttemptRecord>> {
            unimplemented!()
        }
        fn insert_loop_evaluation(
            &self,
            _: &crate::ports::NewLoopEvaluationRow,
        ) -> AppResult<crate::loop_dto::LoopEvaluationRecord> {
            unimplemented!()
        }
        fn list_loop_evaluations(
            &self,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Vec<crate::loop_dto::LoopEvaluationRecord>> {
            unimplemented!()
        }
        fn list_run_validation_reports_for_run(
            &self,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<Vec<crate::loop_dto::RunValidationReportRecord>> {
            unimplemented!()
        }
        fn list_run_validation_reports_for_mission(
            &self,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Vec<crate::loop_dto::RunValidationReportRecord>> {
            unimplemented!()
        }
        fn list_graph_runs_for_mission(
            &self,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Vec<crate::graph_dto::GraphRunSummary>> {
            unimplemented!()
        }
        fn list_orphan_graph_runs_for_task(
            &self,
            _: &gantry_domain::TaskId,
        ) -> AppResult<Vec<crate::graph_dto::GraphRunSummary>> {
            unimplemented!()
        }
    }

    type UnitHarnessRecoveryHook =
        Box<dyn FnOnce() -> AppResult<crate::dto::RecoveryInspection> + Send>;

    struct UnitStubApi {
        harness_recovery_hooks: Mutex<VecDeque<UnitHarnessRecoveryHook>>,
    }

    impl UnitStubApi {
        fn new() -> Self {
            Self {
                harness_recovery_hooks: Mutex::new(VecDeque::new()),
            }
        }
    }

    impl PlatformApi for UnitStubApi {
        fn get_platform_info(&self, _: &RequestContext) -> AppResult<crate::ports::PlatformInfo> {
            unimplemented!()
        }
        fn get_storage_status(&self, _: &RequestContext) -> AppResult<crate::ports::StorageStatus> {
            unimplemented!()
        }
        fn register_project(
            &self,
            _: &RequestContext,
            _: crate::dto::RegisterProjectRequest,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn list_projects(&self, _: &RequestContext) -> AppResult<Vec<crate::dto::ProjectRecord>> {
            unimplemented!()
        }
        fn get_project(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn update_project_metadata(
            &self,
            _: &RequestContext,
            _: crate::dto::UpdateProjectMetadataRequest,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn archive_project(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn reactivate_project(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<crate::dto::ProjectRecord> {
            unimplemented!()
        }
        fn scan_project_harness(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<crate::dto::HarnessScanResult> {
            unimplemented!()
        }
        fn get_harness_overview(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<crate::dto::HarnessOverview> {
            unimplemented!()
        }
        fn list_harness_artifacts(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<Vec<crate::dto::HarnessArtifactSummary>> {
            unimplemented!()
        }
        fn get_harness_artifact(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
            _: &str,
        ) -> AppResult<crate::dto::HarnessArtifactDetail> {
            unimplemented!()
        }
        fn validate_harness(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<crate::dto::HarnessValidationResult> {
            unimplemented!()
        }
        fn get_harness_snapshot(
            &self,
            _: &RequestContext,
            _: &gantry_domain::HarnessSnapshotId,
        ) -> AppResult<crate::dto::HarnessSnapshotSummary> {
            unimplemented!()
        }
        fn create_harness_change_request(
            &self,
            _: &RequestContext,
            _: crate::dto::CreateChangeRequestInput,
        ) -> AppResult<crate::dto::ChangeRequestSummary> {
            unimplemented!()
        }
        fn get_harness_change_request(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<crate::dto::ChangeRequestDetail> {
            unimplemented!()
        }
        fn list_harness_change_requests(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::dto::ChangeRequestSummary>> {
            unimplemented!()
        }
        fn set_change_plan(
            &self,
            _: &RequestContext,
            _: crate::dto::SetChangePlanInput,
        ) -> AppResult<crate::dto::ChangeRequestDetail> {
            unimplemented!()
        }
        fn get_change_plan_diff(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<crate::dto::ChangePlanDiff> {
            unimplemented!()
        }
        fn validate_harness_change_request(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<crate::dto::HarnessValidationResult> {
            unimplemented!()
        }
        fn grant_approval(
            &self,
            _: &RequestContext,
            _: crate::commands::GrantApprovalCommand,
        ) -> AppResult<crate::dto::ApprovalRequestRecord> {
            unimplemented!()
        }
        fn deny_approval(
            &self,
            _: &RequestContext,
            _: crate::commands::DenyApprovalCommand,
        ) -> AppResult<crate::dto::ApprovalRequestRecord> {
            unimplemented!()
        }
        fn apply_approved_harness_change(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<crate::dto::ApplyStatusSummary> {
            unimplemented!()
        }
        fn create_rollback_change_request(
            &self,
            _: &RequestContext,
            _: crate::dto::CreateRollbackRequestInput,
        ) -> AppResult<crate::dto::ChangeRequestDetail> {
            unimplemented!()
        }
        fn get_change_apply_status(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<crate::dto::ApplyStatusSummary> {
            unimplemented!()
        }
        fn inspect_harness_recovery(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<crate::dto::RecoveryInspection> {
            if let Some(hook) = self.harness_recovery_hooks.lock().unwrap().pop_front() {
                return hook();
            }
            Ok(crate::dto::RecoveryInspection {
                project_id: None,
                candidates: vec![],
                checked_at: UtcTimestamp::now(),
            })
        }
        fn recover_harness_change(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ChangeRequestId,
        ) -> AppResult<crate::dto::ApplyStatusSummary> {
            unimplemented!()
        }
        fn list_audit_events(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
            _: usize,
        ) -> AppResult<Vec<crate::dto::AuditEventRecord>> {
            unimplemented!()
        }
        fn list_graph_definitions(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
        ) -> AppResult<Vec<crate::graph_dto::GraphDefinitionSummary>> {
            unimplemented!()
        }
        fn get_graph_definition(
            &self,
            _: &RequestContext,
            _: &gantry_domain::ProjectId,
            _: &str,
        ) -> AppResult<crate::graph_dto::GraphDefinitionDetail> {
            unimplemented!()
        }
        fn validate_graph_definition(
            &self,
            _: &RequestContext,
            _: crate::graph_dto::ValidateGraphInput,
        ) -> AppResult<crate::graph_dto::GraphValidationResult> {
            unimplemented!()
        }
        fn start_graph_run(
            &self,
            _: &RequestContext,
            _: crate::graph_dto::StartGraphRunInput,
        ) -> AppResult<crate::graph_dto::GraphRunDetail> {
            unimplemented!()
        }
        fn get_graph_run(
            &self,
            _: &RequestContext,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<crate::graph_dto::GraphRunDetail> {
            unimplemented!()
        }
        fn list_graph_runs(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::graph_dto::GraphRunSummary>> {
            unimplemented!()
        }
        fn cancel_graph_run(
            &self,
            _: &RequestContext,
            _: &gantry_domain::GraphRunId,
        ) -> AppResult<crate::graph_dto::GraphRunDetail> {
            unimplemented!()
        }
        fn resume_graph_run(
            &self,
            _: &RequestContext,
            _: crate::graph_dto::ResumeGraphRunInput,
        ) -> AppResult<crate::graph_dto::GraphRunDetail> {
            unimplemented!()
        }
        fn inspect_graph_recovery(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<crate::graph_dto::GraphRecoveryInspection> {
            Ok(crate::graph_dto::GraphRecoveryInspection { candidates: vec![] })
        }
        fn recover_graph_run(
            &self,
            _: &RequestContext,
            _: &gantry_domain::GraphRunId,
            _: Vec<String>,
        ) -> AppResult<crate::graph_dto::GraphRunDetail> {
            unimplemented!()
        }
        fn register_tool(
            &self,
            _: &RequestContext,
            _: crate::graph_dto::RegisterToolInput,
        ) -> AppResult<crate::graph_dto::ToolRecord> {
            unimplemented!()
        }
        fn list_tools(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::graph_dto::ToolRecord>> {
            unimplemented!()
        }
        fn get_tool(
            &self,
            _: &RequestContext,
            _: &str,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<crate::graph_dto::ToolRecord> {
            unimplemented!()
        }
        fn validate_tool_definition(
            &self,
            _: &RequestContext,
            _: crate::graph_dto::RegisterToolInput,
        ) -> AppResult<crate::graph_dto::ToolValidationResult> {
            unimplemented!()
        }
        fn set_tool_availability(
            &self,
            _: &RequestContext,
            _: crate::graph_dto::SetToolAvailabilityInput,
        ) -> AppResult<crate::graph_dto::ToolRecord> {
            unimplemented!()
        }
        fn register_provider_profile(
            &self,
            _: &RequestContext,
            _: crate::graph_dto::RegisterProviderProfileInput,
        ) -> AppResult<crate::graph_dto::ProviderProfileRecord> {
            unimplemented!()
        }
        fn list_provider_profiles(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::graph_dto::ProviderProfileRecord>> {
            unimplemented!()
        }
        fn get_provider_profile(
            &self,
            _: &RequestContext,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<crate::graph_dto::ProviderProfileRecord> {
            unimplemented!()
        }
        fn validate_provider_profile(
            &self,
            _: &RequestContext,
            _: &str,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<crate::graph_dto::ProviderValidationResult> {
            unimplemented!()
        }
        fn poll_events(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
            _: i64,
            _: usize,
        ) -> AppResult<crate::graph_dto::EventPollResult> {
            unimplemented!()
        }
        fn create_mission(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::CreateMissionInput,
        ) -> AppResult<crate::loop_dto::MissionSummary> {
            unimplemented!()
        }
        fn list_missions(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<Vec<crate::loop_dto::MissionSummary>> {
            unimplemented!()
        }
        fn get_mission(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::MissionDetail> {
            unimplemented!()
        }
        fn update_mission(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::UpdateMissionInput,
        ) -> AppResult<crate::loop_dto::MissionSummary> {
            unimplemented!()
        }
        fn validate_mission_plan(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::MissionPlanValidationResult> {
            unimplemented!()
        }
        fn start_mission(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::MissionDetail> {
            unimplemented!()
        }
        fn advance_mission(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::AdvanceMissionInput,
        ) -> AppResult<crate::loop_dto::MissionDetail> {
            unimplemented!()
        }
        fn pause_mission(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::MissionSummary> {
            unimplemented!()
        }
        fn resume_mission(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::MissionDetail> {
            unimplemented!()
        }
        fn cancel_mission(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::MissionDetail> {
            unimplemented!()
        }
        fn inspect_mission_recovery(
            &self,
            _: &RequestContext,
            _: Option<&gantry_domain::ProjectId>,
        ) -> AppResult<crate::loop_dto::MissionRecoveryInspection> {
            Ok(crate::loop_dto::MissionRecoveryInspection { candidates: vec![] })
        }
        fn recover_mission(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::MissionDetail> {
            unimplemented!()
        }
        fn create_task(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::CreateTaskInput,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn list_tasks(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Vec<crate::loop_dto::TaskRecord>> {
            unimplemented!()
        }
        fn get_task(
            &self,
            _: &RequestContext,
            _: &gantry_domain::TaskId,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn update_task(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::UpdateTaskInput,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn bind_task_graph(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::BindTaskGraphInput,
        ) -> AppResult<crate::loop_dto::TaskRecord> {
            unimplemented!()
        }
        fn reorder_tasks(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::ReorderTasksInput,
        ) -> AppResult<Vec<crate::loop_dto::TaskRecord>> {
            unimplemented!()
        }
        fn list_task_attempts(
            &self,
            _: &RequestContext,
            _: &gantry_domain::TaskId,
        ) -> AppResult<Vec<crate::loop_dto::TaskAttemptRecord>> {
            unimplemented!()
        }
        fn request_task_retry(
            &self,
            _: &RequestContext,
            _: crate::loop_dto::RequestTaskRetryInput,
        ) -> AppResult<crate::loop_dto::MissionDetail> {
            unimplemented!()
        }
        fn get_loop_status(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<crate::loop_dto::LoopStatusSummary> {
            unimplemented!()
        }
        fn list_loop_evaluations(
            &self,
            _: &RequestContext,
            _: &gantry_domain::MissionId,
        ) -> AppResult<Vec<crate::loop_dto::LoopEvaluationRecord>> {
            unimplemented!()
        }
        fn inspect_retry_safety(
            &self,
            _: &RequestContext,
            _: &gantry_domain::TaskId,
        ) -> AppResult<crate::loop_dto::RetrySafetyInspection> {
            unimplemented!()
        }
    }

    fn build_unit_session(
        mode: DaemonMode,
        initial_attempt_id: u64,
        db_ownership: DbSingletonOwnership,
    ) -> (
        OwnedDaemonSession,
        DaemonControlRef,
        Arc<UnitStubStorage>,
        Arc<UnitTransport>,
        Arc<UnitFixedClock>,
        Arc<AtomicUsize>,
    ) {
        let storage = Arc::new(UnitStubStorage::new());
        let api: Arc<dyn PlatformApi> = Arc::new(UnitStubApi::new());
        let clock = Arc::new(UnitFixedClock::new());
        let transport = Arc::new(UnitTransport::new());
        let os_released = Arc::new(AtomicUsize::new(0));
        let (control_tx, control_rx) = mpsc::channel();
        let identity = ProfileIdentityRef {
            profile_hash: "unit_hash".to_string(),
            canonical_db_path: PathBuf::from("unit_runtime.db"),
            runtime_dir: PathBuf::from("unit_runtime"),
            lock_file_path: PathBuf::from("unit_runtime/singleton.lock"),
            mutex_name: "Global\\unit_mutex".to_string(),
            pipe_name: "\\\\.\\pipe\\unit_pipe".to_string(),
            db_path_sha256: "0".repeat(64),
        };
        let control = DaemonControlRef {
            inner: Arc::new(SharedControlState {
                instance_id: "ins_unit".to_string(),
                profile_hash: identity.profile_hash.clone(),
                mode,
                pid: 1,
                fencing_token: 1,
                owner_id: "daemon:ins_unit:pid:1:ts:1".to_string(),
                admission: Mutex::new(AdmissionState {
                    daemon_state: DaemonState::Ready,
                    in_flight_work: 0,
                    active_workers: 0,
                    shutdown_phase: ShutdownPhase::Active,
                    shutdown_in_progress: false,
                    active_shutdown_mode: None,
                    shutdown_attempt_id: initial_attempt_id,
                }),
                ownership_gate: Mutex::new(OwnershipGateState::default()),
                connected_clients: AtomicUsize::new(0),
                last_activity_utc: Mutex::new(clock.now_utc()),
                early_shutdown_requested: AtomicBool::new(false),
                incomplete_teardown_signaled: AtomicBool::new(false),
                runtime_diagnostics: Mutex::new(VecDeque::new()),
                storage: Arc::clone(&storage) as Arc<dyn StoragePort>,
                api,
                clock: Arc::clone(&clock) as Arc<dyn ClockPort>,
                control_tx,
            }),
        };
        let session = OwnedDaemonSession {
            config: DaemonConfig {
                mode,
                drain_poll_ms: 5,
                ..DaemonConfig::default()
            },
            identity: identity.clone(),
            owner_id: "daemon:ins_unit:pid:1:ts:1".to_string(),
            fencing_token: 1,
            db_ownership,
            os_guard: Some(Box::new(UnitOsGuard {
                hash: identity.profile_hash,
                path: identity.lock_file_path,
                released: Arc::clone(&os_released),
            })),
            transport: Arc::clone(&transport) as Arc<dyn DaemonTransportHook>,
            storage: Some(Arc::clone(&storage) as Arc<dyn StoragePort>),
            clock: Arc::clone(&clock) as Arc<dyn ClockPort>,
            heartbeat: None,
            control: Some(control.clone()),
            control_rx,
            pending_control_events: VecDeque::new(),
            recovery_report: None,
            cleanup_errors: Vec::new(),
            cleanup_executed: false,
            os_guard_retained_incomplete: false,
            post_release_fatal_observed: false,
            last_shutdown_outcome: None,
            _not_send_sync: PhantomData,
        };
        (session, control, storage, transport, clock, os_released)
    }

    #[test]
    fn ut_01_rollback_outcome_variants_stale_attempt_and_aba() {
        let (_sess, control, _, _, _, _) =
            build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);

        // 1. RolledBackToReady when state, mode, and attempt_id match.
        {
            let mut adm = control.lock_admission();
            adm.daemon_state = DaemonState::Draining;
            adm.shutdown_in_progress = true;
            adm.active_shutdown_mode = Some(ShutdownMode::RefuseIfBusy);
            adm.shutdown_phase = ShutdownPhase::RequestAccepted;
            adm.shutdown_attempt_id = 1;
        }
        assert_eq!(
            control.rollback_shutdown_if_attempt(1, ShutdownMode::RefuseIfBusy),
            RollbackOutcome::RolledBackToReady
        );
        assert_eq!(control.current_state(), DaemonState::Ready);
        assert_eq!(control.current_shutdown_phase(), ShutdownPhase::Active);
        assert_eq!(control.lock_admission().shutdown_attempt_id, 1);

        // 2. SupersededByDrain when promoted to Drain.
        {
            let mut adm = control.lock_admission();
            adm.daemon_state = DaemonState::Draining;
            adm.shutdown_in_progress = true;
            adm.active_shutdown_mode = Some(ShutdownMode::Drain { timeout_secs: 45 });
            adm.shutdown_phase = ShutdownPhase::RequestAccepted;
            adm.shutdown_attempt_id = 2;
        }
        assert_eq!(
            control.rollback_shutdown_if_attempt(1, ShutdownMode::RefuseIfBusy),
            RollbackOutcome::SupersededByDrain { timeout_secs: 45 }
        );
        assert_eq!(control.current_state(), DaemonState::Draining);
        assert_eq!(control.lock_admission().shutdown_attempt_id, 2);

        // 3. AttemptMismatch (ABA protection when a newer RefuseIfBusy attempt is active).
        {
            let mut adm = control.lock_admission();
            adm.active_shutdown_mode = Some(ShutdownMode::RefuseIfBusy);
            adm.shutdown_attempt_id = 3;
        }
        assert_eq!(
            control.rollback_shutdown_if_attempt(1, ShutdownMode::RefuseIfBusy),
            RollbackOutcome::AttemptMismatch {
                state: DaemonState::Draining,
                mode: Some(ShutdownMode::RefuseIfBusy),
                current_attempt_id: 3,
            }
        );
        assert_eq!(control.current_state(), DaemonState::Draining);

        // 4. AlreadyTerminal(Stopped) and AlreadyTerminal(FailedClosed).
        {
            let mut adm = control.lock_admission();
            adm.daemon_state = DaemonState::Stopped;
            adm.shutdown_in_progress = false;
            adm.active_shutdown_mode = None;
        }
        assert_eq!(
            control.rollback_shutdown_if_attempt(3, ShutdownMode::RefuseIfBusy),
            RollbackOutcome::AlreadyTerminal(DaemonState::Stopped)
        );
        {
            let mut adm = control.lock_admission();
            adm.daemon_state = DaemonState::FailedClosed;
        }
        assert_eq!(
            control.rollback_shutdown_if_attempt(3, ShutdownMode::RefuseIfBusy),
            RollbackOutcome::AlreadyTerminal(DaemonState::FailedClosed)
        );
    }

    #[test]
    fn ut_02_attempt_id_checked_add_u64_max_boundary_and_overflow_fail_closed() {
        let (mut sess, control, _, transport, clock, _) = build_unit_session(
            DaemonMode::Auto,
            u64::MAX - 1,
            DbSingletonOwnership::VerifiedOwned,
        );

        // u64::MAX - 1 -> u64::MAX is permitted.
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(control.lock_admission().shutdown_attempt_id, u64::MAX);
        assert_eq!(control.current_state(), DaemonState::Draining);
        assert!(matches!(
            sess.control_rx.try_recv(),
            Ok(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
        ));

        // Promoting RefuseIfBusy -> Drain at u64::MAX must fail closed with no state/queue mutation.
        let promote_err = control
            .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
            .expect_err("overflow promotion must fail closed");
        assert!(matches!(
            promote_err,
            AppError::Conflict { ref kind, .. } if kind == "SHUTDOWN_ATTEMPT_ID_OVERFLOW"
        ));
        {
            let adm = control.lock_admission();
            assert_eq!(adm.daemon_state, DaemonState::Draining);
            assert_eq!(adm.active_shutdown_mode, Some(ShutdownMode::RefuseIfBusy));
            assert_eq!(adm.shutdown_phase, ShutdownPhase::RequestAccepted);
            assert_eq!(adm.shutdown_attempt_id, u64::MAX);
        }
        assert!(sess.control_rx.try_recv().is_err());

        // Attempt at u64::MAX must still roll back cleanly without overflowing.
        assert_eq!(
            control.rollback_shutdown_if_attempt(u64::MAX, ShutdownMode::RefuseIfBusy),
            RollbackOutcome::RolledBackToReady
        );
        assert_eq!(control.current_state(), DaemonState::Ready);
        assert_eq!(control.lock_admission().shutdown_attempt_id, u64::MAX);

        // New Drain from Ready at u64::MAX must fail closed without phantom Draining or enqueue.
        let drain_err = control
            .request_shutdown(ShutdownMode::Drain { timeout_secs: 10 })
            .expect_err("ready drain at u64::MAX must fail");
        assert!(matches!(
            drain_err,
            AppError::Conflict { ref kind, .. } if kind == "SHUTDOWN_ATTEMPT_ID_OVERFLOW"
        ));
        {
            let adm = control.lock_admission();
            assert_eq!(adm.daemon_state, DaemonState::Ready);
            assert_eq!(adm.active_shutdown_mode, None);
            assert_eq!(adm.shutdown_phase, ShutdownPhase::Active);
            assert_eq!(adm.shutdown_attempt_id, u64::MAX);
        }
        assert!(sess.control_rx.try_recv().is_err());

        // Idle shutdown at u64::MAX also fails closed without closing admission or draining transport.
        clock.advance_secs(901);
        let idle_err = sess
            .check_idle_shutdown()
            .expect_err("idle shutdown at u64::MAX must fail closed");
        assert!(matches!(
            idle_err,
            AppError::Conflict { ref kind, .. } if kind == "SHUTDOWN_ATTEMPT_ID_OVERFLOW"
        ));
        assert_eq!(control.current_state(), DaemonState::Ready);
        assert_eq!(transport.resume_calls.load(Ordering::SeqCst), 0);
        let diags = control.runtime_diagnostics();
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].source, "request_shutdown");
        assert_eq!(diags[0].error_code, "SHUTDOWN_ATTEMPT_ID_OVERFLOW");
        assert_eq!(diags[0].occurrences, 2);
        assert_eq!(diags[1].source, "check_idle_shutdown");
        assert_eq!(diags[1].error_code, "SHUTDOWN_ATTEMPT_ID_OVERFLOW");
        assert_eq!(diags[1].occurrences, 1);
        assert!(sess.cleanup_errors().is_empty());
    }

    #[test]
    fn ut_03_external_stop_signal_saturation_latch_and_attempt_exhaustion_fail_closed() {
        // Part A: Signal generation saturation + overflow latch without wrapping or lost signals.
        let sig = Arc::new(ExternalStopSignal {
            requested_gen: AtomicU64::new(u64::MAX - 1),
            overflow_pending: AtomicBool::new(false),
        });
        assert_eq!(sig.notify(), u64::MAX);
        assert_eq!(sig.current_generation(), u64::MAX);
        assert!(sig.has_pending_since(u64::MAX - 1));
        assert!(!sig.has_pending_since(u64::MAX));

        // Additional notify saturates at u64::MAX and latches overflow_pending.
        assert_eq!(sig.notify(), u64::MAX);
        assert_eq!(sig.current_generation(), u64::MAX);
        assert!(sig.has_pending_since(u64::MAX));
        assert_eq!(
            sig.take_pending_attempt(u64::MAX),
            Some(SignalAttempt::OverflowLatch)
        );
        // Immediate second take returns None (no busy loop when no new notify arrives).
        assert_eq!(sig.take_pending_attempt(u64::MAX), None);
        assert!(!sig.has_pending_since(u64::MAX));

        // Concurrent notify + consume race when saturated stays saturated and loses zero post-swap notifies.
        let barrier = Arc::new(TimedBarrier::new(5, "ut_03_signal_overflow_race"));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let sig_c = Arc::clone(&sig);
            let bar_c = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                bar_c.wait();
                for _ in 0..50 {
                    assert_eq!(sig_c.notify(), u64::MAX);
                }
            }));
        }
        barrier.wait();
        let mut observed_cycles = 0usize;
        for h in handles {
            h.join().unwrap();
            if sig.take_pending_attempt(u64::MAX).is_some() {
                observed_cycles += 1;
            }
        }
        // Final drain consumes any remaining latched notify.
        if sig.take_pending_attempt(u64::MAX).is_some() {
            observed_cycles += 1;
        }
        assert_eq!(sig.current_generation(), u64::MAX);
        assert!(observed_cycles >= 1);
        assert_eq!(sig.take_pending_attempt(u64::MAX), None);

        // Part B: OS Signal when attempt_id == u64::MAX (VerifiedOwned -> FailedClosed + DB release + OS release).
        {
            let (mut sess, control, storage, transport, _, os_released) = build_unit_session(
                DaemonMode::Explicit,
                u64::MAX,
                DbSingletonOwnership::VerifiedOwned,
            );
            let os_sig = ExternalStopSignal::new();
            os_sig.notify();
            let final_state = sess.run_until_stopped_with_signal(Some(&os_sig));
            assert_eq!(final_state, DaemonState::FailedClosed);
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(
                control.current_shutdown_phase(),
                ShutdownPhase::FailedClosed
            );
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(transport.cleanups.load(Ordering::SeqCst), 1);
            assert!(sess.cleanup_errors().is_empty());
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "external_stop_signal");
            assert_eq!(diags[0].error_code, "SHUTDOWN_ATTEMPT_ID_OVERFLOW");
        }

        // Part C: OS Signal when attempt_id == u64::MAX and LostOrUncertain -> skips DB release.
        {
            let (mut sess, _, storage, _, _, os_released) = build_unit_session(
                DaemonMode::Explicit,
                u64::MAX,
                DbSingletonOwnership::LostOrUncertain,
            );
            let os_sig = ExternalStopSignal::new();
            os_sig.notify();
            assert_eq!(
                sess.run_until_stopped_with_signal(Some(&os_sig)),
                DaemonState::FailedClosed
            );
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
        }

        // Part D: Active Drain at u64::MAX absorbs concurrent OS signal without overflow Fail-Closed.
        {
            let (mut sess, control, storage, _, _, _) = build_unit_session(
                DaemonMode::Explicit,
                u64::MAX,
                DbSingletonOwnership::VerifiedOwned,
            );
            {
                let mut adm = control.lock_admission();
                adm.daemon_state = DaemonState::Draining;
                adm.shutdown_in_progress = true;
                adm.active_shutdown_mode = Some(ShutdownMode::Drain { timeout_secs: 5 });
                adm.shutdown_phase = ShutdownPhase::RequestAccepted;
            }
            let os_sig = ExternalStopSignal::new();
            os_sig.notify();
            assert_eq!(
                sess.run_until_stopped_with_signal(Some(&os_sig)),
                DaemonState::Stopped
            );
            assert_eq!(
                sess.last_shutdown_outcome(),
                Some(ShutdownOutcome::StoppedCleanly)
            );
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn ut_04_runtime_diagnostic_ring_buffer_dedup_eviction_and_busy_filtering() {
        let (sess, control, _, _, clock, _) =
            build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);

        // Expected Busy errors must NOT be recorded.
        control.record_runtime_diagnostic(
            "process_control_event.refuse_if_busy",
            &AppError::Conflict {
                kind: "ENGINE_BUSY_ACTIVE_WORK".to_string(),
                message: "active lock".to_string(),
            },
            false,
        );
        control.record_runtime_diagnostic(
            "process_control_event.refuse_if_busy",
            &AppError::Conflict {
                kind: "ENGINE_DRAINING".to_string(),
                message: "draining".to_string(),
            },
            true,
        );
        assert!(control.runtime_diagnostics().is_empty());

        // Consecutive identical storage errors compress occurrences and sanitize secret/path raw messages.
        let leaky_err = AppError::Storage {
            operation: "list_execution_locks".to_string(),
            message: "sqlite failure at C:\\Users\\secret\\token=xyz123".to_string(),
        };
        for _ in 0..3 {
            clock.advance_secs(1);
            control.record_runtime_diagnostic("check_idle_shutdown", &leaky_err, true);
        }
        let diags = control.runtime_diagnostics();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].occurrences, 3);
        assert_eq!(diags[0].error_category, "storage");
        assert_eq!(diags[0].error_code, "list_execution_locks");
        assert_eq!(
            diags[0].summary,
            "storage error during list_execution_locks"
        );
        assert!(!diags[0].summary.contains("token=xyz123"));
        assert!(!diags[0].summary.contains("C:\\Users\\secret"));
        assert!(diags[0].superseded_by_drain);

        // Exercise ALL 9 AppError variants at runtime through project_safe_error + record_runtime_diagnostic.
        let secret_sentinel = "SECRET_SQL_SELECT_PATH_C:\\private\\runtime.db_token=xyz999";
        let all_variants: Vec<(AppError, &'static str, &str, &str)> = vec![
            (
                AppError::Domain {
                    message: secret_sentinel.to_string(),
                },
                "domain",
                "DOMAIN_ERROR",
                "domain invariant error",
            ),
            (
                AppError::ValidationFailed {
                    message: secret_sentinel.to_string(),
                    diagnostics: Vec::new(),
                },
                "validation_failed",
                "VALIDATION_FAILED",
                "validation failed",
            ),
            (
                AppError::PolicyViolation {
                    rule: "NO_UNSAFE_FS".to_string(),
                    message: secret_sentinel.to_string(),
                },
                "policy_violation",
                "NO_UNSAFE_FS",
                "policy violation: NO_UNSAFE_FS",
            ),
            (
                AppError::ApprovalError {
                    message: secret_sentinel.to_string(),
                },
                "approval_error",
                "APPROVAL_ERROR",
                "approval error",
            ),
            (
                AppError::Conflict {
                    kind: "SINGLETON_OWNER_ALIVE".to_string(),
                    message: secret_sentinel.to_string(),
                },
                "conflict",
                "SINGLETON_OWNER_ALIVE",
                "conflict: SINGLETON_OWNER_ALIVE",
            ),
            (
                AppError::Storage {
                    operation: "open_verified_and_migrate".to_string(),
                    message: secret_sentinel.to_string(),
                },
                "storage",
                "open_verified_and_migrate",
                "storage error during open_verified_and_migrate",
            ),
            (
                AppError::Filesystem {
                    operation: "canonicalize".to_string(),
                    message: secret_sentinel.to_string(),
                },
                "filesystem",
                "canonicalize",
                "filesystem error during canonicalize",
            ),
            (
                AppError::Configuration {
                    message: secret_sentinel.to_string(),
                },
                "configuration",
                "CONFIGURATION_ERROR",
                "configuration error",
            ),
            (
                AppError::NotFound {
                    entity: "Profile".to_string(),
                    id: secret_sentinel.to_string(),
                },
                "not_found",
                "Profile",
                "entity not found: Profile",
            ),
        ];
        assert_eq!(all_variants.len(), 9);
        for (err, exp_cat, exp_code, exp_sum) in &all_variants {
            let proj = project_safe_error(err);
            assert_eq!(proj.error_category, *exp_cat);
            assert_eq!(proj.error_code, *exp_code);
            assert_eq!(proj.summary, *exp_sum);
            assert!(!proj.error_code.contains("SECRET_SQL_SELECT_PATH"));
            assert!(!proj.summary.contains("runtime.db"));
            assert!(!proj.summary.contains("token=xyz999"));
            control.record_runtime_diagnostic("ut_04_all_variants", err, false);
        }
        let non_singleton_proj = project_safe_error(&AppError::Conflict {
            kind: "NON_SINGLETON_LOCK_UNEXPIRED".to_string(),
            message: secret_sentinel.to_string(),
        });
        assert_eq!(non_singleton_proj.error_category, "conflict");
        assert_eq!(
            non_singleton_proj.error_code,
            "NON_SINGLETON_LOCK_UNEXPIRED"
        );
        assert!(!non_singleton_proj.summary.contains("runtime.db"));

        let after_variants = control.runtime_diagnostics();
        assert_eq!(after_variants.len(), 10);
        for diag in after_variants.iter().skip(1) {
            assert!(!diag.summary.contains("SECRET_SQL_SELECT_PATH"));
            assert!(!diag.error_code.contains("runtime.db"));
        }

        // 35 distinct entries trigger bounded FIFO eviction keeping the newest 32.
        for i in 0..35 {
            control.record_runtime_diagnostic(
                "process_control_event.drain",
                &AppError::Storage {
                    operation: format!("op_{i:02}"),
                    message: "raw".to_string(),
                },
                false,
            );
        }
        let bounded = sess.runtime_diagnostics();
        assert_eq!(bounded.len(), MAX_RUNTIME_DIAGNOSTICS);
        assert_eq!(bounded.first().unwrap().error_code, "op_03");
        assert_eq!(bounded.last().unwrap().error_code, "op_34");
        assert!(sess.cleanup_errors().is_empty());
    }

    #[test]
    fn ut_05_reaud02_fatal_control_events_preempt_os_signal_at_u64_max() {
        // Case 1: FatalStorageFencing + ExternalStopSignal both pending at u64::MAX with VerifiedOwned.
        {
            let (mut sess, control, storage, _, _, os_released) = build_unit_session(
                DaemonMode::Explicit,
                u64::MAX,
                DbSingletonOwnership::VerifiedOwned,
            );
            let os_sig = ExternalStopSignal::new();
            os_sig.notify();
            control.signal_fatal_fencing("fencing_lost_case_1");

            assert_eq!(
                sess.run_until_stopped_with_signal(Some(&os_sig)),
                DaemonState::FailedClosed
            );
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "fencing_lost_case_1"));
            assert!(
                !sess
                    .runtime_diagnostics()
                    .iter()
                    .any(|d| d.error_code == "SHUTDOWN_ATTEMPT_ID_OVERFLOW"),
                "fatal control event must preempt attempt exhaustion"
            );
        }

        // Case 2: HeartbeatLost + ExternalStopSignal both pending at u64::MAX with VerifiedOwned.
        {
            let (mut sess, control, storage, _, _, os_released) = build_unit_session(
                DaemonMode::Explicit,
                u64::MAX,
                DbSingletonOwnership::VerifiedOwned,
            );
            let os_sig = ExternalStopSignal::new();
            os_sig.notify();
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::HeartbeatLost(
                    "heartbeat_lost_case_2".to_string(),
                ))
                .unwrap();

            assert_eq!(
                sess.run_until_stopped_with_signal(Some(&os_sig)),
                DaemonState::FailedClosed
            );
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "heartbeat_lost_case_2"));
            assert!(
                !sess
                    .runtime_diagnostics()
                    .iter()
                    .any(|d| d.error_code == "SHUTDOWN_ATTEMPT_ID_OVERFLOW"),
                "HeartbeatLost must preempt attempt exhaustion"
            );
        }

        // Case 3: process_drain_event and handle_external_signal_attempt_exhaustion both prioritize fatal events.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::HeartbeatLost(
                    "heartbeat_before_drain".to_string(),
                ))
                .unwrap();
            let res = sess
                .process_drain_event(30, "external_stop_signal")
                .expect("fatal event must converge cleanly");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(control.lock_admission().shutdown_attempt_id, 0);
        }
        {
            let (mut sess, control, storage, _, _, os_released) = build_unit_session(
                DaemonMode::Explicit,
                u64::MAX,
                DbSingletonOwnership::VerifiedOwned,
            );
            control.signal_fatal_fencing("fencing_before_exhaustion_helper");
            let term = sess.handle_external_signal_attempt_exhaustion(AppError::Conflict {
                kind: "SHUTDOWN_ATTEMPT_ID_OVERFLOW".to_string(),
                message: "overflow".to_string(),
            });
            assert_eq!(term, DaemonState::FailedClosed);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "fencing_before_exhaustion_helper"));
        }

        // Case 4: Non-fatal Shutdown buffered during drain_fatal_control_events_first is preserved FIFO without duplication.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            assert_eq!(
                control
                    .request_shutdown(ShutdownMode::RefuseIfBusy)
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
            assert_eq!(sess.drain_fatal_control_events_first(), None);
            assert_eq!(sess.pending_control_events.len(), 1);
            assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
            assert!(sess.pending_control_events.is_empty());
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn ut_06_reaud01_malformed_lock_separation_and_fatal_fencing_escalation() {
        // 1. Runtime check_quiescent_db_locks uses MALFORMED_EXECUTION_LOCK and keeps daemon Ready + records diagnostic.
        {
            let (mut sess, control, storage, _, clock, _) =
                build_unit_session(DaemonMode::Auto, 0, DbSingletonOwnership::VerifiedOwned);
            storage.locks.lock().unwrap().insert(
                "run:malformed_rt".to_string(),
                ExecutionLockInfo {
                    resource_key: "run:malformed_rt".to_string(),
                    owner_id: "worker:bad".to_string(),
                    fencing_token: 1,
                    heartbeat_at: clock.now_utc().to_rfc3339_utc(),
                    expires_at: "not-a-timestamp".to_string(),
                },
            );
            clock.advance_secs(901);
            let err = sess
                .check_idle_shutdown()
                .expect_err("malformed non-singleton lock must err non-fatally");
            assert!(matches!(
                err,
                AppError::Conflict { ref kind, .. } if kind == "MALFORMED_EXECUTION_LOCK"
            ));
            assert_eq!(control.current_state(), DaemonState::Ready);
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].error_code, "MALFORMED_EXECUTION_LOCK");
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
        }

        // 2. StartupRecoveryCoordinator also uses MALFORMED_EXECUTION_LOCK for non-singleton malformed expires_at.
        {
            let storage = UnitStubStorage::new();
            let clock = UnitFixedClock::new();
            storage.locks.lock().unwrap().insert(
                "run:malformed_boot".to_string(),
                ExecutionLockInfo {
                    resource_key: "run:malformed_boot".to_string(),
                    owner_id: "worker:bad".to_string(),
                    fencing_token: 1,
                    heartbeat_at: clock.now_utc().to_rfc3339_utc(),
                    expires_at: "corrupt-ts".to_string(),
                },
            );
            let api = UnitStubApi::new();
            let err =
                StartupRecoveryCoordinator::run_startup_recovery(&storage, &api, &clock, "ins_ut")
                    .expect_err("startup recovery must reject malformed non-singleton lock");
            assert!(matches!(
                err,
                AppError::Conflict { ref kind, .. } if kind == "MALFORMED_EXECUTION_LOCK"
            ));
        }

        // 3. Fatal singleton fencing errors (STALE_SINGLETON_FENCING & LOCK_OWNERSHIP_UNCERTAIN)
        // returned during quiescence escalate immediately to FailedClosed + LostOrUncertain with 0 DB releases.
        for fatal_kind in ["STALE_SINGLETON_FENCING", "LOCK_OWNERSHIP_UNCERTAIN"] {
            let (mut sess, control, storage, transport, clock, os_released) =
                build_unit_session(DaemonMode::Auto, 0, DbSingletonOwnership::VerifiedOwned);
            storage
                .list_locks_results
                .lock()
                .unwrap()
                .push_back(Err(AppError::Conflict {
                    kind: fatal_kind.to_string(),
                    message: "simulated storage singleton fencing error".to_string(),
                }));
            clock.advance_secs(901);
            let res = sess
                .check_idle_shutdown()
                .expect("fatal fencing must escalate cleanly to FailedClosed");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(transport.resume_calls.load(Ordering::SeqCst), 0);
            assert!(sess.cleanup_errors().iter().any(|e| e.contains(fatal_kind)));
        }
    }

    #[test]
    fn ut_07_reaud03_already_terminal_err_arms_converge_and_preserve_diagnostic() {
        // 1. check_idle_shutdown Err arm when concurrently transitioned to FailedClosed -> Ok(Some(FailedClosed)) + diagnostic.
        {
            let (mut sess, control, storage, _, clock, _) =
                build_unit_session(DaemonMode::Auto, 0, DbSingletonOwnership::VerifiedOwned);
            let ctl_hook = control.clone();
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    ctl_hook.set_state(DaemonState::FailedClosed).unwrap();
                    Err(AppError::Storage {
                        operation: "list_execution_locks".to_string(),
                        message: "transient idle error on terminal race".to_string(),
                    })
                }));
            clock.advance_secs(901);
            let res = sess
                .check_idle_shutdown()
                .expect("AlreadyTerminal Err arm must converge to Ok(Some(FailedClosed))");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "check_idle_shutdown");
            assert_eq!(diags[0].error_code, "list_execution_locks");
        }

        // 2. process_control_event(RefuseIfBusy) Err arm when concurrently transitioned to Stopped -> Ok(Some(Stopped)) + diagnostic.
        {
            let (mut sess, control, storage, _, _, _) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let ctl_hook = control.clone();
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    ctl_hook.set_state(DaemonState::Stopped).unwrap();
                    Err(AppError::Storage {
                        operation: "list_execution_locks".to_string(),
                        message: "transient refuse_if_busy error on terminal race".to_string(),
                    })
                }));
            let res = sess
                .process_control_event(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                .expect("AlreadyTerminal RefuseIfBusy Err arm must converge to Ok(Some(Stopped))");
            assert_eq!(res, Some(DaemonState::Stopped));
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "process_control_event.refuse_if_busy");
            assert_eq!(diags[0].error_code, "list_execution_locks");
        }

        // 3. process_drain_event Err arm when concurrently transitioned to FailedClosed -> Ok(Some(FailedClosed)) + diagnostic.
        {
            let (mut sess, control, storage, _, _, _) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let ctl_hook = control.clone();
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    ctl_hook.set_state(DaemonState::FailedClosed).unwrap();
                    Err(AppError::Storage {
                        operation: "list_execution_locks".to_string(),
                        message: "transient drain error on terminal race".to_string(),
                    })
                }));
            let res = sess
                .process_drain_event(10, "process_control_event.drain")
                .expect("AlreadyTerminal Drain Err arm must converge to Ok(Some(FailedClosed))");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "process_control_event.drain");
            assert_eq!(diags[0].error_code, "list_execution_locks");
        }

        // 4. process_drain_event timeout arm when concurrently transitioned to Stopped -> Ok(Some(Stopped)) + diagnostic.
        {
            let (mut sess, control, storage, transport, clock, _) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            storage.locks.lock().unwrap().insert(
                "run:active_drain_t1".to_string(),
                ExecutionLockInfo {
                    resource_key: "run:active_drain_t1".to_string(),
                    owner_id: "worker:active".to_string(),
                    fencing_token: 1,
                    heartbeat_at: clock.now_utc().to_rfc3339_utc(),
                    expires_at: UtcTimestamp::from_datetime(
                        clock.now_utc().as_datetime() + ChronoDuration::seconds(300),
                    )
                    .to_rfc3339_utc(),
                },
            );
            let ctl_hook = control.clone();
            let clk_hook = Arc::clone(&clock);
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    clk_hook.advance_secs(15);
                    ctl_hook.set_state(DaemonState::Stopped).unwrap();
                    Ok(vec![ExecutionLockInfo {
                        resource_key: "run:active_drain_t1".to_string(),
                        owner_id: "worker:active".to_string(),
                        fencing_token: 1,
                        heartbeat_at: clk_hook.now_utc().to_rfc3339_utc(),
                        expires_at: UtcTimestamp::from_datetime(
                            clk_hook.now_utc().as_datetime() + ChronoDuration::seconds(300),
                        )
                        .to_rfc3339_utc(),
                    }])
                }));
            let res = sess
                .process_drain_event(10, "process_control_event.drain")
                .expect("AlreadyTerminal drain timeout (Stopped) must converge cleanly");
            assert_eq!(res, Some(DaemonState::Stopped));
            assert_eq!(transport.resume_calls.load(Ordering::SeqCst), 0);
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "process_control_event.drain");
            assert_eq!(diags[0].error_code, "ABORT_SHUTDOWN_UNCERTAIN");
        }

        // 5. process_drain_event timeout arm when concurrently transitioned to FailedClosed -> Ok(Some(FailedClosed)) + diagnostic.
        {
            let (mut sess, control, storage, transport, clock, _) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let ctl_hook = control.clone();
            let clk_hook = Arc::clone(&clock);
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    clk_hook.advance_secs(15);
                    ctl_hook.set_state(DaemonState::FailedClosed).unwrap();
                    Ok(vec![ExecutionLockInfo {
                        resource_key: "run:active_drain_t2".to_string(),
                        owner_id: "worker:active".to_string(),
                        fencing_token: 1,
                        heartbeat_at: clk_hook.now_utc().to_rfc3339_utc(),
                        expires_at: UtcTimestamp::from_datetime(
                            clk_hook.now_utc().as_datetime() + ChronoDuration::seconds(300),
                        )
                        .to_rfc3339_utc(),
                    }])
                }));
            let res = sess
                .process_drain_event(10, "process_control_event.drain")
                .expect("AlreadyTerminal drain timeout (FailedClosed) must converge cleanly");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(transport.resume_calls.load(Ordering::SeqCst), 0);
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "process_control_event.drain");
            assert_eq!(diags[0].error_code, "ABORT_SHUTDOWN_UNCERTAIN");
        }

        // 6. Non-terminal drain timeout must still propagate Err(ABORT_SHUTDOWN_UNCERTAIN) + resume Ready + preserve diagnostic.
        {
            let (mut sess, control, storage, transport, clock, _) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let clk_hook = Arc::clone(&clock);
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    clk_hook.advance_secs(15);
                    Ok(vec![ExecutionLockInfo {
                        resource_key: "run:active_drain_t3".to_string(),
                        owner_id: "worker:active".to_string(),
                        fencing_token: 1,
                        heartbeat_at: clk_hook.now_utc().to_rfc3339_utc(),
                        expires_at: UtcTimestamp::from_datetime(
                            clk_hook.now_utc().as_datetime() + ChronoDuration::seconds(300),
                        )
                        .to_rfc3339_utc(),
                    }])
                }));
            let err = sess
                .process_drain_event(10, "process_control_event.drain")
                .expect_err("non-terminal drain timeout must still err");
            assert!(matches!(
                err,
                AppError::Conflict { ref kind, .. } if kind == "ABORT_SHUTDOWN_UNCERTAIN"
            ));
            assert_eq!(control.current_state(), DaemonState::Ready);
            assert_eq!(transport.resume_calls.load(Ordering::SeqCst), 1);
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "process_control_event.drain");
            assert_eq!(diags[0].error_code, "ABORT_SHUTDOWN_UNCERTAIN");
        }

        // 7. Non-terminal rollback error must still propagate Err(...) while recording diagnostic.
        {
            let (mut sess, control, storage, _, clock, _) =
                build_unit_session(DaemonMode::Auto, 0, DbSingletonOwnership::VerifiedOwned);
            storage
                .list_locks_results
                .lock()
                .unwrap()
                .push_back(Err(AppError::Storage {
                    operation: "list_execution_locks".to_string(),
                    message: "transient non-terminal error".to_string(),
                }));
            clock.advance_secs(901);
            let err = sess
                .check_idle_shutdown()
                .expect_err("non-terminal error must still propagate Err");
            assert!(matches!(err, AppError::Storage { .. }));
            assert_eq!(control.current_state(), DaemonState::Ready);
            let diags = sess.runtime_diagnostics();
            assert_eq!(diags.len(), 1);
            assert_eq!(diags[0].source, "check_idle_shutdown");
        }
    }

    #[test]
    fn ut_08_aud22_01_fatal_event_priority_and_cleanup_boundaries() {
        // 1. [Shutdown(RefuseIfBusy), HeartbeatLost] FIFO race via both run_until_stopped and direct process_control_event.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                .unwrap();
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::HeartbeatLost(
                    "hb_lost_after_refuse_fifo".to_string(),
                ))
                .unwrap();

            assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "hb_lost_after_refuse_fifo"));
        }
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::HeartbeatLost(
                    "hb_lost_direct_refuse".to_string(),
                ))
                .unwrap();
            let res = sess
                .process_control_event(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                .expect("fatal event must preempt RefuseIfBusy");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
        }

        // 2. [Shutdown(RefuseIfBusy), FatalStorageFencing] FIFO race.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                .unwrap();
            control.signal_fatal_fencing("fencing_after_refuse_fifo");

            assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "fencing_after_refuse_fifo"));
        }

        // 3. HeartbeatLost arrives DURING check_idle_shutdown() quiescence check (deterministic TimedBarrier).
        {
            let (mut sess, control, storage, _, clock, os_released) =
                build_unit_session(DaemonMode::Auto, 0, DbSingletonOwnership::VerifiedOwned);
            let enter_bar = Arc::new(TimedBarrier::new(2, "ut_08_idle_hb_enter"));
            let sent_bar = Arc::new(TimedBarrier::new(2, "ut_08_idle_hb_sent"));
            let enter_hook = Arc::clone(&enter_bar);
            let sent_hook = Arc::clone(&sent_bar);
            let ctl_sender = control.clone();
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    enter_hook.wait();
                    sent_hook.wait();
                    Ok(vec![])
                }));
            let tx_sender = thread::spawn(move || {
                enter_bar.wait();
                ctl_sender
                    .inner
                    .control_tx
                    .send(DaemonControlEvent::HeartbeatLost(
                        "hb_lost_mid_idle_quiescence".to_string(),
                    ))
                    .unwrap();
                sent_bar.wait();
            });
            clock.advance_secs(901);
            let res = sess
                .check_idle_shutdown()
                .expect("HeartbeatLost during idle quiescence must yield FailedClosed");
            tx_sender.join().unwrap();
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
        }

        // 4. FatalStorageFencing arrives DURING check_idle_shutdown() quiescence check.
        {
            let (mut sess, control, storage, _, clock, os_released) =
                build_unit_session(DaemonMode::Auto, 0, DbSingletonOwnership::VerifiedOwned);
            let enter_bar = Arc::new(TimedBarrier::new(2, "ut_08_idle_fencing_enter"));
            let sent_bar = Arc::new(TimedBarrier::new(2, "ut_08_idle_fencing_sent"));
            let enter_hook = Arc::clone(&enter_bar);
            let sent_hook = Arc::clone(&sent_bar);
            let ctl_sender = control.clone();
            storage
                .list_locks_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    enter_hook.wait();
                    sent_hook.wait();
                    Ok(vec![])
                }));
            let tx_sender = thread::spawn(move || {
                enter_bar.wait();
                ctl_sender.signal_fatal_fencing("fencing_mid_idle_quiescence");
                sent_bar.wait();
            });
            clock.advance_secs(901);
            let res = sess
                .check_idle_shutdown()
                .expect("FatalStorageFencing during idle quiescence must yield FailedClosed");
            tx_sender.join().unwrap();
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
        }

        // 5. Fatal Event arrives AFTER check_quiescent() / RIGHT BEFORE finish_stop_after_quiescence() cleanup.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::HeartbeatLost(
                    "hb_lost_before_finish_stop".to_string(),
                ))
                .unwrap();
            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("finish_stop_after_quiescence must abort Stopped on fatal event");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
        }

        // 6. Real HeartbeatHandle sends HeartbeatLost before hb.stop_and_join() returns inside cleanup_canonical().
        {
            let (mut sess, control, storage, transport, clock, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let hb_in_renew = Arc::new(TimedBarrier::new(2, "ut_08_hb_in_renew"));
            let unblock_hb = Arc::new(TimedBarrier::new(2, "ut_08_hb_unblock"));
            let hb_in_renew_hook = Arc::clone(&hb_in_renew);
            let unblock_hb_hook = Arc::clone(&unblock_hb);
            storage
                .renew_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    hb_in_renew_hook.wait();
                    unblock_hb_hook.wait();
                    Err(AppError::Conflict {
                        kind: "STALE_FENCING_TOKEN".to_string(),
                        message: "heartbeat lost right at cleanup boundary".to_string(),
                    })
                }));
            let unblock_in_cleanup = Arc::clone(&unblock_hb);
            transport
                .stop_cleanup_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    unblock_in_cleanup.wait();
                }));

            let hb = HeartbeatHandle::spawn(
                Arc::clone(&storage) as Arc<dyn StoragePort>,
                Arc::clone(&clock) as Arc<dyn ClockPort>,
                sess.owner_id.clone(),
                sess.fencing_token,
                30,
                Duration::from_millis(1),
                control.inner.control_tx.clone(),
            )
            .unwrap();
            sess.heartbeat = Some(hb);
            hb_in_renew.wait();

            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("HeartbeatLost joined in cleanup_canonical must escalate FailedClosed");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
        }

        // 7. FatalStorageFencing emitted during cleanup_canonical (after Step 1 transport.stop_and_cleanup starts) before DB release.
        {
            let (mut sess, control, storage, transport, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let ctl_hook = control.clone();
            transport
                .stop_cleanup_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    ctl_hook.signal_fatal_fencing("fencing_lost_inside_cleanup");
                }));

            let res = sess.finish_stop_after_quiescence(&control).expect(
                "FatalStorageFencing observed in cleanup_canonical must prevent DB release",
            );
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "fencing_lost_inside_cleanup"));
        }

        // 8. Clean VerifiedOwned exit without any Fatal Event keeps canonical cleanup order and releases DB exactly once.
        {
            let (mut sess, control, storage, transport, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                .unwrap();

            assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
            assert_eq!(
                sess.last_shutdown_outcome(),
                Some(ShutdownOutcome::StoppedCleanly)
            );
            assert!(sess.cleanup_errors().is_empty());
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(transport
                .events
                .lock()
                .unwrap()
                .contains(&"stop_and_cleanup"));
        }
    }

    #[test]
    fn ut_09_aud22_02_boot_pre_ready_fatal_fencing_and_normal_release() {
        let test_identity = |tag: &str| ProfileIdentityRef {
            profile_hash: format!("hash_{tag}"),
            canonical_db_path: PathBuf::from(format!("{tag}.db")),
            runtime_dir: PathBuf::from(format!("{tag}_dir")),
            lock_file_path: PathBuf::from(format!("{tag}_dir/singleton.lock")),
            mutex_name: format!("Global\\{tag}"),
            pipe_name: format!("\\\\.\\pipe\\{tag}"),
            db_path_sha256: "0".repeat(64),
        };

        // 1 & 2. Step 10 (run_startup_recovery) fatal fencing -> FailedClosed + 0 DB releases.
        for fatal_kind in ["STALE_SINGLETON_FENCING", "LOCK_OWNERSHIP_UNCERTAIN"] {
            let storage = Arc::new(UnitStubStorage::new());
            let api = Arc::new(UnitStubApi::new());
            let fk = fatal_kind.to_string();
            api.harness_recovery_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    Err(AppError::Conflict {
                        kind: fk,
                        message: "simulated step 10 fatal singleton fencing".to_string(),
                    })
                }));
            let transport = Arc::new(UnitTransport::new());
            let clock = Arc::new(UnitFixedClock::new());
            let os_released = Arc::new(AtomicUsize::new(0));
            let os_port: Arc<dyn OsSingletonPort> = Arc::new(UnitOsPort {
                released: Arc::clone(&os_released),
            });
            let st_open = Arc::clone(&storage);
            let api_open = Arc::clone(&api);
            let fail = OwnedDaemonSession::boot_with_hooks(
                DaemonConfig::default(),
                test_identity(fatal_kind),
                101,
                1_700_000_000_000,
                os_port,
                transport,
                clock,
                None,
                None,
                None,
                Box::new(move |_| Ok((st_open, api_open, Box::new(|_, _| {})))),
            )
            .err()
            .expect("Step 10 fatal fencing must fail closed");
            assert_eq!(fail.state, DaemonState::FailedClosed);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
        }

        // 3 & 4. Step 10.5 (seed_runtime) fatal fencing -> FailedClosed + 0 DB releases.
        for fatal_kind in ["STALE_SINGLETON_FENCING", "LOCK_OWNERSHIP_UNCERTAIN"] {
            let storage = Arc::new(UnitStubStorage::new());
            let api = Arc::new(UnitStubApi::new());
            let transport = Arc::new(UnitTransport::new());
            let clock = Arc::new(UnitFixedClock::new());
            let os_released = Arc::new(AtomicUsize::new(0));
            let os_port: Arc<dyn OsSingletonPort> = Arc::new(UnitOsPort {
                released: Arc::clone(&os_released),
            });
            let st_open = Arc::clone(&storage);
            let api_open = Arc::clone(&api);
            let fk = fatal_kind.to_string();
            let fail = OwnedDaemonSession::boot_with_hooks(
                DaemonConfig::default(),
                test_identity(fatal_kind),
                102,
                1_700_000_000_000,
                os_port,
                transport,
                clock,
                None,
                None,
                Some(Box::new(move || {
                    Err(AppError::Conflict {
                        kind: fk,
                        message: "simulated step 10.5 fatal singleton fencing".to_string(),
                    })
                })),
                Box::new(move |_| Ok((st_open, api_open, Box::new(|_, _| {})))),
            )
            .err()
            .expect("Step 10.5 fatal fencing must fail closed");
            assert_eq!(fail.state, DaemonState::FailedClosed);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
        }

        // 5. Boot cleanup observes HeartbeatLost from Step 8 HeartbeatHandle -> FailedClosed + 0 DB releases.
        {
            let storage = Arc::new(UnitStubStorage::new());
            let api = Arc::new(UnitStubApi::new());
            let transport = Arc::new(UnitTransport::new());
            let clock = Arc::new(UnitFixedClock::new());
            let os_released = Arc::new(AtomicUsize::new(0));
            let os_port: Arc<dyn OsSingletonPort> = Arc::new(UnitOsPort {
                released: Arc::clone(&os_released),
            });

            let hb_in_renew = Arc::new(TimedBarrier::new(2, "ut_09_boot_hb_in_renew"));
            let unblock_hb = Arc::new(TimedBarrier::new(2, "ut_09_boot_hb_unblock"));
            let hb_in_renew_hook = Arc::clone(&hb_in_renew);
            let unblock_hb_hook = Arc::clone(&unblock_hb);
            storage
                .renew_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    hb_in_renew_hook.wait();
                    unblock_hb_hook.wait();
                    Err(AppError::Conflict {
                        kind: "STALE_FENCING_TOKEN".to_string(),
                        message: "boot heartbeat lost".to_string(),
                    })
                }));
            let unblock_cleanup = Arc::clone(&unblock_hb);
            transport
                .stop_cleanup_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    unblock_cleanup.wait();
                }));

            let st_open = Arc::clone(&storage);
            let api_open = Arc::clone(&api);
            let fail = OwnedDaemonSession::boot_with_hooks(
                DaemonConfig {
                    heartbeat_interval_secs: 1,
                    ..DaemonConfig::default()
                },
                test_identity("boot_hb_lost"),
                103,
                1_700_000_000_000,
                os_port,
                transport,
                clock,
                None,
                None,
                Some(Box::new(move || {
                    hb_in_renew.wait();
                    Err(AppError::Configuration {
                        message: "normal seed config fail after heartbeat entered renew".into(),
                    })
                })),
                Box::new(move |_| Ok((st_open, api_open, Box::new(|_, _| {})))),
            )
            .err()
            .expect("boot with HeartbeatLost must fail closed");
            assert_eq!(fail.state, DaemonState::FailedClosed);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(fail
                .cleanup_errors
                .iter()
                .any(|e| e.contains("boot heartbeat lost")));
        }

        // 6 & 7. Normal pre-ready Configuration & Storage failures while VerifiedOwned preserve 1 DB release.
        for normal_err in [
            AppError::Configuration {
                message: "simulated seed configuration failure".to_string(),
            },
            AppError::Storage {
                operation: "seed_builtin_catalog".to_string(),
                message: "simulated seed storage failure".to_string(),
            },
        ] {
            let storage = Arc::new(UnitStubStorage::new());
            let api = Arc::new(UnitStubApi::new());
            let transport = Arc::new(UnitTransport::new());
            let clock = Arc::new(UnitFixedClock::new());
            let os_released = Arc::new(AtomicUsize::new(0));
            let os_port: Arc<dyn OsSingletonPort> = Arc::new(UnitOsPort {
                released: Arc::clone(&os_released),
            });
            let st_open = Arc::clone(&storage);
            let api_open = Arc::clone(&api);
            let err_to_ret = normal_err.clone();
            let fail = OwnedDaemonSession::boot_with_hooks(
                DaemonConfig {
                    heartbeat_interval_secs: 60,
                    ..DaemonConfig::default()
                },
                test_identity("normal_preready"),
                104,
                1_700_000_000_000,
                os_port,
                transport,
                clock,
                None,
                None,
                Some(Box::new(move || Err(err_to_ret))),
                Box::new(move |_| Ok((st_open, api_open, Box::new(|_, _| {})))),
            )
            .err()
            .expect("normal seed failure must return BootFailure");
            assert_eq!(fail.state, DaemonState::FailedClosed);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn ut_10_aud22_04_safe_error_projection_code_sanitization() {
        let too_long = "A".repeat(65);
        let malicious_inputs = [
            "",
            too_long.as_str(),
            "LINE1\nLINE2",
            "TAB\tINJECTION",
            "C:\\Users\\alice\\runtime.db",
            "/var/lib/gantry/runtime.db",
            "SELECT * FROM execution_locks",
            "CODE_UNICODE_한글",
            "{\"injected\":\"field\"}",
        ];

        for bad in &malicious_inputs {
            let cases = [
                AppError::Conflict {
                    kind: (*bad).to_string(),
                    message: "raw message".to_string(),
                },
                AppError::Storage {
                    operation: (*bad).to_string(),
                    message: "raw message".to_string(),
                },
                AppError::Filesystem {
                    operation: (*bad).to_string(),
                    message: "raw message".to_string(),
                },
                AppError::PolicyViolation {
                    rule: (*bad).to_string(),
                    message: "raw message".to_string(),
                },
                AppError::NotFound {
                    entity: (*bad).to_string(),
                    id: "raw_id".to_string(),
                },
            ];
            for err in &cases {
                let proj = project_safe_error(err);
                assert_eq!(proj.error_code, "UNSPECIFIED_CODE", "input={bad:?}");
                assert!(proj.summary.contains("UNSPECIFIED_CODE"));
                assert!(!proj.summary.contains("runtime.db"));
                assert!(!proj.summary.contains("SELECT"));
                assert!(!proj.summary.contains("injected"));
                assert!(!proj.summary.contains("raw message"));
            }
        }

        // Valid public error codes (including exact 64-byte identifier) must remain intact.
        let exact_64 = "A".repeat(64);
        for valid in [
            "SINGLETON_OWNER_ALIVE",
            "NON_SINGLETON_LOCK_UNEXPIRED",
            "SINGLETON_ALREADY_HELD",
            "STALE_SINGLETON_FENCING",
            "LOCK_OWNERSHIP_UNCERTAIN",
            "MALFORMED_EXECUTION_LOCK",
            "daemon.boot:v2-check",
            exact_64.as_str(),
        ] {
            let proj = project_safe_error(&AppError::Conflict {
                kind: valid.to_string(),
                message: "raw secret".to_string(),
            });
            assert_eq!(proj.error_code, valid);
            assert_eq!(proj.summary, format!("conflict: {valid}"));
        }
    }

    #[test]
    fn ut_11_reaud22_01_linearized_release_gate_open_releasing_sealed_and_channel_fail() {
        // 1. Fatal reason recorded directly in Open ownership_gate BEFORE release approval -> 0 DB releases.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            {
                let mut gate = control.inner.ownership_gate.lock().unwrap();
                gate.fatal_reason = Some("gate_recorded_before_release".to_string());
            }
            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("fatal reason in gate must fail closed");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert_eq!(
                control.ownership_gate_phase_for_test(),
                Ok((DbReleaseGatePhase::Sealed, true))
            );
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "gate_recorded_before_release"));
        }

        // 2. HeartbeatLost observed BEFORE release approval -> 0 DB releases.
        {
            let (mut sess, control, storage, transport, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let tx_cleanup = control.inner.control_tx.clone();
            transport
                .stop_cleanup_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    tx_cleanup
                        .send(DaemonControlEvent::HeartbeatLost(
                            "hb_lost_before_release_gate".to_string(),
                        ))
                        .unwrap();
                }));
            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("HeartbeatLost before release gate must fail closed");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(
                control.ownership_gate_phase_for_test(),
                Ok((DbReleaseGatePhase::Sealed, true))
            );
        }

        // 3. FatalStorageFencing observed BEFORE release approval -> 0 DB releases.
        {
            let (mut sess, control, storage, transport, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let ctl_hook = control.clone();
            transport
                .stop_cleanup_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    ctl_hook.signal_fatal_fencing("fencing_before_release_gate");
                }));
            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("FatalStorageFencing before release gate must fail closed");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(
                control.ownership_gate_phase_for_test(),
                Ok((DbReleaseGatePhase::Sealed, true))
            );
        }

        // 4. Concurrent race right across the observe_fatal_events_during_cleanup <-> release boundary:
        //    Every interleaving MUST linearize cleanly to EITHER pre-release block (0 releases)
        //    OR post-authorization fatal escalation (1 honest release + POST_RELEASE_FATAL_FENCING + FailedClosed).
        //    ZERO silent drops or StoppedCleanly!
        for iter in 0..40 {
            let (mut sess, control, storage, transport, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let bar = Arc::new(TimedBarrier::new(2, "ut_11_boundary_race"));
            let bar_hook = Arc::clone(&bar);
            transport
                .stop_cleanup_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    bar_hook.wait();
                }));
            let ctl_sig = control.clone();
            let reason = format!("concurrent_boundary_fatal_{iter}");
            let reason_sig = reason.clone();
            let t = thread::spawn(move || {
                bar.wait();
                ctl_sig.signal_fatal_fencing(reason_sig);
            });
            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("concurrent fatal race must never return Err");
            t.join().unwrap();

            assert_eq!(os_released.load(Ordering::SeqCst), 1, "iter={iter}");
            assert_eq!(
                control.ownership_gate_phase_for_test(),
                Ok((DbReleaseGatePhase::Sealed, true)),
                "iter={iter}"
            );

            let releases = storage.release_singleton_calls.load(Ordering::SeqCst);
            if releases == 0 {
                // Linearized BEFORE release authorization: FailedClosed + 0 releases.
                assert_eq!(res, Some(DaemonState::FailedClosed), "iter={iter}");
                assert_eq!(
                    control.current_state(),
                    DaemonState::FailedClosed,
                    "iter={iter}"
                );
                assert_eq!(sess.last_shutdown_outcome(), None, "iter={iter}");
                assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
                assert!(sess.cleanup_errors().iter().any(|e| e == &reason));
            } else {
                assert_eq!(releases, 1);
                assert_eq!(sess.db_ownership, DbSingletonOwnership::NotHeld);
                let post_reasons = control.post_release_fatal_reasons_for_test().unwrap();
                assert!(
                    post_reasons.iter().any(|r| r == &reason),
                    "iter={iter}, post_reasons={post_reasons:?}"
                );
                let diags = sess.runtime_diagnostics();
                assert!(
                    diags
                        .iter()
                        .any(|d| d.error_code == POST_RELEASE_FATAL_FENCING_CODE),
                    "iter={iter}, diags={diags:?}"
                );
                // Either linearized DURING release (FailedClosed + signal_fatal_fencing.during_release)
                // or AFTER gate sealed (Stopped + signal_fatal_fencing.post_release).
                if diags
                    .iter()
                    .any(|d| d.source == "signal_fatal_fencing.during_release")
                {
                    assert_eq!(res, Some(DaemonState::FailedClosed), "iter={iter}");
                    assert_eq!(
                        control.current_state(),
                        DaemonState::FailedClosed,
                        "iter={iter}"
                    );
                    assert_eq!(sess.last_shutdown_outcome(), None, "iter={iter}");
                } else {
                    assert_eq!(res, Some(DaemonState::Stopped), "iter={iter}");
                    assert!(diags
                        .iter()
                        .any(|d| d.source == "signal_fatal_fencing.post_release"));
                }
            }
        }

        // 5. Gate in DbReleaseGatePhase::Releasing: signal_fatal_fencing() runs INSIDE release_singleton_lock_in_place(),
        //    linearizes deterministically, records post-release diagnostic, and prevents StoppedCleanly.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let entered_bar = Arc::new(TimedBarrier::new(2, "ut_11_releasing_entered"));
            let signaled_bar = Arc::new(TimedBarrier::new(2, "ut_11_releasing_signaled"));
            let entered_hook = Arc::clone(&entered_bar);
            let signaled_hook = Arc::clone(&signaled_bar);
            storage
                .release_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    entered_hook.wait();
                    signaled_hook.wait();
                    Ok(())
                }));

            let ctl_sig = control.clone();
            let helper = thread::spawn(move || {
                entered_bar.wait();
                assert_eq!(
                    ctl_sig.ownership_gate_phase_for_test(),
                    Ok((DbReleaseGatePhase::Releasing, true))
                );
                ctl_sig.signal_fatal_fencing("fencing_during_release");
                signaled_bar.wait();
            });

            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("fatal during release must escalate to FailedClosed");
            helper.join().unwrap();

            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::NotHeld);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(
                control.ownership_gate_phase_for_test(),
                Ok((DbReleaseGatePhase::Sealed, true))
            );
            assert_eq!(
                control.post_release_fatal_reasons_for_test().unwrap(),
                vec!["fencing_during_release".to_string()]
            );
            let diags = sess.runtime_diagnostics();
            assert!(diags.iter().any(|d| {
                d.source == "signal_fatal_fencing.during_release"
                    && d.error_code == POST_RELEASE_FATAL_FENCING_CODE
            }));
        }

        // 6. Gate in DbReleaseGatePhase::Sealed AFTER completed release: signal_fatal_fencing()
        //    preserves Completed release (1 call) and records post-release diagnostic explicitly (no silent drop).
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("clean VerifiedOwned shutdown must succeed");
            assert_eq!(res, Some(DaemonState::Stopped));
            assert_eq!(
                sess.last_shutdown_outcome(),
                Some(ShutdownOutcome::StoppedCleanly)
            );
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(
                control.ownership_gate_phase_for_test(),
                Ok((DbReleaseGatePhase::Sealed, true))
            );

            control.signal_fatal_fencing("fencing_after_sealed");
            assert_eq!(control.current_state(), DaemonState::Stopped);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                control.post_release_fatal_reasons_for_test().unwrap(),
                vec!["fencing_after_sealed".to_string()]
            );
            let diags = sess.runtime_diagnostics();
            assert!(diags.iter().any(|d| {
                d.source == "signal_fatal_fencing.post_release"
                    && d.error_code == POST_RELEASE_FATAL_FENCING_CODE
            }));
        }

        // 7. VerifiedOwned clean shutdown with zero Fatal Events preserves exact 1 DB release and 0 diagnostics.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            control
                .inner
                .control_tx
                .send(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                .unwrap();
            assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
            assert_eq!(
                sess.last_shutdown_outcome(),
                Some(ShutdownOutcome::StoppedCleanly)
            );
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(sess.cleanup_errors().is_empty());
            assert!(sess.runtime_diagnostics().is_empty());
            assert_eq!(
                control.ownership_gate_phase_for_test(),
                Ok((DbReleaseGatePhase::Sealed, true))
            );
        }

        // 8. Control channel send() failure still persists gate.fatal_reason + records safe diagnostic
        //    AND blocks DB release (0 calls) during cleanup.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            // Drop the original receiver so `control_tx.send(...)` fails with SendError.
            let (_dummy_tx, dummy_rx) = mpsc::channel();
            sess.control_rx = dummy_rx;

            control.signal_fatal_fencing("fencing_when_channel_closed");
            let diags = sess.runtime_diagnostics();
            assert!(diags.iter().any(|d| {
                d.source == "signal_fatal_fencing.channel_disconnected"
                    && d.error_code == CONTROL_CHANNEL_DISCONNECTED_CODE
            }));

            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("gate fatal reason must block release even after channel failure");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == "fencing_when_channel_closed"));
        }
    }

    #[test]
    fn ut_12_reaud22_02_ownership_gate_mutex_poison_fail_closed() {
        const RAW_PANIC_SECRET: &str = "SECRET_PANIC_PAYLOAD_C:\\secret\\runtime.db";

        let poison_ownership_gate = |control: &DaemonControlRef| {
            let ctl = control.clone();
            let err = thread::spawn(move || {
                let _guard = ctl.inner.ownership_gate.lock().unwrap();
                panic!("{RAW_PANIC_SECRET}");
            })
            .join()
            .expect_err("helper thread must panic to poison ownership_gate");
            drop(err);
        };

        // Case A: Poison observed via pop_pending_or_channel_fatal_event() during RefuseIfBusy control event.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            poison_ownership_gate(&control);

            let res = sess
                .process_control_event(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
                .expect("poisoned ownership_gate must fail closed without Err");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == OWNERSHIP_GATE_POISONED_REASON));
            assert!(sess
                .runtime_diagnostics()
                .iter()
                .any(|d| d.error_code == OWNERSHIP_GATE_POISONED_CODE));
            for err_msg in sess.cleanup_errors() {
                assert!(!err_msg.contains("SECRET_PANIC_PAYLOAD"));
                assert!(!err_msg.contains("runtime.db"));
            }
            for diag in sess.runtime_diagnostics() {
                assert!(!diag.summary.contains("SECRET_PANIC_PAYLOAD"));
                assert!(!diag.summary.contains("runtime.db"));
            }
        }

        // Case B: Poison injected AFTER finish_stop_after_quiescence() pre-drain, so
        // observe_fatal_events_during_cleanup() directly encounters Err(PoisonError).
        {
            let (mut sess, control, storage, transport, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            let ctl_hook = control.clone();
            transport
                .stop_cleanup_hooks
                .lock()
                .unwrap()
                .push_back(Box::new(move || {
                    poison_ownership_gate(&ctl_hook);
                }));

            let res = sess.finish_stop_after_quiescence(&control).expect(
                "poisoned ownership_gate in observe_fatal_events_during_cleanup must fail closed",
            );
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(control.current_state(), DaemonState::FailedClosed);
            assert_eq!(sess.db_ownership, DbSingletonOwnership::LostOrUncertain);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert_eq!(sess.last_shutdown_outcome(), None);
            assert!(sess
                .cleanup_errors()
                .iter()
                .any(|e| e == OWNERSHIP_GATE_POISONED_REASON));
            assert!(sess
                .runtime_diagnostics()
                .iter()
                .any(|d| d.error_code == OWNERSHIP_GATE_POISONED_CODE));
            for err_msg in sess.cleanup_errors() {
                assert!(!err_msg.contains("SECRET_PANIC_PAYLOAD"));
                assert!(!err_msg.contains("runtime.db"));
            }
        }

        // Case C: signal_fatal_fencing() on poisoned gate records safe diagnostic, forwards fail-closed signal, and does not panic.
        {
            let (mut sess, control, storage, _, _, os_released) =
                build_unit_session(DaemonMode::Explicit, 0, DbSingletonOwnership::VerifiedOwned);
            poison_ownership_gate(&control);
            control.signal_fatal_fencing("caller_after_poison");
            assert!(control.runtime_diagnostics().iter().any(|d| {
                d.source == "signal_fatal_fencing.gate_poisoned"
                    && d.error_code == OWNERSHIP_GATE_POISONED_CODE
            }));

            let res = sess
                .finish_stop_after_quiescence(&control)
                .expect("poisoned gate signal must fail closed");
            assert_eq!(res, Some(DaemonState::FailedClosed));
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
            assert_eq!(os_released.load(Ordering::SeqCst), 1);
            assert!(sess
                .cleanup_errors()
                .iter()
                .all(|e| !e.contains("SECRET_PANIC_PAYLOAD") && !e.contains("runtime.db")));
        }
    }
}
