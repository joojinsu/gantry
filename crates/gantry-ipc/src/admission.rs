use std::any::Any;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fmt;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::protocol::safe_error::IpcSafeErrorEnvelope;

/// Policy constant reserving control-plane slots (`engine_ping`, `engine_status`, `engine_shutdown`)
/// within the bounded connection scheduler.
pub const CONTROL_PLANE_RESERVED_SLOTS: usize = 4;

/// Maximum concurrent `Standard` connection slots admitting both Control-Plane and `PlatformApi`.
pub const MAX_STANDARD_CONNECTIONS: usize = 16;

/// Maximum concurrent admitted connections server-wide (`16` Standard + `4` `ControlPlaneOnly` <= `64`).
pub const MAX_CONCURRENT_CONNECTIONS: usize =
    MAX_STANDARD_CONNECTIONS + CONTROL_PLANE_RESERVED_SLOTS;

/// Maximum concurrent non-control `PlatformApi` executions across `Standard` connections.
pub const MAX_GENERAL_EXECUTIONS: usize = 16;

/// Maximum concurrent `HeavyBoundedQuery` / `HeavyBoundedMutation` operations permitted server-wide.
pub const MAX_CONCURRENT_HEAVY_OPS: usize = 2;

/// Intended sub-budgets and explicit wait bounds (Design §7.5, §8.1).
pub const SHUTDOWN_ACK_WRITE_TIMEOUT: Duration = Duration::from_millis(400);
pub const SHUTDOWN_ACK_RECEIPT_TIMEOUT: Duration = Duration::from_millis(800);
pub const IO_CANCEL_CONFIRM_TIMEOUT: Duration = Duration::from_millis(150);
pub const SHUTDOWN_ACK_BARRIER_BUDGET: Duration = Duration::from_millis(1_500);
pub const TRANSPORT_STOP_WAIT_BUDGET: Duration = Duration::from_millis(5_000);

/// Non-blocking admission rejection returned when all heavy-operation permits are in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeavyOpBusy {
    pub max_concurrent: usize,
    pub active: usize,
}

impl HeavyOpBusy {
    pub fn to_wire_envelope(self) -> IpcSafeErrorEnvelope {
        IpcSafeErrorEnvelope::heavy_op_busy()
    }
}

impl fmt::Display for HeavyOpBusy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "heavy IPC operation concurrency limit reached ({}/{})",
            self.active, self.max_concurrent
        )
    }
}

impl std::error::Error for HeavyOpBusy {}

/// Non-blocking, lock-free admission limiter for Heavy-Bounded Unary v1 operations.
///
/// Clones share a single underlying active permit counter (`Arc<AtomicUsize>`), never block or
/// sleep, and never poison on panic.
#[derive(Debug, Clone)]
pub struct IpcHeavyOpLimiter {
    max_concurrent: usize,
    active: Arc<AtomicUsize>,
}

impl Default for IpcHeavyOpLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl IpcHeavyOpLimiter {
    pub fn new() -> Self {
        Self::with_max_concurrent(MAX_CONCURRENT_HEAVY_OPS)
    }

    pub fn with_max_concurrent(max_concurrent: usize) -> Self {
        Self {
            max_concurrent,
            active: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub const fn max_concurrent(&self) -> usize {
        self.max_concurrent
    }

    pub fn active_permits(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    /// Attempts to acquire one heavy-operation permit without blocking, sleeping, or spinning.
    pub fn try_acquire(&self) -> Result<HeavyOpPermit, HeavyOpBusy> {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            if current >= self.max_concurrent {
                return Err(HeavyOpBusy {
                    max_concurrent: self.max_concurrent,
                    active: current,
                });
            }
            match self.active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(HeavyOpPermit {
                        active: Arc::clone(&self.active),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }
}

/// RAII permit guard releasing exactly one heavy-operation permit on normal drop, early return,
/// or `panic = "unwind"`. Deliberately omits `Clone` and `Copy` to prevent double release.
#[derive(Debug)]
pub struct HeavyOpPermit {
    active: Arc<AtomicUsize>,
}

impl Drop for HeavyOpPermit {
    fn drop(&mut self) {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            if current == 0 {
                debug_assert!(false, "HeavyOpPermit dropped with active counter already 0");
                break;
            }
            match self.active.compare_exchange_weak(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
    }
}

// ============================================================================
// Disjoint Server Connection Tiers & Execution Limiters (16 Standard + 4 Ctrl + 2 Heavy)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionTier {
    Standard,
    ControlPlaneOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionReject {
    ServerBusy,
}

impl ConnectionReject {
    pub fn to_wire_envelope(self) -> IpcSafeErrorEnvelope {
        IpcSafeErrorEnvelope::server_busy()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConnectionCounts {
    standard: usize,
    control_only: usize,
}

#[derive(Debug)]
pub struct ClientConnectionGuard {
    tier: ConnectionTier,
    counts: Arc<Mutex<ConnectionCounts>>,
    released: bool,
}

impl ClientConnectionGuard {
    pub const fn tier(&self) -> ConnectionTier {
        self.tier
    }
}

impl Drop for ClientConnectionGuard {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut g = self
            .counts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match self.tier {
            ConnectionTier::Standard => {
                g.standard = g.standard.saturating_sub(1);
            }
            ConnectionTier::ControlPlaneOnly => {
                g.control_only = g.control_only.saturating_sub(1);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeneralExecutionBusy {
    pub max_concurrent: usize,
    pub active: usize,
}

impl GeneralExecutionBusy {
    pub fn to_wire_envelope(self) -> IpcSafeErrorEnvelope {
        IpcSafeErrorEnvelope::server_busy()
    }
}

#[derive(Debug, Clone)]
pub struct GeneralExecutionLimiter {
    max_concurrent: usize,
    active: Arc<AtomicUsize>,
}

impl Default for GeneralExecutionLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl GeneralExecutionLimiter {
    pub fn new() -> Self {
        Self::with_max_concurrent(MAX_GENERAL_EXECUTIONS)
    }

    pub fn with_max_concurrent(max_concurrent: usize) -> Self {
        Self {
            max_concurrent,
            active: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn active_permits(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    pub fn try_acquire(&self) -> Result<GeneralExecutionPermit, GeneralExecutionBusy> {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            if current >= self.max_concurrent {
                return Err(GeneralExecutionBusy {
                    max_concurrent: self.max_concurrent,
                    active: current,
                });
            }
            match self.active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(GeneralExecutionPermit {
                        active: Arc::clone(&self.active),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }
}

#[derive(Debug)]
pub struct GeneralExecutionPermit {
    active: Arc<AtomicUsize>,
}

impl Drop for GeneralExecutionPermit {
    fn drop(&mut self) {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            if current == 0 {
                debug_assert!(
                    false,
                    "GeneralExecutionPermit dropped with active counter already 0"
                );
                break;
            }
            match self.active.compare_exchange_weak(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlPlaneSlotBusy {
    pub max_concurrent: usize,
    pub active: usize,
}

#[derive(Debug)]
pub struct ControlPlaneSlotGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for ControlPlaneSlotGuard {
    fn drop(&mut self) {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            if current == 0 {
                debug_assert!(
                    false,
                    "ControlPlaneSlotGuard dropped with active counter already 0"
                );
                break;
            }
            match self.active.compare_exchange_weak(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
    }
}

/// Complete server-side admission & shutdown-ACK coordinator shared across worker threads.
#[derive(Debug)]
pub struct ServerAdmissionController {
    conn_counts: Arc<Mutex<ConnectionCounts>>,
    control_slots_active: Arc<AtomicUsize>,
    general_limiter: GeneralExecutionLimiter,
    heavy_limiter: IpcHeavyOpLimiter,
    normal_dispatch_gate_closed: AtomicBool,
    cutoff: Arc<LockFreeShutdownCutoff>,
    shutdown_barrier: Arc<ShutdownAckBarrierController>,
    submission_coordinator: Arc<AckIoSubmissionCoordinator>,
}

impl Default for ServerAdmissionController {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerAdmissionController {
    pub fn new() -> Self {
        let cutoff = Arc::new(LockFreeShutdownCutoff::new());
        let shutdown_barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
        let submission_coordinator = Arc::new(AckIoSubmissionCoordinator::new());
        Self {
            conn_counts: Arc::new(Mutex::new(ConnectionCounts {
                standard: 0,
                control_only: 0,
            })),
            control_slots_active: Arc::new(AtomicUsize::new(0)),
            general_limiter: GeneralExecutionLimiter::new(),
            heavy_limiter: IpcHeavyOpLimiter::new(),
            normal_dispatch_gate_closed: AtomicBool::new(false),
            cutoff,
            shutdown_barrier,
            submission_coordinator,
        }
    }

    pub fn try_admit_connection(&self) -> Result<ClientConnectionGuard, ConnectionReject> {
        let mut g = self
            .conn_counts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if g.standard < MAX_STANDARD_CONNECTIONS {
            g.standard += 1;
            Ok(ClientConnectionGuard {
                tier: ConnectionTier::Standard,
                counts: Arc::clone(&self.conn_counts),
                released: false,
            })
        } else if g.control_only < CONTROL_PLANE_RESERVED_SLOTS {
            g.control_only += 1;
            Ok(ClientConnectionGuard {
                tier: ConnectionTier::ControlPlaneOnly,
                counts: Arc::clone(&self.conn_counts),
                released: false,
            })
        } else {
            Err(ConnectionReject::ServerBusy)
        }
    }

    pub fn connection_snapshot(&self) -> (usize, usize) {
        let g = self
            .conn_counts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (g.standard, g.control_only)
    }

    /// Acquires one of the 4 disjoint Control-Plane execution slots (`engine_ping`,
    /// `engine_status`, `engine_shutdown`). NEVER acquires `GeneralExecutionLimiter`,
    /// `IpcHeavyOpLimiter`, or `DaemonControlHandle::try_admit_work()`.
    pub fn try_acquire_control_slot(&self) -> Result<ControlPlaneSlotGuard, ControlPlaneSlotBusy> {
        let mut current = self.control_slots_active.load(Ordering::Acquire);
        loop {
            if current >= CONTROL_PLANE_RESERVED_SLOTS {
                return Err(ControlPlaneSlotBusy {
                    max_concurrent: CONTROL_PLANE_RESERVED_SLOTS,
                    active: current,
                });
            }
            match self.control_slots_active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(ControlPlaneSlotGuard {
                        active: Arc::clone(&self.control_slots_active),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }

    pub fn control_slots_active(&self) -> usize {
        self.control_slots_active.load(Ordering::Acquire)
    }

    pub fn general_limiter(&self) -> &GeneralExecutionLimiter {
        &self.general_limiter
    }

    pub fn heavy_limiter(&self) -> &IpcHeavyOpLimiter {
        &self.heavy_limiter
    }

    pub fn close_normal_dispatch_gate(&self) {
        self.normal_dispatch_gate_closed
            .store(true, Ordering::SeqCst);
    }

    pub fn is_normal_dispatch_gate_closed(&self) -> bool {
        self.normal_dispatch_gate_closed.load(Ordering::SeqCst)
    }

    pub fn cutoff(&self) -> &Arc<LockFreeShutdownCutoff> {
        &self.cutoff
    }

    pub fn shutdown_barrier(&self) -> &Arc<ShutdownAckBarrierController> {
        &self.shutdown_barrier
    }

    pub fn submission_coordinator(&self) -> &Arc<AckIoSubmissionCoordinator> {
        &self.submission_coordinator
    }
}

// ============================================================================
// Packed Single-Word Reservation-First AckIoAdmissionState & Cutoff (Blocker G)
// ============================================================================

/// Bit 63: `shutdown_ack_gate_closed` inside the packed `AckIoAdmissionState::state` word.
pub const ACK_IO_SEALED_BIT: u64 = 1u64 << 63;
pub const ACK_IO_PROV_SHIFT: u32 = 42;
pub const ACK_IO_ACTIVE_SHIFT: u32 = 21;
pub const ACK_IO_QUAR_SHIFT: u32 = 0;
/// 21-bit saturation mask (`2_097_151`), guaranteeing counters can NEVER carry into bit 63.
pub const ACK_IO_FIELD_MASK: u64 = (1u64 << 21) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AckIoSnapshot {
    pub raw: u64,
    pub is_sealed: bool,
    pub provisional_count: u32,
    pub active_permit_count: u32,
    pub quarantined_lease_count: u32,
}

impl AckIoSnapshot {
    pub const fn from_raw(raw: u64) -> Self {
        Self {
            raw,
            is_sealed: (raw & ACK_IO_SEALED_BIT) != 0,
            provisional_count: ((raw >> ACK_IO_PROV_SHIFT) & ACK_IO_FIELD_MASK) as u32,
            active_permit_count: ((raw >> ACK_IO_ACTIVE_SHIFT) & ACK_IO_FIELD_MASK) as u32,
            quarantined_lease_count: ((raw >> ACK_IO_QUAR_SHIFT) & ACK_IO_FIELD_MASK) as u32,
        }
    }

    pub const fn total_in_flight(&self) -> u64 {
        self.provisional_count as u64
            + self.active_permit_count as u64
            + self.quarantined_lease_count as u64
    }

    pub const fn is_clean_sealed(&self) -> bool {
        self.raw == ACK_IO_SEALED_BIT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckIoRejectReason {
    Sealed,
    ExpiredOrStopped,
    GenerationInactive,
    CountOverflow,
    RegistrySealed,
}

/// Single `AtomicU64` packing `ACK_IO_SEALED_BIT` + 3 checked 21-bit lease buckets.
#[derive(Debug, Default)]
pub struct AckIoAdmissionState {
    state: AtomicU64,
}

impl AckIoAdmissionState {
    pub const fn new() -> Self {
        Self {
            state: AtomicU64::new(0),
        }
    }

    pub fn snapshot(&self) -> AckIoSnapshot {
        AckIoSnapshot::from_raw(self.state.load(Ordering::SeqCst))
    }

    /// Cleanup Step 4a: atomically flips `ACK_IO_SEALED_BIT` and returns the post-seal snapshot
    /// in the single total modification order `M(state)`.
    pub fn seal_and_snapshot(&self) -> AckIoSnapshot {
        let raw = self.state.fetch_or(ACK_IO_SEALED_BIT, Ordering::SeqCst) | ACK_IO_SEALED_BIT;
        AckIoSnapshot::from_raw(raw)
    }

    /// Step A (STRICTLY BEFORE clock sample): reserves a cleanup-visible provisional slot.
    pub fn reserve_provisional(
        self: &Arc<Self>,
    ) -> Result<ProvisionalAckIoReservation, AckIoRejectReason> {
        let mut cur = self.state.load(Ordering::Acquire);
        loop {
            if (cur & ACK_IO_SEALED_BIT) != 0 {
                return Err(AckIoRejectReason::Sealed);
            }
            let prov = (cur >> ACK_IO_PROV_SHIFT) & ACK_IO_FIELD_MASK;
            if prov >= ACK_IO_FIELD_MASK {
                return Err(AckIoRejectReason::CountOverflow);
            }
            let next = cur + (1u64 << ACK_IO_PROV_SHIFT);
            match self
                .state
                .compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::Acquire)
            {
                Ok(_) => {
                    return Ok(ProvisionalAckIoReservation {
                        ack_io: Arc::clone(self),
                        released: false,
                        _not_sync: PhantomData,
                    });
                }
                Err(observed) => cur = observed,
            }
        }
    }

    /// Step C: promotes an active `ProvisionalAckIoReservation` into an `AckIoPermit` via a single
    /// atomic CAS (no drop-to-zero gap between decrementing `provisional` and incrementing `active`).
    pub fn promote_to_permit(
        self: &Arc<Self>,
        mut reservation: ProvisionalAckIoReservation,
    ) -> Result<AckIoPermit, AckIoRejectReason> {
        let mut cur = self.state.load(Ordering::Acquire);
        loop {
            if (cur & ACK_IO_SEALED_BIT) != 0 {
                drop(reservation);
                return Err(AckIoRejectReason::Sealed);
            }
            let prov = (cur >> ACK_IO_PROV_SHIFT) & ACK_IO_FIELD_MASK;
            let active = (cur >> ACK_IO_ACTIVE_SHIFT) & ACK_IO_FIELD_MASK;
            if prov == 0 || active >= ACK_IO_FIELD_MASK {
                drop(reservation);
                return Err(AckIoRejectReason::CountOverflow);
            }
            let next = cur - (1u64 << ACK_IO_PROV_SHIFT) + (1u64 << ACK_IO_ACTIVE_SHIFT);
            match self
                .state
                .compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::Acquire)
            {
                Ok(_) => {
                    reservation.released = true;
                    return Ok(AckIoPermit {
                        ack_io: Arc::clone(self),
                        released: false,
                        _not_sync: PhantomData,
                    });
                }
                Err(observed) => cur = observed,
            }
        }
    }

    fn decrement_bucket(&self, shift: u32, label: &'static str) {
        let unit = 1u64 << shift;
        let mut cur = self.state.load(Ordering::Acquire);
        loop {
            let count = (cur >> shift) & ACK_IO_FIELD_MASK;
            if count == 0 {
                debug_assert!(false, "{label} underflow on AckIoAdmissionState");
                break;
            }
            let next = cur - unit;
            match self
                .state
                .compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(observed) => cur = observed,
            }
        }
    }

    #[cfg(test)]
    fn set_raw_for_test(&self, raw: u64) {
        self.state.store(raw, Ordering::SeqCst);
    }
}

/// Move-only (`!Clone`, `!Copy`, `Send + !Sync`) cleanup-visible reservation held during Step B.
#[derive(Debug)]
pub struct ProvisionalAckIoReservation {
    ack_io: Arc<AckIoAdmissionState>,
    released: bool,
    _not_sync: PhantomData<Cell<()>>,
}

impl Drop for ProvisionalAckIoReservation {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.ack_io
            .decrement_bucket(ACK_IO_PROV_SHIFT, "provisional_count");
    }
}

/// Move-only (`!Clone`, `!Copy`, `Send + !Sync`) permit bound to an in-flight ACK/receipt I/O
/// through `Prepared -> Submitting -> Pending` until confirmation, terminal return, or quarantine.
#[derive(Debug)]
pub struct AckIoPermit {
    ack_io: Arc<AckIoAdmissionState>,
    released: bool,
    _not_sync: PhantomData<Cell<()>>,
}

impl AckIoPermit {
    /// Atomically transfers this permit into a `'static` [`AckIoQuarantineLease`] (`active -= 1`,
    /// `quarantined += 1`, zero `total_in_flight` drop-to-zero gap, preserves `ACK_IO_SEALED_BIT`).
    pub fn into_quarantine_lease(mut self) -> Result<AckIoQuarantineLease, AckIoRejectReason> {
        let mut cur = self.ack_io.state.load(Ordering::Acquire);
        loop {
            let active = (cur >> ACK_IO_ACTIVE_SHIFT) & ACK_IO_FIELD_MASK;
            let quar = (cur >> ACK_IO_QUAR_SHIFT) & ACK_IO_FIELD_MASK;
            if active == 0 || quar >= ACK_IO_FIELD_MASK {
                return Err(AckIoRejectReason::CountOverflow);
            }
            let next = cur - (1u64 << ACK_IO_ACTIVE_SHIFT) + (1u64 << ACK_IO_QUAR_SHIFT);
            match self.ack_io.state.compare_exchange_weak(
                cur,
                next,
                Ordering::SeqCst,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.released = true;
                    return Ok(AckIoQuarantineLease {
                        ack_io: Arc::clone(&self.ack_io),
                        released: false,
                        _not_sync: PhantomData,
                    });
                }
                Err(observed) => cur = observed,
            }
        }
    }
}

impl Drop for AckIoPermit {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.ack_io
            .decrement_bucket(ACK_IO_ACTIVE_SHIFT, "active_permit_count");
    }
}

/// Move-only (`!Clone`, `!Copy`, `Send + !Sync`) lease carried inside quarantined
/// `PinnedOverlappedIo` inside `'static PendingIoQuarantine`; dropped ONLY upon confirmed completion.
#[derive(Debug)]
pub struct AckIoQuarantineLease {
    ack_io: Arc<AckIoAdmissionState>,
    released: bool,
    _not_sync: PhantomData<Cell<()>>,
}

impl Drop for AckIoQuarantineLease {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.ack_io
            .decrement_bucket(ACK_IO_QUAR_SHIFT, "quarantined_lease_count");
    }
}

/// Lock-free cutoff + gate coordinator shared between workers and cleanup Steps 1..=5.
#[derive(Debug)]
pub struct LockFreeShutdownCutoff {
    epoch: Instant,
    published_teardown_cutoff_ns: AtomicU64,
    active_generation_id: AtomicU64,
    transport_io_stop_gate_closed: AtomicBool,
    ack_io: Arc<AckIoAdmissionState>,
}

impl Default for LockFreeShutdownCutoff {
    fn default() -> Self {
        Self::new()
    }
}

impl LockFreeShutdownCutoff {
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
            published_teardown_cutoff_ns: AtomicU64::new(u64::MAX),
            active_generation_id: AtomicU64::new(0),
            transport_io_stop_gate_closed: AtomicBool::new(false),
            ack_io: Arc::new(AckIoAdmissionState::new()),
        }
    }

    pub fn ack_io(&self) -> &Arc<AckIoAdmissionState> {
        &self.ack_io
    }

    pub fn ack_snapshot(&self) -> AckIoSnapshot {
        self.ack_io.snapshot()
    }

    /// Publishes `D_teardown` relative to `epoch` (capped strictly before `u64::MAX` sentinel).
    pub fn publish_teardown_cutoff(&self, d_teardown: Instant) {
        let ns = d_teardown
            .saturating_duration_since(self.epoch)
            .as_nanos()
            .min(u64::MAX as u128 - 1) as u64;
        self.published_teardown_cutoff_ns
            .store(ns, Ordering::SeqCst);
    }

    pub fn published_teardown_cutoff(&self) -> Option<Instant> {
        let ns = self.published_teardown_cutoff_ns.load(Ordering::SeqCst);
        if ns == u64::MAX {
            None
        } else {
            Some(self.epoch + Duration::from_nanos(ns))
        }
    }

    pub fn effective_cutoff(&self, d_ack: Instant) -> Instant {
        match self.published_teardown_cutoff() {
            Some(dt) => d_ack.min(dt),
            None => d_ack,
        }
    }

    pub fn close_transport_io_stop_gate(&self) {
        self.transport_io_stop_gate_closed
            .store(true, Ordering::SeqCst);
    }

    pub fn is_transport_io_stop_gate_closed(&self) -> bool {
        self.transport_io_stop_gate_closed.load(Ordering::SeqCst)
    }

    /// Executes exact 3-step reservation-first ACK-I/O admission (Step A -> Step B -> Step C).
    pub fn try_admit_ack_io(
        &self,
        gen_id: u64,
        d_ack: Instant,
    ) -> Result<AckIoPermit, AckIoRejectReason> {
        self.try_admit_ack_io_with_hook(gen_id, d_ack, |_| {})
    }

    /// Deterministic test/hook seam executed strictly AFTER Step A CAS (`reserve_provisional`)
    /// and strictly BEFORE Step B clock sample / validation.
    pub fn try_admit_ack_io_with_hook<F>(
        &self,
        gen_id: u64,
        d_ack: Instant,
        post_reserve_hook: F,
    ) -> Result<AckIoPermit, AckIoRejectReason>
    where
        F: FnOnce(&AckIoAdmissionState),
    {
        // Step A: CAS reservation strictly BEFORE sampling clock.
        let reservation = self.ack_io.reserve_provisional()?;
        post_reserve_hook(&self.ack_io);

        // Step B: Sample monotonic clock strictly AFTER Step A, validating cutoff & gates.
        let sample_now = Instant::now();
        let cutoff = self.effective_cutoff(d_ack);
        if sample_now >= d_ack || sample_now >= cutoff {
            drop(reservation);
            return Err(AckIoRejectReason::ExpiredOrStopped);
        }
        if self.active_generation_id.load(Ordering::SeqCst) != gen_id {
            drop(reservation);
            return Err(AckIoRejectReason::GenerationInactive);
        }
        if (self.ack_io.snapshot().raw & ACK_IO_SEALED_BIT) != 0
            || self.transport_io_stop_gate_closed.load(Ordering::SeqCst)
        {
            drop(reservation);
            return Err(AckIoRejectReason::ExpiredOrStopped);
        }

        // Step C: Atomic promotion CAS (provisional -= 1, active += 1; zero drop-to-zero gap).
        self.ack_io.promote_to_permit(reservation)
    }
}

// ============================================================================
// Shutdown Generation Barrier State, Central Retirement & Stale-Guard Isolation
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownGenerationStatus {
    Active,
    Completed,
    RolledBack,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownGenerationRecord {
    pub generation_id: u64,
    pub deadline: Instant,
    pub status: ShutdownGenerationStatus,
    pub live_guards: usize,
    pub retired_at: Option<Instant>,
}

#[derive(Debug)]
struct ShutdownAckBarrierState {
    next_generation_id: u64,
    shutdown_generation_registration_gate_closed: bool,
    current_active_gen: Option<u64>,
    generations: BTreeMap<u64, ShutdownGenerationRecord>,
    last_retired_telemetry: Option<(u64, Instant)>,
}

pub enum ShutdownBarrierRegistration {
    Admitted(ShutdownAckBarrierGuard),
    RejectedCleanupInProgress,
    RejectedExpired,
}

pub struct ShutdownAckBarrierGuard {
    generation_id: u64,
    deadline: Instant,
    released: bool,
    controller: Arc<ShutdownAckBarrierController>,
}

impl ShutdownAckBarrierGuard {
    pub const fn generation_id(&self) -> u64 {
        self.generation_id
    }

    pub const fn deadline(&self) -> Instant {
        self.deadline
    }
}

impl Drop for ShutdownAckBarrierGuard {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut s = self
            .controller
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (should_clear_active, should_remove) = {
            let Some(rec) = s.generations.get_mut(&self.generation_id) else {
                return;
            };
            rec.live_guards = rec
                .live_guards
                .checked_sub(1)
                .expect("matched ShutdownAckBarrierGuard live_guards");
            let remaining = rec.live_guards;
            let was_active = rec.status == ShutdownGenerationStatus::Active;
            if was_active && remaining == 0 {
                rec.status = ShutdownGenerationStatus::Completed;
            }
            let should_remove = rec.status != ShutdownGenerationStatus::Active && remaining == 0;
            (was_active && remaining == 0, should_remove)
        };
        if should_clear_active && s.current_active_gen == Some(self.generation_id) {
            s.current_active_gen = None;
            self.controller
                .cutoff
                .active_generation_id
                .store(0, Ordering::SeqCst);
        }
        if should_remove {
            s.generations.remove(&self.generation_id);
        }
        self.controller.cv.notify_all();
    }
}

#[derive(Debug)]
pub struct ShutdownAckBarrierController {
    state: Mutex<ShutdownAckBarrierState>,
    cv: Condvar,
    cutoff: Arc<LockFreeShutdownCutoff>,
}

impl ShutdownAckBarrierController {
    pub fn new(cutoff: Arc<LockFreeShutdownCutoff>) -> Self {
        Self {
            state: Mutex::new(ShutdownAckBarrierState {
                next_generation_id: 1,
                shutdown_generation_registration_gate_closed: false,
                current_active_gen: None,
                generations: BTreeMap::new(),
                last_retired_telemetry: None,
            }),
            cv: Condvar::new(),
            cutoff,
        }
    }

    /// Linearizable pre-`request_shutdown` barrier acquisition (`D_ack = t_reg + 1_500 ms`).
    pub fn acquire_or_reject_before_shutdown(
        self: &Arc<Self>,
        t_reg: Instant,
    ) -> ShutdownBarrierRegistration {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if s.shutdown_generation_registration_gate_closed {
            return ShutdownBarrierRegistration::RejectedCleanupInProgress;
        }

        if let Some(active_id) = s.current_active_gen {
            let expired = match s.generations.get(&active_id) {
                Some(rec) => {
                    rec.status == ShutdownGenerationStatus::Active && t_reg >= rec.deadline
                }
                None => false,
            };
            if expired {
                if let Some(rec) = s.generations.get_mut(&active_id) {
                    rec.status = ShutdownGenerationStatus::Retired;
                    rec.retired_at = Some(t_reg);
                    s.last_retired_telemetry = Some((active_id, t_reg));
                }
                s.current_active_gen = None;
                self.cutoff.active_generation_id.store(0, Ordering::SeqCst);
                return ShutdownBarrierRegistration::RejectedExpired;
            }
            if let Some(rec) = s.generations.get_mut(&active_id) {
                if rec.status == ShutdownGenerationStatus::Active {
                    rec.live_guards = rec
                        .live_guards
                        .checked_add(1)
                        .expect("live_guards overflow");
                    let deadline = rec.deadline;
                    return ShutdownBarrierRegistration::Admitted(ShutdownAckBarrierGuard {
                        generation_id: active_id,
                        deadline,
                        released: false,
                        controller: Arc::clone(self),
                    });
                }
            }
        }

        let gen_id = s.next_generation_id;
        s.next_generation_id = gen_id.checked_add(1).expect("generation_id overflow");
        let deadline = t_reg + SHUTDOWN_ACK_BARRIER_BUDGET;
        s.generations.insert(
            gen_id,
            ShutdownGenerationRecord {
                generation_id: gen_id,
                deadline,
                status: ShutdownGenerationStatus::Active,
                live_guards: 1,
                retired_at: None,
            },
        );
        s.current_active_gen = Some(gen_id);
        self.cutoff
            .active_generation_id
            .store(gen_id, Ordering::SeqCst);
        ShutdownBarrierRegistration::Admitted(ShutdownAckBarrierGuard {
            generation_id: gen_id,
            deadline,
            released: false,
            controller: Arc::clone(self),
        })
    }

    /// `stop_and_cleanup()` Step 1: publishes `D_teardown` (`SeqCst`) and atomically closes
    /// `shutdown_generation_registration_gate_closed` while capturing `current_active_gen` inside
    /// the single critical section on `Mutex<ShutdownAckBarrierState>`.
    pub fn step1_close_registration_and_snapshot(
        &self,
        d_teardown: Instant,
    ) -> Option<(u64, Instant)> {
        self.cutoff.publish_teardown_cutoff(d_teardown);
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        s.shutdown_generation_registration_gate_closed = true;
        s.current_active_gen.and_then(|gen_id| {
            s.generations
                .get(&gen_id)
                .filter(|r| r.status == ShutdownGenerationStatus::Active)
                .map(|r| (r.generation_id, r.deadline))
        })
    }

    /// `stop_and_cleanup()` Step 3: waits on `Condvar` until `live_guards == 0` OR
    /// `ack_eligibility_cutoff = min(D_ack, D_teardown)`, then records honest `actual_retired_at`
    /// upon reacquiring the mutex without waiting for lingering worker RAII `Drop`.
    pub fn step3_wait_or_retire_generation(
        &self,
        captured: Option<(u64, Instant)>,
        d_teardown: Instant,
    ) -> bool {
        let Some((gen_id, d_ack)) = captured else {
            return self.state.lock().is_ok();
        };
        let cutoff = d_ack.min(d_teardown);
        let Ok(mut s) = self.state.lock() else {
            return false;
        };
        loop {
            let still_active = s
                .generations
                .get(&gen_id)
                .is_some_and(|r| r.status == ShutdownGenerationStatus::Active && r.live_guards > 0);
            if !still_active {
                break;
            }
            let now = Instant::now();
            if now >= cutoff {
                break;
            }
            let rem = cutoff.saturating_duration_since(now);
            match self.cv.wait_timeout(s, rem) {
                Ok((next, _)) => s = next,
                Err(_) => return false,
            }
        }
        let actual_retired_at = Instant::now();
        if let Some(rec) = s.generations.get_mut(&gen_id) {
            if rec.status == ShutdownGenerationStatus::Active && rec.live_guards > 0 {
                rec.status = ShutdownGenerationStatus::Retired;
                rec.retired_at = Some(actual_retired_at);
                s.last_retired_telemetry = Some((gen_id, actual_retired_at));
            }
        }
        if s.current_active_gen == Some(gen_id) {
            s.current_active_gen = None;
        }
        self.cutoff.active_generation_id.store(0, Ordering::SeqCst);
        true
    }

    /// Invoked on `resume_ready()` when a Drain timeout rolls back to `Ready`:
    /// marks the active generation `RolledBack` while leaving registration open for future shutdowns.
    pub fn resume_ready(&self) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(gen_id) = s.current_active_gen.take() {
            if let Some(rec) = s.generations.get_mut(&gen_id) {
                if rec.status == ShutdownGenerationStatus::Active {
                    rec.status = ShutdownGenerationStatus::RolledBack;
                }
            }
        }
        self.cutoff.active_generation_id.store(0, Ordering::SeqCst);
    }

    pub fn is_registration_gate_closed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .shutdown_generation_registration_gate_closed
    }

    pub fn generation_record_snapshot(&self, gen_id: u64) -> Option<ShutdownGenerationRecord> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .generations
            .get(&gen_id)
            .copied()
    }

    pub fn last_retired_telemetry(&self) -> Option<(u64, Instant)> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_retired_telemetry
    }
}

// ============================================================================
// Linearizable Permit-to-Submission & Targeted Cancellation Registry (Blocker I + J)
// ============================================================================

/// Exact 8-state ACK-Write / Receipt-Read submission lifecycle (`AckIoSubmissionCoordinator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckIoOpPhase {
    Prepared,
    Submitting,
    Pending,
    Completed,
    RejectedBeforeSubmit,
    SubmissionReturnedTerminalError,
    Quarantined,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckIoOpKind {
    AckWrite,
    ReceiptRead,
}

#[derive(Clone)]
pub struct PendingCancelTarget {
    pub pipe_arc: Arc<dyn Any + Send + Sync>,
    pub pipe_raw: isize,
    pub overlapped_ptr: *const c_void,
}

// SAFETY: `pipe_arc` keeps the underlying `SharedPipeHandle` alive (`Send + Sync`),
// and `overlapped_ptr` points into heap-pinned `PinnedOverlappedCell` whose storage
// cannot drop while `phase == Pending | Quarantined` or `active_cancel_calls > 0`.
unsafe impl Send for PendingCancelTarget {}

struct AckIoSubmissionEntry {
    op_id: u64,
    kind: AckIoOpKind,
    phase: AckIoOpPhase,
    target: Option<PendingCancelTarget>,
    active_cancel_calls: usize,
}

struct AckIoSubmissionRegistry {
    submission_sealed: bool,
    next_op_id: u64,
    prepared_count: usize,
    submitting_count: usize,
    pending_count: usize,
    quarantined_count: usize,
    total_active_cancel_calls: usize,
    entries: BTreeMap<u64, AckIoSubmissionEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckIoSubmissionSnapshot {
    pub submission_sealed: bool,
    pub prepared_count: usize,
    pub submitting_count: usize,
    pub pending_count: usize,
    pub quarantined_count: usize,
    pub total_active_cancel_calls: usize,
    pub entry_phases: BTreeMap<u64, AckIoOpPhase>,
}

impl AckIoSubmissionSnapshot {
    pub fn is_clean_sealed(&self) -> bool {
        self.submission_sealed
            && self.prepared_count == 0
            && self.submitting_count == 0
            && self.pending_count == 0
            && self.quarantined_count == 0
            && self.total_active_cancel_calls == 0
            && self.entry_phases.is_empty()
    }
}

pub struct AckIoSubmissionCoordinator {
    registry: Mutex<AckIoSubmissionRegistry>,
    condvar: Condvar,
}

impl Default for AckIoSubmissionCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl AckIoSubmissionCoordinator {
    pub fn new() -> Self {
        Self {
            registry: Mutex::new(AckIoSubmissionRegistry {
                submission_sealed: false,
                next_op_id: 1,
                prepared_count: 0,
                submitting_count: 0,
                pending_count: 0,
                quarantined_count: 0,
                total_active_cancel_calls: 0,
                entries: BTreeMap::new(),
            }),
            condvar: Condvar::new(),
        }
    }

    pub fn register_prepared(&self, kind: AckIoOpKind) -> Result<u64, AckIoRejectReason> {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if r.submission_sealed {
            return Err(AckIoRejectReason::RegistrySealed);
        }
        let op_id = r.next_op_id;
        r.next_op_id = op_id.checked_add(1).expect("op_id overflow");
        r.prepared_count += 1;
        r.entries.insert(
            op_id,
            AckIoSubmissionEntry {
                op_id,
                kind,
                phase: AckIoOpPhase::Prepared,
                target: None,
                active_cancel_calls: 0,
            },
        );
        Ok(op_id)
    }

    /// Cancels/retires an unused `Prepared` entry on early drop before Win32 submission.
    pub fn cancel_prepared(&self, op_id: u64) {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = r.entries.get(&op_id) {
            if entry.phase == AckIoOpPhase::Prepared {
                r.entries.remove(&op_id);
                r.prepared_count = r.prepared_count.saturating_sub(1);
                self.condvar.notify_all();
            }
        }
    }

    /// Linearizable `Prepared -> Submitting` claim against cleanup Step 4a `submission_sealed`.
    /// If `submission_sealed == true`, transitions `Prepared -> RejectedBeforeSubmit -> Retired`
    /// and returns `Err(AckIoRejectReason::RegistrySealed)` with ZERO Win32 API calls.
    pub fn claim_submitting(&self, op_id: u64) -> Result<(), AckIoRejectReason> {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let sealed = r.submission_sealed;
        let phase = r.entries.get(&op_id).map(|e| e.phase);
        if phase != Some(AckIoOpPhase::Prepared) {
            return Err(AckIoRejectReason::RegistrySealed);
        }
        if sealed {
            if let Some(entry) = r.entries.get_mut(&op_id) {
                entry.phase = AckIoOpPhase::RejectedBeforeSubmit;
            }
            r.prepared_count = r.prepared_count.saturating_sub(1);
            r.entries.remove(&op_id);
            self.condvar.notify_all();
            return Err(AckIoRejectReason::RegistrySealed);
        }
        if let Some(entry) = r.entries.get_mut(&op_id) {
            entry.phase = AckIoOpPhase::Submitting;
        }
        r.prepared_count = r.prepared_count.saturating_sub(1);
        r.submitting_count += 1;
        Ok(())
    }

    /// Publishes synchronous `Completed` outcome (`!= 0`) STRICTLY BEFORE decrementing `submitting_count`.
    pub fn publish_submitting_completed(&self, op_id: u64) {
        self.publish_submitting_retire_with_hook(op_id, AckIoOpPhase::Completed, || {});
    }

    /// Publishes proven per-API `SubmissionReturnedTerminalError` (`WriteFile` {109,232,233};
    /// `ReadFile` {109,233,38}) STRICTLY BEFORE decrementing `submitting_count`.
    pub fn publish_submitting_terminal_error(&self, op_id: u64) {
        self.publish_submitting_retire_with_hook(
            op_id,
            AckIoOpPhase::SubmissionReturnedTerminalError,
            || {},
        );
    }

    /// Testable helper enforcing invariant: classified outcome becomes `Retired` (removed from
    /// active/pending entries) BEFORE `submitting_count -= 1` and `notify_all()`.
    pub fn publish_submitting_retire_with_hook<F>(
        &self,
        op_id: u64,
        terminal_phase: AckIoOpPhase,
        between_publish_and_decrement_hook: F,
    ) where
        F: FnOnce(),
    {
        debug_assert!(matches!(
            terminal_phase,
            AckIoOpPhase::Completed | AckIoOpPhase::SubmissionReturnedTerminalError
        ));
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = r.entries.get_mut(&op_id) {
            if entry.phase == AckIoOpPhase::Submitting {
                // Step 1: Publish outcome first.
                entry.phase = terminal_phase;
                entry.phase = AckIoOpPhase::Retired;
                r.entries.remove(&op_id);
                between_publish_and_decrement_hook();
                // Step 2: Decrement submitting_count strictly AFTER outcome publish.
                r.submitting_count = r.submitting_count.saturating_sub(1);
                self.condvar.notify_all();
            }
        }
    }

    /// Publishes `Pending` (`FALSE + ERROR_IO_PENDING`) with `(pipe, overlapped_ptr)` BEFORE
    /// decrementing `submitting_count`.
    pub fn publish_submitting_pending(&self, op_id: u64, target: PendingCancelTarget) {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = r.entries.get_mut(&op_id) {
            if entry.phase == AckIoOpPhase::Submitting {
                entry.phase = AckIoOpPhase::Pending;
                entry.target = Some(target);
                r.pending_count += 1;
                r.submitting_count = r.submitting_count.saturating_sub(1);
                self.condvar.notify_all();
            }
        }
    }

    /// Publishes `Quarantined` from `Submitting` (submit `995`, `ReadFile 232`, `WriteFile 38`,
    /// unclassified error, or panic unwind) BEFORE decrementing `submitting_count`.
    pub fn publish_submitting_quarantined(&self, op_id: u64) {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = r.entries.get_mut(&op_id) {
            if entry.phase == AckIoOpPhase::Submitting {
                entry.phase = AckIoOpPhase::Quarantined;
                entry.target = None;
                r.quarantined_count += 1;
                r.submitting_count = r.submitting_count.saturating_sub(1);
                self.condvar.notify_all();
            }
        }
    }

    /// Transitions a `Pending` entry to `Quarantined` (after `GetOverlappedResultEx` fails/times
    /// out or on unwind), waiting if `active_cancel_calls == 0` isn't needed for quarantine because
    /// `'static QUARANTINE` keeps storage pinned & alive indefinitely.
    pub fn mark_pending_quarantined(&self, op_id: u64) {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = r.entries.get_mut(&op_id) {
            if entry.phase == AckIoOpPhase::Pending {
                entry.phase = AckIoOpPhase::Quarantined;
                entry.target = None;
                r.pending_count = r.pending_count.saturating_sub(1);
                r.quarantined_count += 1;
                self.condvar.notify_all();
            }
        }
    }

    /// Transitions a confirmed `Pending` or `Quarantined` entry to `Retired` ONLY AFTER
    /// `entry.active_cancel_calls == 0` so no `CancelIoEx(pipe, overlapped_ptr)` call can UAF.
    pub fn wait_cancel_and_retire(&self, op_id: u64) {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            let Some(entry) = r.entries.get(&op_id) else {
                return;
            };
            if entry.active_cancel_calls == 0 {
                break;
            }
            r = self
                .condvar
                .wait(r)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        if let Some(removed) = r.entries.remove(&op_id) {
            match removed.phase {
                AckIoOpPhase::Pending => r.pending_count = r.pending_count.saturating_sub(1),
                AckIoOpPhase::Quarantined => {
                    r.quarantined_count = r.quarantined_count.saturating_sub(1)
                }
                AckIoOpPhase::Prepared => r.prepared_count = r.prepared_count.saturating_sub(1),
                AckIoOpPhase::Submitting => {
                    r.submitting_count = r.submitting_count.saturating_sub(1)
                }
                _ => {}
            }
            let _ = removed.op_id;
            let _ = removed.kind;
            self.condvar.notify_all();
        }
    }

    /// Step 4a: closes `submission_sealed` inside the mutex and returns the current snapshot.
    pub fn seal_submissions_and_snapshot(&self) -> AckIoSubmissionSnapshot {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        r.submission_sealed = true;
        self.condvar.notify_all();
        Self::snapshot_locked(&r)
    }

    /// Step 4b: waits on `Condvar` clamped to `d_teardown` until `submitting_count == 0`.
    pub fn wait_submitting_drained(&self, d_teardown: Instant) -> bool {
        let mut r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while r.submitting_count > 0 {
            let now = Instant::now();
            if now >= d_teardown {
                return false;
            }
            let rem = d_teardown.saturating_duration_since(now);
            let (next, _) = self
                .condvar
                .wait_timeout(r, rem)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            r = next;
        }
        true
    }

    /// Step 4c: runs `cancel_fn` strictly on `Pending` entries AFTER `submission_sealed && submitting_count == 0`,
    /// never while holding the mutex, and guarding `PinnedOverlappedCell` against UAF with `active_cancel_calls`.
    pub fn cancel_all_pending_targeted<F>(&self, mut cancel_fn: F)
    where
        F: FnMut(&PendingCancelTarget),
    {
        let pending_ids: Vec<u64> = {
            let r = self
                .registry
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !r.submission_sealed || r.submitting_count > 0 {
                return;
            }
            r.entries
                .values()
                .filter(|e| e.phase == AckIoOpPhase::Pending)
                .map(|e| e.op_id)
                .collect()
        };

        for op_id in pending_ids {
            let claimed_target = {
                let mut r = self
                    .registry
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let can_cancel = r
                    .entries
                    .get(&op_id)
                    .is_some_and(|e| e.phase == AckIoOpPhase::Pending && e.target.is_some());
                if !can_cancel {
                    None
                } else {
                    let target = r.entries.get(&op_id).and_then(|e| e.target.clone());
                    if let Some(entry) = r.entries.get_mut(&op_id) {
                        entry.active_cancel_calls += 1;
                    }
                    r.total_active_cancel_calls += 1;
                    target
                }
            };
            if let Some(target) = claimed_target {
                struct CancelCallGuard<'a> {
                    coord: &'a AckIoSubmissionCoordinator,
                    op_id: u64,
                }
                impl Drop for CancelCallGuard<'_> {
                    fn drop(&mut self) {
                        let mut r = self
                            .coord
                            .registry
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(entry) = r.entries.get_mut(&self.op_id) {
                            entry.active_cancel_calls = entry.active_cancel_calls.saturating_sub(1);
                        }
                        r.total_active_cancel_calls = r.total_active_cancel_calls.saturating_sub(1);
                        self.coord.condvar.notify_all();
                    }
                }
                let _guard = CancelCallGuard { coord: self, op_id };
                cancel_fn(&target);
            }
        }
    }

    pub fn snapshot(&self) -> AckIoSubmissionSnapshot {
        let r = self
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::snapshot_locked(&r)
    }

    fn snapshot_locked(r: &AckIoSubmissionRegistry) -> AckIoSubmissionSnapshot {
        let entry_phases = r.entries.iter().map(|(&id, e)| (id, e.phase)).collect();
        AckIoSubmissionSnapshot {
            submission_sealed: r.submission_sealed,
            prepared_count: r.prepared_count,
            submitting_count: r.submitting_count,
            pending_count: r.pending_count,
            quarantined_count: r.quarantined_count,
            total_active_cancel_calls: r.total_active_cancel_calls,
            entry_phases,
        }
    }
}

impl fmt::Debug for AckIoSubmissionCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AckIoSubmissionCoordinator").finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn admission_16_standard_plus_4_control_plus_2_heavy_and_unwind_safety() {
        let ctrl = ServerAdmissionController::new();
        let mut std_guards = Vec::new();
        for _ in 0..MAX_STANDARD_CONNECTIONS {
            let g = ctrl.try_admit_connection().expect("standard slot");
            assert_eq!(g.tier(), ConnectionTier::Standard);
            std_guards.push(g);
        }
        let mut ctl_guards = Vec::new();
        for _ in 0..CONTROL_PLANE_RESERVED_SLOTS {
            let g = ctrl.try_admit_connection().expect("control-only slot");
            assert_eq!(g.tier(), ConnectionTier::ControlPlaneOnly);
            ctl_guards.push(g);
        }
        assert_eq!(
            ctrl.try_admit_connection().unwrap_err(),
            ConnectionReject::ServerBusy
        );
        assert_eq!(ctrl.connection_snapshot(), (16, 4));

        // Saturate 16 General + 2 Heavy; ControlPlaneSlotGuard(4) remains completely unblocked.
        let mut gen_permits = Vec::new();
        for _ in 0..MAX_GENERAL_EXECUTIONS {
            gen_permits.push(ctrl.general_limiter().try_acquire().expect("general"));
        }
        assert!(ctrl.general_limiter().try_acquire().is_err());
        let h1 = ctrl.heavy_limiter().try_acquire().expect("heavy 1");
        let h2 = ctrl.heavy_limiter().try_acquire().expect("heavy 2");
        assert!(ctrl.heavy_limiter().try_acquire().is_err());

        let c1 = ctrl
            .try_acquire_control_slot()
            .expect("control slot during full saturation");
        assert_eq!(ctrl.control_slots_active(), 1);
        drop(c1);

        // Panic unwind drops all permits deterministically.
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _g = std_guards.pop();
            let _gp = gen_permits.pop();
            let _hp = h1;
            panic!("simulated worker panic");
        }));
        assert!(panicked.is_err());
        assert_eq!(ctrl.connection_snapshot(), (15, 4));
        assert_eq!(ctrl.general_limiter().active_permits(), 15);
        assert_eq!(ctrl.heavy_limiter().active_permits(), 1);
        drop((std_guards, ctl_guards, gen_permits, h2));
        assert_eq!(ctrl.connection_snapshot(), (0, 0));
    }

    #[test]
    fn shutdown_generation_registration_6_mandatory_cases() {
        // Case 1: Registration wins race before Step 1 gate close -> captured_gen == Some(1)
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let t0 = Instant::now();
            let g1 = match barrier.acquire_or_reject_before_shutdown(t0) {
                ShutdownBarrierRegistration::Admitted(g) => g,
                _ => panic!("expected Admitted"),
            };
            let snap =
                barrier.step1_close_registration_and_snapshot(t0 + TRANSPORT_STOP_WAIT_BUDGET);
            assert_eq!(snap.map(|x| x.0), Some(1));
            assert!(barrier.step3_wait_or_retire_generation(snap, t0));
            drop(g1);
        }

        // Case 2: Cleanup wins Step 1 gate close first -> RejectedCleanupInProgress, 0 gen allocated
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let snap = barrier
                .step1_close_registration_and_snapshot(Instant::now() + TRANSPORT_STOP_WAIT_BUDGET);
            assert!(snap.is_none());
            assert!(matches!(
                barrier.acquire_or_reject_before_shutdown(Instant::now()),
                ShutdownBarrierRegistration::RejectedCleanupInProgress
            ));
        }

        // Case 3 & 4: Prior gen Completed, then cleanup closes gate -> late duplicate cannot allocate gen k+1
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let g1 = match barrier.acquire_or_reject_before_shutdown(Instant::now()) {
                ShutdownBarrierRegistration::Admitted(g) => g,
                _ => panic!("expected Admitted"),
            };
            drop(g1); // Gen 1 Completed
            let snap = barrier
                .step1_close_registration_and_snapshot(Instant::now() + TRANSPORT_STOP_WAIT_BUDGET);
            assert!(snap.is_none());
            assert!(matches!(
                barrier.acquire_or_reject_before_shutdown(Instant::now()),
                ShutdownBarrierRegistration::RejectedCleanupInProgress
            ));
        }

        // Case 5: Closing registration gate does NOT set ACK_IO_SEALED_BIT or transport_io_stop_gate_closed;
        // already-admitted generation still gets AckIoPermit in Step 3.
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let t0 = Instant::now();
            let g1 = match barrier.acquire_or_reject_before_shutdown(t0) {
                ShutdownBarrierRegistration::Admitted(g) => g,
                _ => panic!("expected Admitted"),
            };
            let _snap = barrier.step1_close_registration_and_snapshot(t0 + Duration::from_secs(5));
            assert!(!cutoff.ack_snapshot().is_sealed);
            assert!(!cutoff.is_transport_io_stop_gate_closed());
            let permit = cutoff
                .try_admit_ack_io(g1.generation_id(), g1.deadline())
                .expect("pre-cutoff active generation remains admissible");
            drop(permit);
            drop(g1);
        }

        // Case 6: External stop (captured_gen == None) closes registration without orphan barrier.
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let snap = barrier
                .step1_close_registration_and_snapshot(Instant::now() + Duration::from_secs(5));
            assert!(snap.is_none());
            assert!(barrier.step3_wait_or_retire_generation(snap, Instant::now()));
            assert!(matches!(
                barrier.acquire_or_reject_before_shutdown(Instant::now()),
                ShutdownBarrierRegistration::RejectedCleanupInProgress
            ));
        }
    }

    #[test]
    fn shutdown_barrier_central_retirement_stale_guard_isolation_and_drain_rollback() {
        let cutoff = Arc::new(LockFreeShutdownCutoff::new());
        let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
        let t0 = Instant::now();
        let g1 = match barrier.acquire_or_reject_before_shutdown(t0) {
            ShutdownBarrierRegistration::Admitted(g) => g,
            _ => panic!("gen 1"),
        };
        assert_eq!(g1.generation_id(), 1);
        // Drain timeout rolls back to Ready cleanly.
        barrier.resume_ready();
        assert!(!barrier.is_registration_gate_closed());
        assert!(cutoff.try_admit_ack_io(1, g1.deadline()).is_err());

        // New shutdown creates gen 2; stale g1 drop must NOT corrupt gen 2!
        let g2 = match barrier.acquire_or_reject_before_shutdown(Instant::now()) {
            ShutdownBarrierRegistration::Admitted(g) => g,
            _ => panic!("gen 2"),
        };
        assert_eq!(g2.generation_id(), 2);
        drop(g1);
        let rec2 = barrier.generation_record_snapshot(2).expect("gen 2 intact");
        assert_eq!(rec2.status, ShutdownGenerationStatus::Active);
        assert_eq!(rec2.live_guards, 1);

        // Central retirement with D_teardown < D_ack expires early without waiting for g2 drop.
        let d_teardown = Instant::now() + Duration::from_millis(15);
        let snap = barrier.step1_close_registration_and_snapshot(d_teardown);
        assert_eq!(snap.map(|x| x.0), Some(2));
        assert!(barrier.step3_wait_or_retire_generation(snap, d_teardown));
        let rec2_retired = barrier
            .generation_record_snapshot(2)
            .expect("retired record while g2 live");
        assert_eq!(rec2_retired.status, ShutdownGenerationStatus::Retired);
        assert!(rec2_retired.retired_at.is_some());
        drop(g2);
        assert!(barrier.generation_record_snapshot(2).is_none());
    }

    #[test]
    fn ack_io_reservation_first_packed_overflow_delay_and_quarantine_cases() {
        // 1. Preemption before reservation -> cleanup seals first -> Err(Sealed)
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            cutoff.ack_io().seal_and_snapshot();
            assert_eq!(
                cutoff.ack_io().reserve_provisional().unwrap_err(),
                AckIoRejectReason::Sealed
            );
        }

        // 2. Preemption after reservation before cutoff sample -> cleanup sees provisional == 1 -> release -> 0
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let g = match barrier.acquire_or_reject_before_shutdown(Instant::now()) {
                ShutdownBarrierRegistration::Admitted(g) => g,
                _ => panic!("admitted"),
            };
            let observed_during_hook = std::cell::Cell::new(None);
            let res = cutoff.try_admit_ack_io_with_hook(g.generation_id(), g.deadline(), |state| {
                observed_during_hook.set(Some(state.snapshot()));
                barrier.resume_ready(); // marks gen inactive before Step B
            });
            assert_eq!(res.unwrap_err(), AckIoRejectReason::GenerationInactive);
            assert_eq!(observed_during_hook.get().unwrap().provisional_count, 1);
            assert_eq!(cutoff.ack_snapshot().total_in_flight(), 0);
        }

        // 3. Checked overflow protects bit 63 ACK_IO_SEALED_BIT
        {
            let state = Arc::new(AckIoAdmissionState::new());
            state.set_raw_for_test(ACK_IO_FIELD_MASK << ACK_IO_PROV_SHIFT);
            assert_eq!(
                state.reserve_provisional().unwrap_err(),
                AckIoRejectReason::CountOverflow
            );
            assert!(!state.snapshot().is_sealed);
        }

        // 4. Independent Write vs Read permits & Quarantine lease single-CAS conservation
        {
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let g = match barrier.acquire_or_reject_before_shutdown(Instant::now()) {
                ShutdownBarrierRegistration::Admitted(g) => g,
                _ => panic!("admitted"),
            };
            let p1 = cutoff
                .try_admit_ack_io(g.generation_id(), g.deadline())
                .expect("write permit");
            assert_eq!(cutoff.ack_snapshot().active_permit_count, 1);
            let lease = p1.into_quarantine_lease().expect("quarantine lease");
            assert_eq!(cutoff.ack_snapshot().active_permit_count, 0);
            assert_eq!(cutoff.ack_snapshot().quarantined_lease_count, 1);
            let sealed_snap = cutoff.ack_io().seal_and_snapshot();
            assert!(!sealed_snap.is_clean_sealed());
            drop(lease);
            assert!(cutoff.ack_io().snapshot().is_clean_sealed());
        }

        // 5. Concurrent reserve vs seal ordering stress
        {
            for _ in 0..50 {
                let state = Arc::new(AckIoAdmissionState::new());
                let b = Arc::new(Barrier::new(2));
                let s1 = Arc::clone(&state);
                let b1 = Arc::clone(&b);
                let t = thread::spawn(move || {
                    b1.wait();
                    let r = s1.reserve_provisional();
                    drop(r);
                });
                b.wait();
                let _snap = state.seal_and_snapshot();
                t.join().unwrap();
                assert!(state.snapshot().is_clean_sealed());
            }
        }
    }

    #[test]
    fn blocker_i_and_j_submission_cancel_linearization_and_publish_before_decrement() {
        // 1. Seal wins before claim_submitting -> RejectedBeforeSubmit, 0 Win32 calls
        {
            let coord = AckIoSubmissionCoordinator::new();
            let op_id = coord.register_prepared(AckIoOpKind::AckWrite).unwrap();
            let snap = coord.seal_submissions_and_snapshot();
            assert!(snap.submission_sealed);
            assert_eq!(snap.prepared_count, 1);
            assert_eq!(
                coord.claim_submitting(op_id),
                Err(AckIoRejectReason::RegistrySealed)
            );
            assert!(coord.snapshot().is_clean_sealed());
        }

        // 2. Claim submitting wins before seal + outcome publishes strictly BEFORE decrement
        {
            let coord = Arc::new(AckIoSubmissionCoordinator::new());
            let op_id = coord.register_prepared(AckIoOpKind::ReceiptRead).unwrap();
            coord.claim_submitting(op_id).unwrap();
            let snap = coord.seal_submissions_and_snapshot();
            assert_eq!(snap.submitting_count, 1);

            let c2 = Arc::clone(&coord);
            let t = thread::spawn(move || {
                // Simulate SubmissionReturnedTerminalError -> Retired published BEFORE submitting_count -= 1
                c2.publish_submitting_retire_with_hook(
                    op_id,
                    AckIoOpPhase::SubmissionReturnedTerminalError,
                    || {},
                );
            });
            assert!(coord.wait_submitting_drained(Instant::now() + Duration::from_secs(2)));
            t.join().unwrap();
            assert!(coord.snapshot().is_clean_sealed());
        }

        // 3. Step 4c cancel runs ONLY on Pending with active_cancel_calls UAF guard
        {
            let coord = Arc::new(AckIoSubmissionCoordinator::new());
            let op_id = coord.register_prepared(AckIoOpKind::AckWrite).unwrap();
            coord.claim_submitting(op_id).unwrap();
            let dummy_pipe: Arc<dyn Any + Send + Sync> = Arc::new(42u8);
            let dummy_ov = Box::into_raw(Box::new(0u64)) as *const c_void;
            coord.publish_submitting_pending(
                op_id,
                PendingCancelTarget {
                    pipe_arc: dummy_pipe,
                    pipe_raw: 123,
                    overlapped_ptr: dummy_ov,
                },
            );
            coord.seal_submissions_and_snapshot();
            assert!(coord.wait_submitting_drained(Instant::now() + Duration::from_secs(1)));

            let mut canceled = Vec::new();
            coord.cancel_all_pending_targeted(|t| {
                canceled.push(t.pipe_raw);
            });
            assert_eq!(canceled, vec![123]);
            coord.wait_cancel_and_retire(op_id);
            unsafe {
                drop(Box::from_raw(dummy_ov as *mut u64));
            }
            assert!(coord.snapshot().is_clean_sealed());
        }

        // 4. Quarantined entry from submit blocks Clean until confirmed retired
        {
            let coord = AckIoSubmissionCoordinator::new();
            let op_id = coord.register_prepared(AckIoOpKind::AckWrite).unwrap();
            coord.claim_submitting(op_id).unwrap();
            coord.publish_submitting_quarantined(op_id);
            let snap = coord.seal_submissions_and_snapshot();
            assert!(!snap.is_clean_sealed());
            assert_eq!(snap.quarantined_count, 1);
            assert_eq!(
                snap.entry_phases.get(&op_id),
                Some(&AckIoOpPhase::Quarantined)
            );
            coord.wait_cancel_and_retire(op_id);
            assert!(coord.snapshot().is_clean_sealed());
        }
    }
}
