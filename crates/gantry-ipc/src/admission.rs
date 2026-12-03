use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::protocol::safe_error::IpcSafeErrorEnvelope;

/// Policy constant reserving control-plane slots (`engine_ping`, `engine_status`, `engine_shutdown`)
/// within the bounded connection scheduler.
///
/// NOTE: Slice 1b defines this strictly as a policy constant; actual runtime worker/connection
/// slot enforcement is implemented in Slice 2 when the Named Pipe server is constructed.
pub const CONTROL_PLANE_RESERVED_SLOTS: usize = 4;

/// Maximum concurrent `HeavyBoundedQuery` / `HeavyBoundedMutation` operations permitted server-wide.
pub const MAX_CONCURRENT_HEAVY_OPS: usize = 2;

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
