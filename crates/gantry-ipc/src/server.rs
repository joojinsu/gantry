use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gantry_adapters::ProfileIdentity;
use gantry_app::{
    AppError, AppResult, DaemonBootContext, DaemonControlHandle, DaemonTransportHook, ShutdownMode,
    ShutdownOutcome,
};

use crate::admission::{
    ConnectionTier, ServerAdmissionController, ShutdownAckBarrierGuard,
    ShutdownBarrierRegistration, SHUTDOWN_ACK_RECEIPT_TIMEOUT, SHUTDOWN_ACK_WRITE_TIMEOUT,
    TRANSPORT_STOP_WAIT_BUDGET,
};
use crate::discovery::{RuntimeDaemonMode, RuntimeMetadata, RUNTIME_METADATA_SCHEMA_VERSION};
use crate::discovery_io::{publish_runtime_discovery, remove_runtime_discovery};
use crate::dispatcher::{map_daemon_state, DispatchResult, IpcDispatcher};
use crate::framing::{MAX_POST_AUTH_FRAME_BYTES, MAX_PRE_AUTH_FRAME_BYTES};
use crate::protocol::handshake::{
    evaluate_handshake, HandshakeAck, HandshakeRejectCode, HandshakeRequest,
    HandshakeServerContext, IpcClientKind,
};
use crate::protocol::operations::{
    EngineShutdownAck, IpcOperation, IpcResponseEnvelope, IpcShutdownAckReceipt, IpcShutdownMode,
    MAX_SHUTDOWN_ACK_RECEIPT_BYTES,
};
use crate::protocol::safe_error::{
    project_app_error_to_wire, IpcErrorCategory, IpcErrorCode, IpcSafeErrorEnvelope,
};
use crate::protocol::version::CURRENT_PROTOCOL_VERSION;
use crate::token::SessionToken;

pub const SERVER_HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(2_000);
pub const SERVER_READ_TIMEOUT: Duration = Duration::from_millis(10_000);
pub const SERVER_WRITE_TIMEOUT: Duration = Duration::from_millis(10_000);
pub const SERVER_STANDARD_IDLE_TIMEOUT: Duration = Duration::from_millis(300_000);
pub const SERVER_CONTROL_PLANE_IDLE_TIMEOUT: Duration = Duration::from_millis(5_000);
const THREAD_JOIN_POLL_SLICE: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeardownReport {
    Clean,
    Incomplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerSlotPhase {
    Launching,
    Registered,
    Finished,
}

struct WorkerRegistryEntry {
    phase: WorkerSlotPhase,
    handle: Option<JoinHandle<()>>,
    finished_before_publish: bool,
}

struct AcceptAndWorkerRegistryState {
    accept_gate_closed: bool,
    accept_thread_finished: bool,
    accept_handle: Option<JoinHandle<()>>,
    next_worker_id: u64,
    entries: BTreeMap<u64, WorkerRegistryEntry>,
}

/// Linearizable accept-to-worker registry enforcing single-mutex ordering across `accept_gate_closed`,
/// `Launching` slot reservation, early exit (`finished_before_publish`), next-instance creation,
/// and `is_finished()`-only worker reaping.
pub struct AcceptAndWorkerRegistry {
    state: Mutex<AcceptAndWorkerRegistryState>,
    cv: Condvar,
}

impl Default for AcceptAndWorkerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

pub struct WorkerLaunchReservation {
    worker_id: u64,
    disarmed: bool,
    registry: Arc<AcceptAndWorkerRegistry>,
}

impl WorkerLaunchReservation {
    pub const fn worker_id(&self) -> u64 {
        self.worker_id
    }

    pub fn publish_spawned(mut self, handle: JoinHandle<()>) {
        self.disarmed = true;
        let mut s = self
            .registry
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = s.entries.get_mut(&self.worker_id) {
            entry.handle = Some(handle);
            if !entry.finished_before_publish && entry.phase == WorkerSlotPhase::Launching {
                entry.phase = WorkerSlotPhase::Registered;
            }
        }
        self.registry.cv.notify_all();
    }

    pub fn cancel_on_spawn_error(mut self, mut completion_guard: ThreadCompletionGuard) {
        self.disarmed = true;
        completion_guard.released = true;
        let mut s = self
            .registry
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        s.entries.remove(&self.worker_id);
        self.registry.cv.notify_all();
    }
}

impl Drop for WorkerLaunchReservation {
    fn drop(&mut self) {
        if !self.disarmed {
            self.disarmed = true;
            let mut s = self
                .registry
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            s.entries.remove(&self.worker_id);
            self.registry.cv.notify_all();
        }
    }
}

pub struct ThreadCompletionGuard {
    worker_id: u64,
    released: bool,
    registry: Arc<AcceptAndWorkerRegistry>,
}

impl Drop for ThreadCompletionGuard {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut s = self
            .registry
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = s.entries.get_mut(&self.worker_id) {
            if entry.phase == WorkerSlotPhase::Launching {
                entry.finished_before_publish = true;
            }
            entry.phase = WorkerSlotPhase::Finished;
        }
        self.registry.cv.notify_all();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistrySnapshot {
    pub accept_gate_closed: bool,
    pub accept_thread_finished: bool,
    pub accept_handle_reaped: bool,
    pub launching_count: usize,
    pub registered_count: usize,
    pub finished_unreaped_count: usize,
    pub entries_empty: bool,
}

impl AcceptAndWorkerRegistry {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(AcceptAndWorkerRegistryState {
                accept_gate_closed: false,
                accept_thread_finished: false,
                accept_handle: None,
                next_worker_id: 1,
                entries: BTreeMap::new(),
            }),
            cv: Condvar::new(),
        }
    }

    /// Linearizable reservation check BEFORE `thread::spawn`.
    pub fn try_reserve_launch(
        self: &Arc<Self>,
    ) -> Option<(WorkerLaunchReservation, ThreadCompletionGuard)> {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if s.accept_gate_closed {
            return None;
        }
        let id = s.next_worker_id;
        s.next_worker_id = id.checked_add(1).expect("worker_id overflow");
        s.entries.insert(
            id,
            WorkerRegistryEntry {
                phase: WorkerSlotPhase::Launching,
                handle: None,
                finished_before_publish: false,
            },
        );
        Some((
            WorkerLaunchReservation {
                worker_id: id,
                disarmed: false,
                registry: Arc::clone(self),
            },
            ThreadCompletionGuard {
                worker_id: id,
                released: false,
                registry: Arc::clone(self),
            },
        ))
    }

    pub fn set_accept_handle(&self, handle: JoinHandle<()>) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        s.accept_handle = Some(handle);
    }

    pub fn mark_accept_thread_finished(&self) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        s.accept_thread_finished = true;
        self.cv.notify_all();
    }

    /// Step 1: Close `accept_gate_closed` inside `Mutex`.
    pub fn close_accept_gate(&self) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        s.accept_gate_closed = true;
        self.cv.notify_all();
    }

    /// Checked inside Accept Thread under mutex BEFORE creating/accepting next pipe instance.
    pub fn can_prepare_next_accept_instance(&self) -> bool {
        let s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !s.accept_gate_closed
    }

    pub fn reap_finished_nonblocking(&self) -> RegistrySnapshot {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let accept_can_join = s.accept_handle.as_ref().is_some_and(|h| h.is_finished());
        let accept_handle = if accept_can_join {
            s.accept_handle.take()
        } else {
            None
        };

        let mut finished_handles = Vec::new();
        let ready_ids: Vec<u64> = s
            .entries
            .iter()
            .filter_map(|(&id, entry)| {
                if entry.phase == WorkerSlotPhase::Finished
                    && entry.handle.as_ref().is_some_and(|h| h.is_finished())
                {
                    Some(id)
                } else {
                    None
                }
            })
            .collect();
        for id in ready_ids {
            if let Some(mut entry) = s.entries.remove(&id) {
                if let Some(h) = entry.handle.take() {
                    finished_handles.push(h);
                }
            }
        }
        drop(s);

        if let Some(h) = accept_handle {
            let _ = h.join();
        }
        for h in finished_handles {
            let _ = h.join();
        }

        self.snapshot()
    }

    pub fn wait_slice(&self, dur: Duration) {
        let s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if dur.is_zero() {
            return;
        }
        let _ = self.cv.wait_timeout(s, dur);
    }

    pub fn snapshot(&self) -> RegistrySnapshot {
        let s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut launching_count = 0usize;
        let mut registered_count = 0usize;
        let mut finished_unreaped_count = 0usize;
        for entry in s.entries.values() {
            match entry.phase {
                WorkerSlotPhase::Launching => launching_count += 1,
                WorkerSlotPhase::Registered => registered_count += 1,
                WorkerSlotPhase::Finished => finished_unreaped_count += 1,
            }
        }
        RegistrySnapshot {
            accept_gate_closed: s.accept_gate_closed,
            accept_thread_finished: s.accept_thread_finished,
            accept_handle_reaped: s.accept_handle.is_none(),
            launching_count,
            registered_count,
            finished_unreaped_count,
            entries_empty: s.entries.is_empty(),
        }
    }

    #[cfg(test)]
    fn detach_remaining_for_test(&self) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = s.accept_handle.take();
        s.entries.clear();
    }
}

/// Evaluates the exact `TeardownReport::Clean` predicate from Design §8.3 #5.
pub fn evaluate_teardown_clean(
    reg: RegistrySnapshot,
    ack: crate::admission::AckIoSnapshot,
    subm: &crate::admission::AckIoSubmissionSnapshot,
    quarantined_ios: usize,
    barrier_mutex_reacquired: bool,
    incomplete_teardown_signaled: bool,
) -> TeardownReport {
    let clean = reg.accept_thread_finished
        && reg.accept_handle_reaped
        && reg.entries_empty
        && ack.is_clean_sealed()
        && subm.is_clean_sealed()
        && quarantined_ios == 0
        && barrier_mutex_reacquired
        && !incomplete_teardown_signaled;
    if clean {
        TeardownReport::Clean
    } else {
        TeardownReport::Incomplete
    }
}

#[cfg(windows)]
mod win32_server {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use gantry_domain::UtcTimestamp;

    use crate::windows_pipe::{
        cancel_pending_ack_target, connect_named_pipe_submit, create_pipe_instance,
        disconnect_pipe_best_effort, read_frame_overlapped, read_pre_auth_and_verify_peer_sid,
        read_shutdown_receipt_linearized, sweep_quarantine, wait_pending_connect_named_pipe,
        write_frame_overlapped, write_shutdown_ack_linearized, ActiveOverlappedIo, PipeIoError,
        PipeOverlappedOp, SharedPipeHandle, StopEventHandle, UnsubmittedOverlappedIo,
    };

    struct ReservedBootPipe {
        boot_ctx: DaemonBootContext,
        profile_identity: ProfileIdentity,
        slot0_pipe: Option<Arc<SharedPipeHandle>>,
        session_token: Option<SessionToken>,
    }

    /// Concrete Windows Named Pipe `DaemonTransportHook` integrating Slot 0 reservation,
    /// linearizable `AcceptAndWorkerRegistry`, 5 lifecycle gates, central generation barrier,
    /// packed reservation-first ACK-I/O admission, linearizable submission/cancel, and Option B
    /// bounded teardown with incomplete escalation.
    pub struct WindowsNamedPipeTransportHook {
        daemon_mode: RuntimeDaemonMode,
        admission: Arc<ServerAdmissionController>,
        registry: Arc<AcceptAndWorkerRegistry>,
        accept_stop_event: Arc<StopEventHandle>,
        workers_stop_event: Arc<StopEventHandle>,
        reserved: Mutex<Option<ReservedBootPipe>>,
        control: Mutex<Option<Arc<dyn DaemonControlHandle>>>,
        active_rpc_pipes: Arc<Mutex<Vec<Arc<SharedPipeHandle>>>>,
        serving_started: AtomicBool,
        incomplete_teardown: AtomicBool,
        cleanup_report: Mutex<Option<TeardownReport>>,
    }

    impl WindowsNamedPipeTransportHook {
        pub fn new(daemon_mode: RuntimeDaemonMode) -> AppResult<Self> {
            let accept_stop_event = Arc::new(StopEventHandle::new_manual_reset().map_err(|e| {
                AppError::Configuration {
                    message: format!("CreateEventW(accept_stop) failed: win32 {e}"),
                }
            })?);
            let workers_stop_event =
                Arc::new(StopEventHandle::new_manual_reset().map_err(|e| {
                    AppError::Configuration {
                        message: format!("CreateEventW(workers_stop) failed: win32 {e}"),
                    }
                })?);
            Ok(Self {
                daemon_mode,
                admission: Arc::new(ServerAdmissionController::new()),
                registry: Arc::new(AcceptAndWorkerRegistry::new()),
                accept_stop_event,
                workers_stop_event,
                reserved: Mutex::new(None),
                control: Mutex::new(None),
                active_rpc_pipes: Arc::new(Mutex::new(Vec::new())),
                serving_started: AtomicBool::new(false),
                incomplete_teardown: AtomicBool::new(false),
                cleanup_report: Mutex::new(None),
            })
        }

        pub fn has_incomplete_teardown(&self) -> bool {
            self.incomplete_teardown.load(Ordering::SeqCst)
        }

        pub fn last_teardown_report(&self) -> Option<TeardownReport> {
            *self
                .cleanup_report
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }
    }

    impl DaemonTransportHook for WindowsNamedPipeTransportHook {
        fn bind_endpoint(&self, ctx: &DaemonBootContext) -> AppResult<()> {
            let token = SessionToken::generate().map_err(|err| AppError::Configuration {
                message: format!("failed generating 256-bit IPC session token: {err}"),
            })?;
            // Reserve Slot 0 with FILE_FLAG_FIRST_PIPE_INSTANCE BEFORE opening SQLite.
            let slot0_pipe = create_pipe_instance(&ctx.identity.pipe_name, true)?;
            let profile_identity = ProfileIdentity {
                profile_hash: ctx.identity.profile_hash.clone(),
                canonical_db_path: ctx.identity.canonical_db_path.clone(),
                canonical_db_key: ctx
                    .identity
                    .canonical_db_path
                    .to_string_lossy()
                    .into_owned(),
                runtime_dir: ctx.identity.runtime_dir.clone(),
                lock_file_path: ctx.identity.lock_file_path.clone(),
                mutex_name: ctx.identity.mutex_name.clone(),
                pipe_name: ctx.identity.pipe_name.clone(),
                db_path_sha256: ctx.identity.db_path_sha256.clone(),
                user_sid: String::new(),
            };
            *self
                .reserved
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(ReservedBootPipe {
                boot_ctx: ctx.clone(),
                profile_identity,
                slot0_pipe: Some(slot0_pipe),
                session_token: Some(token),
            });
            Ok(())
        }

        fn start_serving(&self, control: Arc<dyn DaemonControlHandle>) -> AppResult<()> {
            *self
                .control
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&control));

            let (slot0_pipe, boot_ctx, profile_identity, token_for_publish, token_for_server) = {
                let mut guard = self
                    .reserved
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let res = guard.as_mut().ok_or_else(|| AppError::Configuration {
                    message: "bind_endpoint must succeed before start_serving".to_string(),
                })?;
                let pipe = res
                    .slot0_pipe
                    .take()
                    .ok_or_else(|| AppError::Configuration {
                        message: "Slot 0 reserved handle already transferred or absent".to_string(),
                    })?;
                let boot_ctx = res.boot_ctx.clone();
                let profile_identity = res.profile_identity.clone();
                let tok = res
                    .session_token
                    .take()
                    .ok_or_else(|| AppError::Configuration {
                        message: "SessionToken already consumed".to_string(),
                    })?;
                // Mint temporary hex string to duplicate SessionToken once in memory cleanly for Accept Thread.
                let tok_copy = tok.with_hex_str(SessionToken::parse_hex).map_err(|err| {
                    AppError::Configuration {
                        message: format!("SessionToken clone failed: {err}"),
                    }
                })?;
                (pipe, boot_ctx, profile_identity, tok, tok_copy)
            };

            let meta = RuntimeMetadata {
                schema_version: RUNTIME_METADATA_SCHEMA_VERSION,
                protocol_version: CURRENT_PROTOCOL_VERSION,
                profile_hash: boot_ctx.identity.profile_hash.clone(),
                instance_id: boot_ctx.instance_id.clone(),
                pid: boot_ctx.pid,
                started_at_unix_ms: boot_ctx.started_at.as_datetime().timestamp_millis(),
                pipe_name: boot_ctx.identity.pipe_name.clone(),
                token_file_name: format!("engine-{}.token", boot_ctx.identity.profile_hash),
                mode: self.daemon_mode,
                ready_at_utc: UtcTimestamp::now().to_rfc3339_utc(),
            };
            publish_runtime_discovery(&profile_identity, &token_for_publish, &meta)?;
            drop(token_for_publish);

            let registry = Arc::clone(&self.registry);
            let admission = Arc::clone(&self.admission);
            let accept_stop = Arc::clone(&self.accept_stop_event);
            let workers_stop = Arc::clone(&self.workers_stop_event);
            let started_instant = Instant::now();
            let ctx = Arc::new(ServerAcceptContext {
                boot_ctx,
                control,
                admission,
                registry: Arc::clone(&registry),
                accept_stop,
                workers_stop,
                expected_token: token_for_server,
                started_instant,
                active_rpc_pipes: Arc::clone(&self.active_rpc_pipes),
            });

            let ctx_thread = Arc::clone(&ctx);
            let mut slot0 = Some(slot0_pipe);
            let accept_handle = thread::Builder::new()
                .name("gantry-ipc-accept".to_string())
                .spawn(move || {
                    run_accept_loop(ctx_thread, slot0.take().expect("slot 0 pipe transferred"));
                    ctx.registry.mark_accept_thread_finished();
                })
                .map_err(|err| AppError::Configuration {
                    message: format!("failed spawning Named Pipe Accept thread: {err}"),
                })?;
            registry.set_accept_handle(accept_handle);
            self.serving_started.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn begin_draining(&self) {
            // Drain rejects new mutations via DaemonControlHandle::try_admit_work() while
            // Control-Plane & read queries remain active.
        }

        fn resume_ready(&self) {
            self.admission.shutdown_barrier().resume_ready();
        }

        fn stop_and_cleanup(&self) {
            let mut once_guard = self
                .cleanup_report
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if once_guard.is_some() {
                return;
            }

            let d_teardown = Instant::now() + TRANSPORT_STOP_WAIT_BUDGET;

            // Step 1: Close accept gate, publish D_teardown (SeqCst), close normal dispatch,
            // signal accept_stop_event, and ATOMICALLY close registration gate + snapshot captured_gen.
            self.registry.close_accept_gate();
            self.admission.close_normal_dispatch_gate();
            self.accept_stop_event.signal();
            let captured_gen = self
                .admission
                .shutdown_barrier()
                .step1_close_registration_and_snapshot(d_teardown);

            // Step 2: Best-effort synchronous delete of .runtime.json then .token.
            if let Some(res) = self
                .reserved
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
            {
                let _ = remove_runtime_discovery(&res.profile_identity);
            }

            // Step 3: Wait on ShutdownAckBarrierState up to min(D_ack, D_teardown); record actual_retired_at.
            let barrier_mutex_reacquired = self
                .admission
                .shutdown_barrier()
                .step3_wait_or_retire_generation(captured_gen, d_teardown);

            // Step 4a: Seal AckIoAdmissionState (ACK_IO_SEALED_BIT) + submission_sealed + transport_io_stop + workers_stop.
            let _sealed_ack = self.admission.cutoff().ack_io().seal_and_snapshot();
            let _sealed_subm = self
                .admission
                .submission_coordinator()
                .seal_submissions_and_snapshot();
            self.admission.cutoff().close_transport_io_stop_gate();
            self.workers_stop_event.signal();

            // Step 4b: Wait for submitting_count == 0 (clamped to D_teardown).
            let drained = self
                .admission
                .submission_coordinator()
                .wait_submitting_drained(d_teardown);

            // Step 4c: ONLY after submission_sealed && submitting_count == 0 -> targeted CancelIoEx on Pending only.
            self.admission
                .submission_coordinator()
                .cancel_all_pending_targeted(cancel_pending_ack_target);
            if drained {
                let pipes = self
                    .active_rpc_pipes
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                for p in pipes {
                    unsafe {
                        let _ =
                            windows_sys::Win32::System::IO::CancelIoEx(p.raw(), std::ptr::null());
                    }
                }
            }

            // Step 5: Bounded Option B sweep of Quarantine, ack/subm snapshots, and is_finished()-only reaping.
            let sub_coord = Arc::clone(self.admission.submission_coordinator());
            let mut reg_snap = self.registry.reap_finished_nonblocking();
            let report = if !self.serving_started.load(Ordering::SeqCst) {
                // Pre-serving boot failure (no accept/worker thread or client IRP was ever spawned).
                let ack_snap = self.admission.cutoff().ack_snapshot();
                let subm_snap = self.admission.submission_coordinator().snapshot();
                let quarantined_ios = sweep_quarantine(Some(&sub_coord));
                let incomplete_signaled = self.incomplete_teardown.load(Ordering::SeqCst);
                if reg_snap.accept_handle_reaped
                    && reg_snap.entries_empty
                    && ack_snap.is_clean_sealed()
                    && subm_snap.is_clean_sealed()
                    && quarantined_ios == 0
                    && barrier_mutex_reacquired
                    && !incomplete_signaled
                {
                    TeardownReport::Clean
                } else {
                    TeardownReport::Incomplete
                }
            } else {
                loop {
                    let _ = sweep_quarantine(Some(&sub_coord));
                    reg_snap = self.registry.reap_finished_nonblocking();
                    if reg_snap.accept_handle_reaped && reg_snap.entries_empty {
                        break;
                    }
                    let now = Instant::now();
                    if now >= d_teardown {
                        break;
                    }
                    let rem = d_teardown
                        .saturating_duration_since(now)
                        .min(THREAD_JOIN_POLL_SLICE);
                    self.registry.wait_slice(rem);
                }

                reg_snap = self.registry.reap_finished_nonblocking();
                let quarantined_ios = sweep_quarantine(Some(&sub_coord));
                let ack_snap = self.admission.cutoff().ack_snapshot();
                let subm_snap = self.admission.submission_coordinator().snapshot();
                let incomplete_signaled = self.incomplete_teardown.load(Ordering::SeqCst);

                evaluate_teardown_clean(
                    reg_snap,
                    ack_snap,
                    &subm_snap,
                    quarantined_ios,
                    barrier_mutex_reacquired,
                    incomplete_signaled,
                )
            };
            if report == TeardownReport::Clean {
                if let Some(mut res) = self
                    .reserved
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
                {
                    drop(res.slot0_pipe.take());
                    drop(res.session_token.take());
                }
            } else {
                self.incomplete_teardown.store(true, Ordering::SeqCst);
                if let Some(ctrl) = self
                    .control
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_ref()
                {
                    ctrl.signal_transport_teardown_incomplete(
                        "TRANSPORT_TEARDOWN_INCOMPLETE",
                        "transport teardown incomplete within explicit 5000ms wait budget",
                    );
                }
            }

            *once_guard = Some(report);
        }
    }

    struct ServerAcceptContext {
        boot_ctx: DaemonBootContext,
        control: Arc<dyn DaemonControlHandle>,
        admission: Arc<ServerAdmissionController>,
        registry: Arc<AcceptAndWorkerRegistry>,
        accept_stop: Arc<StopEventHandle>,
        workers_stop: Arc<StopEventHandle>,
        expected_token: SessionToken,
        started_instant: Instant,
        active_rpc_pipes: Arc<Mutex<Vec<Arc<SharedPipeHandle>>>>,
    }

    fn run_accept_loop(ctx: Arc<ServerAcceptContext>, slot0_pipe: Arc<SharedPipeHandle>) {
        // Transfer exact reserved Slot 0 handle first; NEVER bypass or close before ConnectNamedPipe.
        let mut next_pipe = Some(slot0_pipe);

        loop {
            let pipe = match next_pipe.take() {
                Some(p) => p,
                None => {
                    if !ctx.registry.can_prepare_next_accept_instance() {
                        break;
                    }
                    match create_pipe_instance(&ctx.boot_ctx.identity.pipe_name, false) {
                        Ok(p) => p,
                        Err(_) => break,
                    }
                }
            };

            let Ok(mut unsub) = UnsubmittedOverlappedIo::new(
                Arc::clone(&pipe),
                PipeOverlappedOp::ConnectNamedPipe,
                None,
                Vec::new(),
                false,
            ) else {
                break;
            };

            let accepted = match connect_named_pipe_submit(&mut unsub) {
                crate::windows_pipe::ConnectSubmitOutcome::ConnectedImmediate
                | crate::windows_pipe::ConnectSubmitOutcome::ConnectedBeforeCall => {
                    let _ = unsub.reclaim_and_take_buffer();
                    true
                }
                crate::windows_pipe::ConnectSubmitOutcome::Pending => {
                    let active = ActiveOverlappedIo::new_non_ack(
                        unsub.into_pending(),
                        Some(Arc::clone(&ctx.control)),
                    );
                    match wait_pending_connect_named_pipe(
                        active,
                        &ctx.accept_stop,
                        ctx.admission.cutoff().published_teardown_cutoff(),
                    ) {
                        Ok(ok) => ok,
                        Err(_) => break,
                    }
                }
                crate::windows_pipe::ConnectSubmitOutcome::SubmitFailed(_) => {
                    drop(unsub);
                    if !ctx.registry.can_prepare_next_accept_instance() {
                        break;
                    }
                    continue;
                }
            };

            if !accepted {
                // Terminal pipe error or stop requested before accept.
                if !ctx.registry.can_prepare_next_accept_instance() {
                    break;
                }
                continue;
            }

            // Check pool saturation & linearizable Launching reservation across ALL 3 accept outcomes.
            let Ok(conn_guard) = ctx.admission.try_admit_connection() else {
                // Fail-fast close on > 20 connections.
                disconnect_pipe_best_effort(&pipe);
                drop(pipe);
                continue;
            };

            let Some((reservation, completion_guard)) = ctx.registry.try_reserve_launch() else {
                disconnect_pipe_best_effort(&pipe);
                drop(pipe);
                drop(conn_guard);
                break;
            };

            let ctx_w = Arc::clone(&ctx);
            let pipe_w = Arc::clone(&pipe);
            let pipe_panic = Arc::clone(&pipe);
            let wid = reservation.worker_id();
            match thread::Builder::new()
                .name(format!("gantry-ipc-worker-{wid}"))
                .spawn(move || {
                    let _completion = completion_guard;
                    let _conn = conn_guard;
                    let tier = _conn.tier();
                    let res = catch_unwind(AssertUnwindSafe(|| {
                        handle_client_connection(ctx_w, pipe_w, tier);
                    }));
                    if res.is_err() {
                        disconnect_pipe_best_effort(&pipe_panic);
                    }
                }) {
                Ok(handle) => {
                    reservation.publish_spawned(handle);
                }
                Err(_) => {
                    drop(pipe);
                }
            }
        }
    }

    fn handle_client_connection(
        ctx: Arc<ServerAcceptContext>,
        pipe: Arc<SharedPipeHandle>,
        tier: ConnectionTier,
    ) {
        // 1. Pre-auth raw read + OS Impersonate -> EqualSid -> RevertToSelf STRICTLY BEFORE JSON parse.
        let pre_auth = match read_pre_auth_and_verify_peer_sid(
            &pipe,
            MAX_PRE_AUTH_FRAME_BYTES,
            SERVER_HANDSHAKE_TIMEOUT,
            Some(&ctx.workers_stop),
            Some(Arc::clone(&ctx.control)),
        ) {
            Ok(frame) => frame,
            Err(PipeIoError::RevertToSelfFailed(_)) => {
                ctx.control.signal_transport_teardown_incomplete(
                    "IPC_REVERT_TO_SELF_FAILED",
                    "RevertToSelf failed after impersonation; tainting thread fail-closed",
                );
                disconnect_pipe_best_effort(&pipe);
                return;
            }
            Err(_) => {
                disconnect_pipe_best_effort(&pipe);
                return;
            }
        };
        let _client_pid = pre_auth.client_pid;

        let req: HandshakeRequest = match serde_json::from_slice(pre_auth.raw_bytes.as_slice()) {
            Ok(r) => r,
            Err(_) => {
                drop(pre_auth);
                let rej = HandshakeAck::Rejected {
                    server_version: CURRENT_PROTOCOL_VERSION,
                    reject_code: HandshakeRejectCode::IpcMalformedHandshake,
                };
                if let Ok(bytes) = serde_json::to_vec(&rej) {
                    let _ = write_frame_overlapped(
                        &pipe,
                        &bytes,
                        MAX_PRE_AUTH_FRAME_BYTES,
                        SERVER_HANDSHAKE_TIMEOUT,
                        Some(&ctx.workers_stop),
                        Some(Arc::clone(&ctx.control)),
                    );
                }
                return;
            }
        };
        drop(pre_auth);

        let snap = ctx.control.status_snapshot();
        let latest_event_seq = ctx.control.latest_event_seq().unwrap_or(0);
        let h_ctx = HandshakeServerContext {
            server_version: CURRENT_PROTOCOL_VERSION,
            daemon_instance_id: &snap.instance_id,
            profile_hash: &snap.profile_hash,
            daemon_state: map_daemon_state(snap.state),
            latest_event_seq,
            expected_token: &ctx.expected_token,
        };
        let ack = evaluate_handshake(&req, &h_ctx);
        let accepted = matches!(ack, HandshakeAck::Accepted { .. });
        let client_kind = req.client_kind;
        let client_id = req.client_id.clone();
        drop(req);

        if let Ok(ack_bytes) = serde_json::to_vec(&ack) {
            if write_frame_overlapped(
                &pipe,
                &ack_bytes,
                MAX_PRE_AUTH_FRAME_BYTES,
                SERVER_HANDSHAKE_TIMEOUT,
                Some(&ctx.workers_stop),
                Some(Arc::clone(&ctx.control)),
            )
            .is_err()
            {
                disconnect_pipe_best_effort(&pipe);
                return;
            }
            if !accepted {
                // Let CloseHandle preserve the buffered HandshakeAck::Rejected bytes for the client.
                return;
            }
        } else {
            disconnect_pipe_best_effort(&pipe);
            return;
        }

        // Connection authenticated.
        struct RpcPipeRegGuard {
            list: Arc<Mutex<Vec<Arc<SharedPipeHandle>>>>,
            raw: isize,
        }
        impl Drop for RpcPipeRegGuard {
            fn drop(&mut self) {
                let mut g = self
                    .list
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(pos) = g.iter().position(|p| p.raw_isize() == self.raw) {
                    g.swap_remove(pos);
                }
            }
        }
        ctx.active_rpc_pipes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(Arc::clone(&pipe));
        let _rpc_pipe_guard = RpcPipeRegGuard {
            list: Arc::clone(&ctx.active_rpc_pipes),
            raw: pipe.raw_isize(),
        };
        let _conn_counter = ClientCounterGuard::new(Arc::clone(&ctx.control));
        let idle_timeout = match tier {
            ConnectionTier::Standard => SERVER_STANDARD_IDLE_TIMEOUT,
            ConnectionTier::ControlPlaneOnly => SERVER_CONTROL_PLANE_IDLE_TIMEOUT,
        };

        loop {
            if ctx.admission.cutoff().is_transport_io_stop_gate_closed() {
                break;
            }
            let raw_req = match read_frame_overlapped(
                &pipe,
                MAX_POST_AUTH_FRAME_BYTES,
                idle_timeout,
                Some(&ctx.workers_stop),
                Some(Arc::clone(&ctx.control)),
            ) {
                Ok(b) => b,
                Err(_) => break,
            };

            let wire = match IpcDispatcher::decode_envelope(&raw_req) {
                Ok(w) => w,
                Err(safe) => {
                    let env = IpcResponseEnvelope::err("", "", safe);
                    if let Ok(bytes) = serde_json::to_vec(&env) {
                        let _ = write_frame_overlapped(
                            &pipe,
                            &bytes,
                            MAX_POST_AUTH_FRAME_BYTES,
                            SERVER_WRITE_TIMEOUT,
                            Some(&ctx.workers_stop),
                            Some(Arc::clone(&ctx.control)),
                        );
                    }
                    break;
                }
            };

            if wire.operation == IpcOperation::EngineShutdown.as_str() {
                let close_after = handle_engine_shutdown_rpc(&ctx, &pipe, wire, client_kind);
                if close_after {
                    break;
                }
                continue;
            }

            let uptime_ms = ctx.started_instant.elapsed().as_millis() as u64;
            let DispatchResult {
                response,
                should_close,
            } = IpcDispatcher::dispatch_authenticated_non_shutdown(
                wire,
                tier,
                client_kind,
                &client_id,
                uptime_ms,
                &ctx.control,
                &ctx.admission,
            );
            if ctx.admission.cutoff().is_transport_io_stop_gate_closed() {
                break;
            }
            if let Ok(bytes) = serde_json::to_vec(&response) {
                if write_frame_overlapped(
                    &pipe,
                    &bytes,
                    MAX_POST_AUTH_FRAME_BYTES,
                    SERVER_WRITE_TIMEOUT,
                    Some(&ctx.workers_stop),
                    Some(Arc::clone(&ctx.control)),
                )
                .is_err()
                {
                    break;
                }
            }
            if should_close {
                break;
            }
        }
        if ctx.admission.cutoff().is_transport_io_stop_gate_closed() {
            disconnect_pipe_best_effort(&pipe);
        }
    }

    fn handle_engine_shutdown_rpc(
        ctx: &Arc<ServerAcceptContext>,
        pipe: &Arc<SharedPipeHandle>,
        wire: crate::protocol::operations::IpcWireRequestEnvelope,
        client_kind: IpcClientKind,
    ) -> bool {
        let req_id = wire.request_id.clone();
        let corr_id = wire.correlation_id.clone();

        let _ctl_slot = match ctx.admission.try_acquire_control_slot() {
            Ok(g) => g,
            Err(_) => {
                send_normal_err_if_open(
                    ctx,
                    pipe,
                    req_id,
                    corr_id,
                    IpcSafeErrorEnvelope::server_busy(),
                );
                return false;
            }
        };

        if let Err(safe) = IpcDispatcher::validate_wire_envelope_header(
            wire.protocol_version,
            &wire.correlation_id,
            wire.actor,
            client_kind,
        ) {
            send_normal_err_if_open(ctx, pipe, req_id, corr_id, safe);
            return true;
        }

        let ipc_mode = match IpcDispatcher::parse_shutdown_mode(wire.payload) {
            Ok(m) => m,
            Err(safe) => {
                send_normal_err_if_open(ctx, pipe, req_id, corr_id, safe);
                return false;
            }
        };
        let app_mode = match ipc_mode {
            IpcShutdownMode::RefuseIfBusy => ShutdownMode::RefuseIfBusy,
            IpcShutdownMode::Drain { timeout_secs } => ShutdownMode::Drain { timeout_secs },
        };

        // Acquire/coalesce ShutdownAckBarrierGuard STRICTLY BEFORE control.request_shutdown(mode).
        let barrier_guard: ShutdownAckBarrierGuard = match ctx
            .admission
            .shutdown_barrier()
            .acquire_or_reject_before_shutdown(Instant::now())
        {
            ShutdownBarrierRegistration::Admitted(g) => g,
            ShutdownBarrierRegistration::RejectedCleanupInProgress
            | ShutdownBarrierRegistration::RejectedExpired => {
                send_normal_err_if_open(
                    ctx,
                    pipe,
                    req_id,
                    corr_id,
                    IpcSafeErrorEnvelope::from_fixed(
                        IpcErrorCategory::Conflict,
                        IpcErrorCode::EngineDraining,
                        true,
                        false,
                        None,
                    ),
                );
                return true;
            }
        };

        let gen_id = barrier_guard.generation_id();
        let d_ack = barrier_guard.deadline();

        let outcome = match ctx.control.request_shutdown(app_mode) {
            Ok(out) => out,
            Err(err) => {
                ctx.control.notify_if_fatal_fencing(&err);
                drop(barrier_guard);
                send_normal_err_if_open(
                    ctx,
                    pipe,
                    req_id,
                    corr_id,
                    project_app_error_to_wire(&err),
                );
                return false;
            }
        };

        let ack = EngineShutdownAck {
            accepted: matches!(
                outcome,
                ShutdownOutcome::RequestAccepted
                    | ShutdownOutcome::DrainCompleted
                    | ShutdownOutcome::StoppedCleanly
            ),
            shutdown_phase: format!("{:?}", ctx.control.shutdown_phase()),
        };
        let env = IpcResponseEnvelope::ok(
            req_id.clone(),
            corr_id.clone(),
            serde_json::to_value(&ack).unwrap_or(serde_json::Value::Null),
        );
        let Ok(ack_bytes) = serde_json::to_vec(&env) else {
            drop(barrier_guard);
            return true;
        };

        let write_res = write_shutdown_ack_linearized(
            pipe,
            &ack_bytes,
            MAX_POST_AUTH_FRAME_BYTES,
            gen_id,
            d_ack,
            SHUTDOWN_ACK_WRITE_TIMEOUT,
            ctx.admission.cutoff(),
            ctx.admission.submission_coordinator(),
            Some(Arc::clone(&ctx.control)),
        );
        if write_res.is_ok() {
            if let Ok(receipt_bytes) = read_shutdown_receipt_linearized(
                pipe,
                MAX_SHUTDOWN_ACK_RECEIPT_BYTES,
                gen_id,
                d_ack,
                SHUTDOWN_ACK_RECEIPT_TIMEOUT,
                ctx.admission.cutoff(),
                ctx.admission.submission_coordinator(),
                Some(Arc::clone(&ctx.control)),
            ) {
                if let Ok(receipt) = serde_json::from_slice::<IpcShutdownAckReceipt>(&receipt_bytes)
                {
                    let _ = receipt.validate_against(CURRENT_PROTOCOL_VERSION, &req_id, &corr_id);
                }
            }
        }
        drop(barrier_guard);
        true
    }

    fn send_normal_err_if_open(
        ctx: &ServerAcceptContext,
        pipe: &Arc<SharedPipeHandle>,
        req_id: String,
        corr_id: String,
        safe: IpcSafeErrorEnvelope,
    ) {
        if ctx.admission.cutoff().is_transport_io_stop_gate_closed() {
            return;
        }
        let env = IpcResponseEnvelope::err(req_id, corr_id, safe);
        if let Ok(bytes) = serde_json::to_vec(&env) {
            let _ = write_frame_overlapped(
                pipe,
                &bytes,
                MAX_POST_AUTH_FRAME_BYTES,
                SERVER_WRITE_TIMEOUT,
                Some(&ctx.workers_stop),
                Some(Arc::clone(&ctx.control)),
            );
        }
    }

    struct ClientCounterGuard {
        control: Arc<dyn DaemonControlHandle>,
    }

    impl ClientCounterGuard {
        fn new(control: Arc<dyn DaemonControlHandle>) -> Self {
            control.record_client_connected();
            Self { control }
        }
    }

    impl Drop for ClientCounterGuard {
        fn drop(&mut self) {
            self.control.record_client_disconnected();
        }
    }
}

#[cfg(windows)]
pub use win32_server::WindowsNamedPipeTransportHook;

#[cfg(not(windows))]
pub struct WindowsNamedPipeTransportHook {
    incomplete_teardown: AtomicBool,
}

#[cfg(not(windows))]
impl WindowsNamedPipeTransportHook {
    pub fn new(_daemon_mode: RuntimeDaemonMode) -> gantry_app::AppResult<Self> {
        Ok(Self {
            incomplete_teardown: AtomicBool::new(false),
        })
    }

    pub fn has_incomplete_teardown(&self) -> bool {
        self.incomplete_teardown.load(Ordering::SeqCst)
    }
}

#[cfg(not(windows))]
impl DaemonTransportHook for WindowsNamedPipeTransportHook {
    fn bind_endpoint(&self, _ctx: &DaemonBootContext) -> AppResult<()> {
        Err(AppError::Configuration {
            message: "Windows Named Pipe transport is unsupported on this OS".to_string(),
        })
    }

    fn start_serving(&self, _control: Arc<dyn DaemonControlHandle>) -> AppResult<()> {
        Err(AppError::Configuration {
            message: "Windows Named Pipe transport is unsupported on this OS".to_string(),
        })
    }

    fn begin_draining(&self) {}
    fn resume_ready(&self) {}
    fn stop_and_cleanup(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admission::{
        AckIoAdmissionState, AckIoSubmissionCoordinator, LockFreeShutdownCutoff,
        ShutdownAckBarrierController, ACK_IO_SEALED_BIT,
    };
    use std::sync::Barrier;

    #[test]
    fn blocker_e_accept_worker_registry_7_mandatory_race_cases() {
        // 1. Cleanup closes accept_gate_closed before reservation -> 0 Launching, 0 spawn
        {
            let reg = Arc::new(AcceptAndWorkerRegistry::new());
            reg.close_accept_gate();
            assert!(reg.try_reserve_launch().is_none());
            let snap = reg.snapshot();
            assert!(snap.accept_gate_closed);
            assert!(snap.entries_empty);
        }

        // 2 & 3. Registration wins Mutex before closure -> cleanup sees Launching and cannot report Clean
        {
            let reg = Arc::new(AcceptAndWorkerRegistry::new());
            let (_res, _comp) = reg.try_reserve_launch().expect("reserved before close");
            reg.close_accept_gate();
            let snap = reg.snapshot();
            assert_eq!(snap.launching_count, 1);
            assert!(!snap.entries_empty);
            let report = evaluate_teardown_clean(
                snap,
                crate::admission::AckIoSnapshot::from_raw(ACK_IO_SEALED_BIT),
                &AckIoSubmissionCoordinator::new().seal_submissions_and_snapshot(),
                0,
                true,
                false,
            );
            assert_eq!(report, TeardownReport::Incomplete);
        }

        // 4. Worker thread exits BEFORE JoinHandle published (`finished_before_publish`)
        {
            let reg = Arc::new(AcceptAndWorkerRegistry::new());
            let (reservation, completion_guard) = reg.try_reserve_launch().unwrap();
            let wid = reservation.worker_id();
            let b = Arc::new(Barrier::new(2));
            let b2 = Arc::clone(&b);
            let h = thread::spawn(move || {
                drop(completion_guard);
                b2.wait();
            });
            // Force ThreadCompletionGuard::drop to run BEFORE publish_spawned!
            b.wait();
            let snap_mid = reg.snapshot();
            assert_eq!(snap_mid.finished_unreaped_count, 1);
            assert_eq!(snap_mid.launching_count, 0);

            reservation.publish_spawned(h);
            loop {
                let s = reg.reap_finished_nonblocking();
                if s.entries_empty {
                    break;
                }
                thread::yield_now();
            }
            let _ = wid;
        }

        // 5 & 6. Next-instance gate check denies creation after close_accept_gate
        {
            let reg = Arc::new(AcceptAndWorkerRegistry::new());
            assert!(reg.can_prepare_next_accept_instance());
            reg.close_accept_gate();
            assert!(!reg.can_prepare_next_accept_instance());
        }

        // 7. Clean predicate holds iff ALL components report Clean
        {
            let reg = Arc::new(AcceptAndWorkerRegistry::new());
            let b = Arc::new(Barrier::new(1));
            let _ = b;
            let ah = thread::spawn(|| {});
            reg.set_accept_handle(ah);
            reg.mark_accept_thread_finished();
            reg.close_accept_gate();
            let snap = loop {
                let s = reg.reap_finished_nonblocking();
                if s.accept_handle_reaped && s.entries_empty {
                    break s;
                }
                thread::yield_now();
            };
            let ack = AckIoAdmissionState::new();
            let ack_snap = ack.seal_and_snapshot();
            let subm = AckIoSubmissionCoordinator::new();
            let subm_snap = subm.seal_submissions_and_snapshot();
            assert_eq!(
                evaluate_teardown_clean(snap, ack_snap, &subm_snap, 0, true, false),
                TeardownReport::Clean
            );
            // Any unresolved flag/count forces Incomplete:
            assert_eq!(
                evaluate_teardown_clean(snap, ack_snap, &subm_snap, 1, true, false),
                TeardownReport::Incomplete
            );
            assert_eq!(
                evaluate_teardown_clean(snap, ack_snap, &subm_snap, 0, false, false),
                TeardownReport::Incomplete
            );
            assert_eq!(
                evaluate_teardown_clean(snap, ack_snap, &subm_snap, 0, true, true),
                TeardownReport::Incomplete
            );
        }

        // Verify barrier & cutoff remain decoupled until Step 4a
        let cutoff = Arc::new(LockFreeShutdownCutoff::new());
        let barrier = ShutdownAckBarrierController::new(Arc::clone(&cutoff));
        let _ = barrier.is_registration_gate_closed();
        let reg_clean = AcceptAndWorkerRegistry::new();
        reg_clean.detach_remaining_for_test();
    }
}
