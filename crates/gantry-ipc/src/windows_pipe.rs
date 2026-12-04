use std::sync::Arc;

use crate::admission::{AckIoQuarantineLease, LockFreeShutdownCutoff};
use crate::framing::FRAME_HEADER_BYTES;

/// Overlapped Win32 operation kinds classified for submission and completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeOverlappedOp {
    ConnectNamedPipe,
    ReadFile,
    WriteFile,
}

/// Immediate submission classification for Win32 `ConnectNamedPipe`.
///
/// Strictly separates `ERROR_PIPE_CONNECTED` (`535`) as a synchronous pre-call client connection
/// (`ConnectedBeforeCall`) bypassing `GetOverlappedResultEx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectSubmitOutcome {
    ConnectedImmediate,
    ConnectedBeforeCall,
    Pending,
    SubmitFailed(u32),
}

/// Per-API synchronous submission return classification (`WriteFile` vs `ReadFile`, Blocker J).
///
/// `TerminalError(code)` maps strictly to `AckIoOpPhase::SubmissionReturnedTerminalError`, meaning
/// the API returned `FALSE` with a documented terminal non-pending error for that specific API
/// (`WriteFile`: `{109, 232, 233}`; `ReadFile`: `{109, 233, 38}`) with no outstanding overlapped
/// operation — NEVER claiming no kernel IRP was created inside a driver.
/// `ERROR_OPERATION_ABORTED` (`995`) on submission, `ReadFile` `ERROR_NO_DATA` (`232`),
/// `WriteFile` `ERROR_HANDLE_EOF` (`38`), and all unclassified errors fail closed to `QuarantineRequired`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmissionReturnClassification {
    CompletedImmediate,
    Pending,
    TerminalError(u32),
    QuarantineRequired {
        win32_error: u32,
        diagnostic_code: &'static str,
    },
}

pub const WIN32_ERROR_HANDLE_EOF: u32 = 38;
pub const WIN32_ERROR_BROKEN_PIPE: u32 = 109;
pub const WIN32_ERROR_NO_DATA: u32 = 232;
pub const WIN32_ERROR_PIPE_NOT_CONNECTED: u32 = 233;
pub const WIN32_ERROR_WAIT_TIMEOUT: u32 = 258;
pub const WIN32_ERROR_PIPE_CONNECTED: u32 = 535;
pub const WIN32_ERROR_OPERATION_ABORTED: u32 = 995;
pub const WIN32_ERROR_IO_INCOMPLETE: u32 = 996;
pub const WIN32_ERROR_IO_PENDING: u32 = 997;
pub const WIN32_ERROR_NOT_FOUND: u32 = 1168;

pub const fn classify_submission_return(
    op: PipeOverlappedOp,
    res: i32,
    last_err: u32,
) -> SubmissionReturnClassification {
    if res != 0 {
        return SubmissionReturnClassification::CompletedImmediate;
    }
    if last_err == WIN32_ERROR_IO_PENDING {
        return SubmissionReturnClassification::Pending;
    }
    if last_err == WIN32_ERROR_OPERATION_ABORTED {
        return SubmissionReturnClassification::QuarantineRequired {
            win32_error: last_err,
            diagnostic_code: "PENDING_IO_SUBMIT_ABORTED_QUARANTINED",
        };
    }
    match op {
        PipeOverlappedOp::WriteFile => match last_err {
            WIN32_ERROR_BROKEN_PIPE | WIN32_ERROR_NO_DATA | WIN32_ERROR_PIPE_NOT_CONNECTED => {
                SubmissionReturnClassification::TerminalError(last_err)
            }
            _ => SubmissionReturnClassification::QuarantineRequired {
                win32_error: last_err,
                diagnostic_code: "PENDING_IO_SUBMIT_UNCLASSIFIED",
            },
        },
        PipeOverlappedOp::ReadFile => match last_err {
            WIN32_ERROR_BROKEN_PIPE | WIN32_ERROR_PIPE_NOT_CONNECTED | WIN32_ERROR_HANDLE_EOF => {
                SubmissionReturnClassification::TerminalError(last_err)
            }
            _ => SubmissionReturnClassification::QuarantineRequired {
                win32_error: last_err,
                diagnostic_code: "PENDING_IO_SUBMIT_UNCLASSIFIED",
            },
        },
        PipeOverlappedOp::ConnectNamedPipe => SubmissionReturnClassification::QuarantineRequired {
            win32_error: last_err,
            diagnostic_code: "PENDING_IO_SUBMIT_UNCLASSIFIED",
        },
    }
}

/// Conservative completion probe classification applied identically to 0ms and `<= 150 ms`
/// `GetOverlappedResultEx` probes on an already-`Pending` IRP (`ERROR_PIPE_CONNECTED` [535]
/// is intentionally excluded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlappedCompletionOutcome {
    CompletedOk(u32),
    CancelledConfirmed,
    CompletedWhitelistedErr(u32),
    StillPending(u32),
    UnclassifiedErrorQuarantined(u32),
}

pub const fn classify_overlapped_completion(
    op: PipeOverlappedOp,
    res: i32,
    transferred: u32,
    last_err: u32,
) -> OverlappedCompletionOutcome {
    if res != 0 {
        return OverlappedCompletionOutcome::CompletedOk(transferred);
    }
    if last_err == WIN32_ERROR_OPERATION_ABORTED {
        return OverlappedCompletionOutcome::CancelledConfirmed;
    }
    if last_err == WIN32_ERROR_WAIT_TIMEOUT || last_err == WIN32_ERROR_IO_INCOMPLETE {
        return OverlappedCompletionOutcome::StillPending(last_err);
    }
    match op {
        PipeOverlappedOp::ConnectNamedPipe => match last_err {
            WIN32_ERROR_NO_DATA | WIN32_ERROR_BROKEN_PIPE | WIN32_ERROR_PIPE_NOT_CONNECTED => {
                OverlappedCompletionOutcome::CompletedWhitelistedErr(last_err)
            }
            _ => OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(last_err),
        },
        PipeOverlappedOp::ReadFile => match last_err {
            WIN32_ERROR_BROKEN_PIPE
            | WIN32_ERROR_PIPE_NOT_CONNECTED
            | WIN32_ERROR_NO_DATA
            | WIN32_ERROR_HANDLE_EOF => {
                OverlappedCompletionOutcome::CompletedWhitelistedErr(last_err)
            }
            _ => OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(last_err),
        },
        PipeOverlappedOp::WriteFile => match last_err {
            WIN32_ERROR_BROKEN_PIPE | WIN32_ERROR_NO_DATA | WIN32_ERROR_PIPE_NOT_CONNECTED => {
                OverlappedCompletionOutcome::CompletedWhitelistedErr(last_err)
            }
            _ => OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(last_err),
        },
    }
}

/// Zeroizing buffer returned by pre-auth raw frame read strictly prior to JSON parsing.
pub struct ZeroizingPreAuthBytes(Vec<u8>);

impl ZeroizingPreAuthBytes {
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for ZeroizingPreAuthBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ZeroizingPreAuthBytes(<redacted; {} bytes>)",
            self.0.len()
        )
    }
}

impl Drop for ZeroizingPreAuthBytes {
    fn drop(&mut self) {
        crate::token::zeroize_bytes(&mut self.0);
    }
}

#[derive(Debug)]
pub struct VerifiedPreAuthFrame {
    pub raw_bytes: ZeroizingPreAuthBytes,
    pub client_pid: Option<u32>,
}

#[derive(Debug)]
pub enum PipeIoError {
    Timeout,
    Disconnected(u32),
    QuarantinedUnconfirmed {
        win32_error: u32,
        diagnostic_code: &'static str,
    },
    RejectedAdmission,
    MalformedFrameLength(u32),
    FrameTooLarge {
        len: u32,
        max_bytes: usize,
    },
    SecurityRejected(&'static str),
    RevertToSelfFailed(u32),
    OsError(u32),
}

pub fn encode_length_prefixed_frame(
    payload: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, PipeIoError> {
    if payload.is_empty() {
        return Err(PipeIoError::MalformedFrameLength(0));
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| PipeIoError::FrameTooLarge {
        len: u32::MAX,
        max_bytes,
    })?;
    if payload.len() > max_bytes {
        return Err(PipeIoError::FrameTooLarge {
            len: len_u32,
            max_bytes,
        });
    }
    let mut framed = Vec::with_capacity(FRAME_HEADER_BYTES + payload.len());
    framed.extend_from_slice(&len_u32.to_le_bytes());
    framed.extend_from_slice(payload);
    Ok(framed)
}

#[cfg(windows)]
mod win32_pipe {
    use super::*;
    use std::cell::Cell;
    use std::ffi::{c_void, OsStr};
    use std::marker::{PhantomData, PhantomPinned};
    use std::os::windows::ffi::OsStrExt;
    use std::pin::Pin;
    use std::ptr::{addr_of, addr_of_mut, null, null_mut};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use gantry_adapters::CurrentUserSecurityDescriptor;
    use gantry_app::{AppError, AppResult, DaemonControlHandle};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, RevertToSelf, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
        ImpersonateNamedPipeClient, WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
        SetEvent, WaitForMultipleObjects, INFINITE,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResultEx, OVERLAPPED};

    use crate::admission::{
        AckIoOpKind, AckIoPermit, AckIoSubmissionCoordinator, PendingCancelTarget,
        IO_CANCEL_CONFIRM_TIMEOUT,
    };

    const PIPE_BUF_SIZE: u32 = 65_536;
    const PIPE_DEFAULT_TIMEOUT_MS: u32 = 2_000;
    const WAIT_OBJECT_1: u32 = WAIT_OBJECT_0 + 1;

    /// Reference-counted kernel Named Pipe handle; closes ONLY when final `Arc` (including any
    /// `'static PendingIoQuarantine` entries) drops.
    pub struct SharedPipeHandle {
        raw: HANDLE,
    }

    // SAFETY: Win32 pipe handles are kernel objects safe to close after all concurrent/quarantined
    // `Arc<SharedPipeHandle>` owners have dropped.
    unsafe impl Send for SharedPipeHandle {}
    unsafe impl Sync for SharedPipeHandle {}

    impl SharedPipeHandle {
        pub fn raw(&self) -> HANDLE {
            self.raw
        }

        pub fn raw_isize(&self) -> isize {
            self.raw as isize
        }
    }

    impl Drop for SharedPipeHandle {
        fn drop(&mut self) {
            if !self.raw.is_null() && self.raw != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.raw);
                }
            }
        }
    }

    impl std::fmt::Debug for SharedPipeHandle {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SharedPipeHandle")
                .field("raw", &(self.raw as usize))
                .finish()
        }
    }

    /// Exclusively owned Win32 event handle (`Send + !Sync`).
    pub struct HandleGuard {
        raw: HANDLE,
        _not_sync: PhantomData<Cell<()>>,
    }

    // SAFETY: `HandleGuard` is uniquely owned (`!Sync`, `!Clone`, `!Copy`) and closes its kernel
    // handle in `Drop` when moved between threads or into `'static QUARANTINE`.
    unsafe impl Send for HandleGuard {}

    impl HandleGuard {
        pub fn raw(&self) -> HANDLE {
            self.raw
        }

        pub fn into_raw(self) -> HANDLE {
            let h = self.raw;
            std::mem::forget(self);
            h
        }
    }

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.raw.is_null() && self.raw != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.raw);
                }
            }
        }
    }

    /// Manually-signalable stop event handle shared across Accept/Worker threads (`Send + Sync`).
    pub struct StopEventHandle {
        raw: HANDLE,
    }

    // SAFETY: Manual-reset Win32 event handle signalled with `SetEvent` and waited with
    // `WaitForMultipleObjects`; closed only when final `Arc<StopEventHandle>` drops.
    unsafe impl Send for StopEventHandle {}
    unsafe impl Sync for StopEventHandle {}

    impl StopEventHandle {
        pub fn new_manual_reset() -> Result<Self, u32> {
            let h = unsafe { CreateEventW(null(), 1, 0, null()) };
            if h.is_null() {
                return Err(unsafe { GetLastError() });
            }
            Ok(Self { raw: h })
        }

        pub fn signal(&self) {
            unsafe {
                let _ = SetEvent(self.raw);
            }
        }

        pub fn raw(&self) -> HANDLE {
            self.raw
        }
    }

    impl Drop for StopEventHandle {
        fn drop(&mut self) {
            if !self.raw.is_null() && self.raw != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.raw);
                }
            }
        }
    }

    #[repr(transparent)]
    struct PinnedOverlappedCell {
        raw: OVERLAPPED,
        _pin: PhantomPinned,
    }

    /// Exclusive pre-submission owner exposing `*mut OVERLAPPED` ONLY for Win32 submission calls.
    pub struct UnsubmittedOverlappedIo {
        inner: PinnedOverlappedIo,
    }

    /// Post-submission owner (`Pending` / `Quarantined`); exposes ONLY `*const OVERLAPPED` and zero
    /// mutable access to `OVERLAPPED` or `buffer`.
    pub struct PinnedOverlappedIo {
        pipe: Arc<SharedPipeHandle>,
        op: PipeOverlappedOp,
        op_id: Option<u64>,
        overlapped: Pin<Box<PinnedOverlappedCell>>,
        event: HandleGuard,
        buffer: Pin<Box<[u8]>>,
        ack_io_lease: Option<AckIoQuarantineLease>,
        sensitive: bool,
    }

    // SAFETY (Quarantine Ownership, Submission & Cancellation Invariants):
    // 1. `overlapped` (`Pin<Box<PinnedOverlappedCell>>`) and `buffer` (`Pin<Box<[u8]>>`) retain fixed
    //    heap addresses for the entire `Prepared -> Submitting -> Pending -> Quarantined -> Retired` lifetime.
    // 2. Ownership of `overlapped`, `event`, `buffer`, `pipe`, and `ack_io_lease` moves atomically as
    //    one exclusive owner (`Send + !Sync`).
    // 3. No user-mode thread mutates `overlapped` or `buffer` while `Submitting`, `Pending`, or `Quarantined`.
    // 4. Only confirmed completion OR proven per-API `SubmissionReturnedTerminalError` after `active_cancel_calls == 0`
    //    may transition `Retired` and drop/zeroize storage + lease.
    // 5. Unconfirmed/unclassified errors or unwinds in `Submitting`/`Pending` convert `AckIoPermit -> AckIoQuarantineLease`
    //    into `'static QUARANTINE` (`phase = Quarantined`).
    // 6. `QUARANTINE: OnceLock<Mutex<Vec<PinnedOverlappedIo>>>` and `AckIoSubmissionCoordinator` serialize
    //    quarantine transfer and sweep without UAF.
    unsafe impl Send for PinnedOverlappedIo {}

    pub static QUARANTINE: OnceLock<Mutex<Vec<PinnedOverlappedIo>>> = OnceLock::new();

    fn quarantine_vec() -> &'static Mutex<Vec<PinnedOverlappedIo>> {
        QUARANTINE.get_or_init(|| Mutex::new(Vec::new()))
    }

    pub fn push_to_quarantine(io: PinnedOverlappedIo) {
        let mut q = quarantine_vec()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        q.push(io);
    }

    pub fn quarantine_len() -> usize {
        quarantine_vec()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Zero-dependency compile-time trait verification matching Design §8.3 #2.
    const _: () = {
        const fn assert_send<T: Send>() {}
        const fn assert_sync<T: Sync>() {}
        let _ = assert_send::<PinnedOverlappedIo>;
        let _ = assert_send::<PreparedAckIo>;
        let _ = assert_send::<SubmittingOverlappedIo>;
        let _ = assert_sync::<Mutex<Vec<PinnedOverlappedIo>>>;
        let _ = assert_sync::<OnceLock<Mutex<Vec<PinnedOverlappedIo>>>>;
    };

    impl UnsubmittedOverlappedIo {
        pub fn new(
            pipe: Arc<SharedPipeHandle>,
            op: PipeOverlappedOp,
            op_id: Option<u64>,
            buffer: Vec<u8>,
            sensitive: bool,
        ) -> Result<Self, u32> {
            let event_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
            if event_raw.is_null() {
                return Err(unsafe { GetLastError() });
            }
            let event = HandleGuard {
                raw: event_raw,
                _not_sync: PhantomData,
            };
            let mut raw_ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            raw_ov.hEvent = event.raw();
            let cell = Box::pin(PinnedOverlappedCell {
                raw: raw_ov,
                _pin: PhantomPinned,
            });
            let boxed_buf: Box<[u8]> = buffer.into_boxed_slice();
            Ok(Self {
                inner: PinnedOverlappedIo {
                    pipe,
                    op,
                    op_id,
                    overlapped: cell,
                    event,
                    buffer: Pin::new(boxed_buf),
                    ack_io_lease: None,
                    sensitive,
                },
            })
        }

        pub fn as_submit_overlapped_mut_ptr(&mut self) -> *mut OVERLAPPED {
            let cell_ptr: *mut PinnedOverlappedCell =
                unsafe { Pin::get_unchecked_mut(self.inner.overlapped.as_mut()) };
            unsafe { addr_of_mut!((*cell_ptr).raw) }
        }

        pub fn buffer_mut_ptr_and_len(&mut self) -> (*mut u8, u32) {
            let ptr = self.inner.buffer.as_mut_ptr();
            let len = self.inner.buffer.len() as u32;
            (ptr, len)
        }

        pub fn buffer_const_ptr_and_len(&self) -> (*const u8, u32) {
            let ptr = self.inner.buffer.as_ptr();
            let len = self.inner.buffer.len() as u32;
            (ptr, len)
        }

        pub fn pipe(&self) -> &Arc<SharedPipeHandle> {
            &self.inner.pipe
        }

        pub fn into_pending(self) -> PinnedOverlappedIo {
            self.inner
        }

        pub fn reclaim_and_take_buffer(mut self) -> Vec<u8> {
            let bytes = self.inner.buffer.to_vec();
            if self.inner.sensitive {
                crate::token::zeroize_bytes(&mut self.inner.buffer);
            }
            bytes
        }
    }

    impl PinnedOverlappedIo {
        pub fn as_overlapped_const_ptr(&self) -> *const OVERLAPPED {
            let cell_ptr: *const PinnedOverlappedCell = &*self.overlapped;
            unsafe { addr_of!((*cell_ptr).raw) }
        }

        pub fn pipe(&self) -> &Arc<SharedPipeHandle> {
            &self.pipe
        }

        pub fn op(&self) -> PipeOverlappedOp {
            self.op
        }

        pub fn event_raw(&self) -> HANDLE {
            self.event.raw()
        }

        pub fn overlapped_addr(&self) -> usize {
            self.as_overlapped_const_ptr() as usize
        }

        pub fn buffer_addr(&self) -> usize {
            self.buffer.as_ptr() as usize
        }

        pub fn attach_quarantine_lease(&mut self, lease: AckIoQuarantineLease) {
            self.ack_io_lease = Some(lease);
        }

        pub fn reclaim_confirmed(mut self, len: usize) -> Vec<u8> {
            let take_len = len.min(self.buffer.len());
            let out = self.buffer[..take_len].to_vec();
            if self.sensitive {
                crate::token::zeroize_bytes(&mut self.buffer);
            }
            drop(self.ack_io_lease.take());
            out
        }

        pub fn zeroize_on_confirmed_drop(mut self) {
            if self.sensitive {
                crate::token::zeroize_bytes(&mut self.buffer);
            }
            drop(self.ack_io_lease.take());
        }
    }

    /// Pre-submission owner in `AckIoOpPhase::Prepared`. Zero Win32 call until `begin_submit()`.
    pub struct PreparedAckIo {
        op_id: u64,
        io: Option<UnsubmittedOverlappedIo>,
        ack_permit: Option<AckIoPermit>,
        coordinator: Arc<AckIoSubmissionCoordinator>,
    }

    impl PreparedAckIo {
        pub fn register(
            coordinator: Arc<AckIoSubmissionCoordinator>,
            kind: AckIoOpKind,
            io: UnsubmittedOverlappedIo,
            ack_permit: AckIoPermit,
        ) -> Result<Self, ()> {
            let Ok(op_id) = coordinator.register_prepared(kind) else {
                drop(io);
                drop(ack_permit);
                return Err(());
            };
            Ok(Self {
                op_id,
                io: Some(io),
                ack_permit: Some(ack_permit),
                coordinator,
            })
        }

        pub fn begin_submit(mut self) -> Result<SubmittingOverlappedIo, ()> {
            if self.coordinator.claim_submitting(self.op_id).is_err() {
                drop(self.io.take());
                drop(self.ack_permit.take());
                return Err(());
            }
            Ok(SubmittingOverlappedIo {
                op_id: self.op_id,
                io: self.io.take(),
                ack_permit: self.ack_permit.take(),
                published: false,
                coordinator: Arc::clone(&self.coordinator),
                incomplete_notifier: None,
            })
        }
    }

    impl Drop for PreparedAckIo {
        fn drop(&mut self) {
            if self.io.is_some() {
                self.coordinator.cancel_prepared(self.op_id);
                drop(self.io.take());
                drop(self.ack_permit.take());
            }
        }
    }

    /// Exclusive owner while a Win32 `WriteFile` / `ReadFile` call is in progress (`Submitting`).
    /// Panic unwind before result publication quarantines storage + `AckIoQuarantineLease`.
    pub struct SubmittingOverlappedIo {
        op_id: u64,
        io: Option<UnsubmittedOverlappedIo>,
        ack_permit: Option<AckIoPermit>,
        published: bool,
        coordinator: Arc<AckIoSubmissionCoordinator>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    }

    impl SubmittingOverlappedIo {
        pub fn with_incomplete_notifier(
            mut self,
            ctrl: Option<Arc<dyn DaemonControlHandle>>,
        ) -> Self {
            self.incomplete_notifier = ctrl;
            self
        }

        pub fn op_id(&self) -> u64 {
            self.op_id
        }

        pub fn io_mut(&mut self) -> &mut UnsubmittedOverlappedIo {
            self.io.as_mut().expect("SubmittingOverlappedIo holds io")
        }

        pub fn finish_completed_immediate(mut self) {
            self.coordinator.publish_submitting_completed(self.op_id);
            self.published = true;
            if let Some(io) = self.io.take() {
                io.into_pending().zeroize_on_confirmed_drop();
            }
            drop(self.ack_permit.take());
        }

        pub fn finish_terminal_error(mut self) {
            self.coordinator
                .publish_submitting_terminal_error(self.op_id);
            self.published = true;
            if let Some(io) = self.io.take() {
                io.into_pending().zeroize_on_confirmed_drop();
            }
            drop(self.ack_permit.take());
        }

        pub fn into_pending_active(mut self) -> ActiveOverlappedIo {
            let io = self.io.take().expect("SubmittingOverlappedIo holds io");
            let mut pending = io.into_pending();
            pending.op_id = Some(self.op_id);
            let pipe_arc: Arc<dyn std::any::Any + Send + Sync> =
                Arc::clone(&pending.pipe) as Arc<dyn std::any::Any + Send + Sync>;
            let target = PendingCancelTarget {
                pipe_arc,
                pipe_raw: pending.pipe.raw_isize(),
                overlapped_ptr: pending.as_overlapped_const_ptr() as *const c_void,
            };
            // Publish `Pending` strictly BEFORE decrementing `submitting_count`.
            self.coordinator
                .publish_submitting_pending(self.op_id, target);
            self.published = true;
            ActiveOverlappedIo {
                op_id: Some(self.op_id),
                io: Some(pending),
                ack_permit: self.ack_permit.take(),
                confirmed: false,
                coordinator: Some(Arc::clone(&self.coordinator)),
                incomplete_notifier: self.incomplete_notifier.take(),
            }
        }

        pub fn quarantine_from_submit(mut self, diagnostic_code: &'static str) {
            self.published = true;
            if let Some(io) = self.io.take() {
                let mut pending = io.into_pending();
                pending.op_id = Some(self.op_id);
                if let Some(permit) = self.ack_permit.take() {
                    if let Ok(lease) = permit.into_quarantine_lease() {
                        pending.attach_quarantine_lease(lease);
                    }
                }
                push_to_quarantine(pending);
            }
            self.coordinator.publish_submitting_quarantined(self.op_id);
            if let Some(ctrl) = self.incomplete_notifier.as_ref() {
                ctrl.signal_transport_teardown_incomplete(
                    diagnostic_code,
                    "ACK overlapped submission failed fail-closed and entered quarantine",
                );
            }
        }
    }

    impl Drop for SubmittingOverlappedIo {
        fn drop(&mut self) {
            if !self.published {
                self.published = true;
                if let Some(io) = self.io.take() {
                    let mut pending = io.into_pending();
                    pending.op_id = Some(self.op_id);
                    if let Some(permit) = self.ack_permit.take() {
                        if let Ok(lease) = permit.into_quarantine_lease() {
                            pending.attach_quarantine_lease(lease);
                        }
                    }
                    push_to_quarantine(pending);
                }
                self.coordinator.publish_submitting_quarantined(self.op_id);
                if let Some(ctrl) = self.incomplete_notifier.as_ref() {
                    ctrl.signal_transport_teardown_incomplete(
                        "PENDING_IO_SUBMIT_UNWIND_QUARANTINED",
                        "worker unwound during overlapped submission before publishing outcome",
                    );
                }
            }
        }
    }

    /// Pending IRP owner binding `PinnedOverlappedIo` + `AckIoPermit`; quarantines both on unwind
    /// or unconfirmed completion.
    pub struct ActiveOverlappedIo {
        op_id: Option<u64>,
        io: Option<PinnedOverlappedIo>,
        ack_permit: Option<AckIoPermit>,
        confirmed: bool,
        coordinator: Option<Arc<AckIoSubmissionCoordinator>>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    }

    impl ActiveOverlappedIo {
        pub fn new_non_ack(
            io: PinnedOverlappedIo,
            incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
        ) -> Self {
            Self {
                op_id: None,
                io: Some(io),
                ack_permit: None,
                confirmed: false,
                coordinator: None,
                incomplete_notifier,
            }
        }

        pub fn io(&self) -> &PinnedOverlappedIo {
            self.io.as_ref().expect("ActiveOverlappedIo holds io")
        }

        pub fn confirm_and_reclaim(mut self, transferred: usize) -> Vec<u8> {
            if let (Some(op_id), Some(coord)) = (self.op_id, self.coordinator.as_ref()) {
                // Must wait for active_cancel_calls == 0 BEFORE freeing PinnedOverlappedCell!
                coord.wait_cancel_and_retire(op_id);
            }
            self.confirmed = true;
            let bytes = self.io.take().expect("io").reclaim_confirmed(transferred);
            drop(self.ack_permit.take());
            bytes
        }

        pub fn quarantine(mut self, diagnostic_code: &'static str) {
            self.confirmed = true;
            if let (Some(op_id), Some(coord)) = (self.op_id, self.coordinator.as_ref()) {
                coord.mark_pending_quarantined(op_id);
            }
            if let Some(mut io) = self.io.take() {
                if let Some(permit) = self.ack_permit.take() {
                    if let Ok(lease) = permit.into_quarantine_lease() {
                        io.attach_quarantine_lease(lease);
                    }
                }
                push_to_quarantine(io);
            }
            if let Some(ctrl) = self.incomplete_notifier.as_ref() {
                ctrl.signal_transport_teardown_incomplete(
                    diagnostic_code,
                    "overlapped pipe IRP completion remained unconfirmed at deadline or error",
                );
            }
        }
    }

    impl Drop for ActiveOverlappedIo {
        fn drop(&mut self) {
            if !self.confirmed {
                self.confirmed = true;
                if let (Some(op_id), Some(coord)) = (self.op_id, self.coordinator.as_ref()) {
                    coord.mark_pending_quarantined(op_id);
                }
                if let Some(mut io) = self.io.take() {
                    if let Some(permit) = self.ack_permit.take() {
                        if let Ok(lease) = permit.into_quarantine_lease() {
                            io.attach_quarantine_lease(lease);
                        }
                    }
                    push_to_quarantine(io);
                }
                if let Some(ctrl) = self.incomplete_notifier.as_ref() {
                    ctrl.signal_transport_teardown_incomplete(
                        "PENDING_IO_UNWIND_QUARANTINED",
                        "worker unwound while overlapped pipe IRP remained pending",
                    );
                }
            }
        }
    }

    fn to_wide_z(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    pub fn create_pipe_instance(
        pipe_name: &str,
        first_instance: bool,
    ) -> AppResult<Arc<SharedPipeHandle>> {
        let sd = CurrentUserSecurityDescriptor::for_current_user()?;
        let sa = sd.as_security_attributes();
        let wide_name = to_wide_z(OsStr::new(pipe_name));
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first_instance {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let handle = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUF_SIZE,
                PIPE_BUF_SIZE,
                PIPE_DEFAULT_TIMEOUT_MS,
                &sa,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            let err = unsafe { GetLastError() };
            if first_instance && (err == 5 || err == WIN32_ERROR_NO_DATA || err == 231) {
                return Err(AppError::Conflict {
                    kind: "PIPE_ENDPOINT_CONFLICT".to_string(),
                    message: format!(
                        "named pipe endpoint already exists or access denied (win32 {err})"
                    ),
                });
            }
            return Err(AppError::Conflict {
                kind: "PIPE_ENDPOINT_CONFLICT".to_string(),
                message: format!("CreateNamedPipeW failed (win32 {err})"),
            });
        }
        Ok(Arc::new(SharedPipeHandle { raw: handle }))
    }

    /// Issues overlapped `ConnectNamedPipe` using `*mut OVERLAPPED` and separates all 3 accept outcomes.
    pub fn connect_named_pipe_submit(
        unsubmitted: &mut UnsubmittedOverlappedIo,
    ) -> ConnectSubmitOutcome {
        let pipe = unsubmitted.pipe().raw();
        let ov_ptr = unsubmitted.as_submit_overlapped_mut_ptr();
        let res = unsafe { ConnectNamedPipe(pipe, ov_ptr) };
        if res != 0 {
            return ConnectSubmitOutcome::ConnectedImmediate;
        }
        let err = unsafe { GetLastError() };
        match err {
            WIN32_ERROR_PIPE_CONNECTED => ConnectSubmitOutcome::ConnectedBeforeCall,
            WIN32_ERROR_IO_PENDING => ConnectSubmitOutcome::Pending,
            other => ConnectSubmitOutcome::SubmitFailed(other),
        }
    }

    /// Waits for a pending `ConnectNamedPipe` IRP against `[io.event, accept_stop_event]`,
    /// executing bounded cancellation if `accept_stop_event` signals first.
    /// Returns `Ok(true)` iff `CompletedOk` accepted a client (`Ok(false)` on terminal pipe err/cancel).
    pub fn wait_pending_connect_named_pipe(
        active: ActiveOverlappedIo,
        accept_stop: &StopEventHandle,
        teardown_deadline: Option<Instant>,
    ) -> Result<bool, u32> {
        let events = [active.io().event_raw(), accept_stop.raw()];
        let wait_res = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) };
        match wait_res {
            WAIT_OBJECT_0 => {
                let mut transferred = 0u32;
                let res = unsafe {
                    GetOverlappedResultEx(
                        active.io().pipe().raw(),
                        active.io().as_overlapped_const_ptr(),
                        &mut transferred,
                        0,
                        0,
                    )
                };
                let err = if res == 0 {
                    unsafe { GetLastError() }
                } else {
                    0
                };
                match classify_overlapped_completion(
                    PipeOverlappedOp::ConnectNamedPipe,
                    res,
                    transferred,
                    err,
                ) {
                    OverlappedCompletionOutcome::CompletedOk(_) => {
                        let _ = active.confirm_and_reclaim(0);
                        Ok(true)
                    }
                    OverlappedCompletionOutcome::CancelledConfirmed
                    | OverlappedCompletionOutcome::CompletedWhitelistedErr(_) => {
                        let _ = active.confirm_and_reclaim(0);
                        Ok(false)
                    }
                    OverlappedCompletionOutcome::StillPending(e)
                    | OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(e) => {
                        active.quarantine("PENDING_IO_COMPLETION_UNCONFIRMED");
                        Err(e)
                    }
                }
            }
            WAIT_OBJECT_1 => {
                let cancel_ms = teardown_deadline
                    .map(|d| {
                        d.saturating_duration_since(Instant::now())
                            .min(IO_CANCEL_CONFIRM_TIMEOUT)
                    })
                    .unwrap_or(IO_CANCEL_CONFIRM_TIMEOUT)
                    .as_millis()
                    .min(u32::MAX as u128) as u32;
                let _ =
                    cancel_and_probe_pending(active, PipeOverlappedOp::ConnectNamedPipe, cancel_ms);
                Ok(false)
            }
            _ => {
                let err = unsafe { GetLastError() };
                active.quarantine("PENDING_IO_COMPLETION_UNCONFIRMED");
                Err(err)
            }
        }
    }

    pub fn cancel_and_probe_pending(
        active: ActiveOverlappedIo,
        op: PipeOverlappedOp,
        cancel_timeout_ms: u32,
    ) -> OverlappedCompletionOutcome {
        let cancel_res = unsafe {
            CancelIoEx(
                active.io().pipe().raw(),
                active.io().as_overlapped_const_ptr(),
            )
        };
        let _cancel_err = if cancel_res == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        // Even on ERROR_NOT_FOUND (`1168`), NEVER skip GetOverlappedResultEx probing!
        let mut transferred = 0u32;
        let wait_res = unsafe {
            GetOverlappedResultEx(
                active.io().pipe().raw(),
                active.io().as_overlapped_const_ptr(),
                &mut transferred,
                cancel_timeout_ms,
                0,
            )
        };
        let wait_err = if wait_res == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        let outcome = classify_overlapped_completion(op, wait_res, transferred, wait_err);
        match outcome {
            OverlappedCompletionOutcome::CompletedOk(n) => {
                let _ = active.confirm_and_reclaim(n as usize);
            }
            OverlappedCompletionOutcome::CancelledConfirmed
            | OverlappedCompletionOutcome::CompletedWhitelistedErr(_) => {
                let _ = active.confirm_and_reclaim(0);
            }
            OverlappedCompletionOutcome::StillPending(_) => {
                active.quarantine("PENDING_IO_CANCEL_UNCONFIRMED");
            }
            OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(_) => {
                active.quarantine("PENDING_IO_COMPLETION_UNCONFIRMED");
            }
        }
        outcome
    }

    /// Best-effort client `OpenFile` (`CreateFileW` SQOS Identification + Overlapped + `WaitNamedPipeW`).
    pub fn open_client_pipe(
        pipe_name: &str,
        connect_timeout: Duration,
    ) -> Result<Arc<SharedPipeHandle>, PipeIoError> {
        let deadline = Instant::now() + connect_timeout;
        let wide_name = to_wide_z(OsStr::new(pipe_name));
        let mut backoff_ms = 10u64;
        loop {
            let handle = unsafe {
                CreateFileW(
                    wide_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                return Ok(Arc::new(SharedPipeHandle { raw: handle }));
            }
            let err = unsafe { GetLastError() };
            match err {
                2 => return Err(PipeIoError::Disconnected(err)), // ERROR_FILE_NOT_FOUND
                5 => return Err(PipeIoError::SecurityRejected("KERNEL_DACL_ACCESS_DENIED")), // ERROR_ACCESS_DENIED
                231 => {
                    // ERROR_PIPE_BUSY
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(PipeIoError::Timeout);
                    }
                    let rem_ms = deadline
                        .saturating_duration_since(now)
                        .as_millis()
                        .min(backoff_ms as u128)
                        .max(1) as u32;
                    let _ = unsafe { WaitNamedPipeW(wide_name.as_ptr(), rem_ms) };
                    backoff_ms = (backoff_ms * 2).min(50);
                }
                other => return Err(PipeIoError::OsError(other)),
            }
        }
    }

    pub fn disconnect_pipe_best_effort(pipe: &SharedPipeHandle) {
        unsafe {
            let _ = DisconnectNamedPipe(pipe.raw());
        }
    }

    /// Executes an overlapped `ReadFile` (non-ACK path) bounded by `deadline` & optional `stop_event`.
    fn read_chunk_overlapped(
        pipe: &Arc<SharedPipeHandle>,
        len: usize,
        deadline: Instant,
        stop_event: Option<&StopEventHandle>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    ) -> Result<Vec<u8>, PipeIoError> {
        let mut unsub = UnsubmittedOverlappedIo::new(
            Arc::clone(pipe),
            PipeOverlappedOp::ReadFile,
            None,
            vec![0u8; len],
            true,
        )
        .map_err(PipeIoError::OsError)?;

        let (buf_ptr, buf_len) = unsub.buffer_mut_ptr_and_len();
        let ov_ptr = unsub.as_submit_overlapped_mut_ptr();
        let mut bytes_read: u32 = 0;
        let res = unsafe { ReadFile(pipe.raw(), buf_ptr, buf_len, &mut bytes_read, ov_ptr) };
        let last_err = if res == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        match classify_submission_return(PipeOverlappedOp::ReadFile, res, last_err) {
            SubmissionReturnClassification::CompletedImmediate => {
                let mut data = unsub.reclaim_and_take_buffer();
                data.truncate(bytes_read as usize);
                if data.is_empty() {
                    return Err(PipeIoError::Disconnected(WIN32_ERROR_BROKEN_PIPE));
                }
                Ok(data)
            }
            SubmissionReturnClassification::TerminalError(e) => Err(PipeIoError::Disconnected(e)),
            SubmissionReturnClassification::QuarantineRequired {
                win32_error,
                diagnostic_code,
            } => {
                push_to_quarantine(unsub.into_pending());
                if let Some(ctrl) = incomplete_notifier.as_ref() {
                    ctrl.signal_transport_teardown_incomplete(
                        diagnostic_code,
                        "non-pending overlapped ReadFile error quarantined",
                    );
                }
                Err(PipeIoError::QuarantinedUnconfirmed {
                    win32_error,
                    diagnostic_code,
                })
            }
            SubmissionReturnClassification::Pending => {
                let active =
                    ActiveOverlappedIo::new_non_ack(unsub.into_pending(), incomplete_notifier);
                wait_non_ack_pending(active, PipeOverlappedOp::ReadFile, deadline, stop_event)
            }
        }
    }

    fn wait_non_ack_pending(
        active: ActiveOverlappedIo,
        op: PipeOverlappedOp,
        deadline: Instant,
        stop_event: Option<&StopEventHandle>,
    ) -> Result<Vec<u8>, PipeIoError> {
        let rem = deadline.saturating_duration_since(Instant::now());
        let rem_ms = rem.as_millis().min(u32::MAX as u128) as u32;
        let mut transferred = 0u32;

        if let Some(stop) = stop_event {
            let handles = [active.io().event_raw(), stop.raw()];
            let wait_res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, rem_ms) };
            match wait_res {
                WAIT_OBJECT_0 => {
                    let res = unsafe {
                        GetOverlappedResultEx(
                            active.io().pipe().raw(),
                            active.io().as_overlapped_const_ptr(),
                            &mut transferred,
                            0,
                            0,
                        )
                    };
                    let err = if res == 0 {
                        unsafe { GetLastError() }
                    } else {
                        0
                    };
                    return finish_completion_probe(active, op, res, transferred, err);
                }
                _ => {
                    let outcome = cancel_and_probe_pending(
                        active,
                        op,
                        IO_CANCEL_CONFIRM_TIMEOUT.as_millis() as u32,
                    );
                    return map_canceled_outcome(outcome);
                }
            }
        } else {
            let res = unsafe {
                GetOverlappedResultEx(
                    active.io().pipe().raw(),
                    active.io().as_overlapped_const_ptr(),
                    &mut transferred,
                    rem_ms,
                    0,
                )
            };
            let err = if res == 0 {
                unsafe { GetLastError() }
            } else {
                0
            };
            match classify_overlapped_completion(op, res, transferred, err) {
                OverlappedCompletionOutcome::StillPending(_) => {
                    let outcome = cancel_and_probe_pending(
                        active,
                        op,
                        IO_CANCEL_CONFIRM_TIMEOUT.as_millis() as u32,
                    );
                    map_canceled_outcome(outcome)
                }
                _ => finish_completion_probe(active, op, res, transferred, err),
            }
        }
    }

    fn finish_completion_probe(
        active: ActiveOverlappedIo,
        op: PipeOverlappedOp,
        res: i32,
        transferred: u32,
        err: u32,
    ) -> Result<Vec<u8>, PipeIoError> {
        match classify_overlapped_completion(op, res, transferred, err) {
            OverlappedCompletionOutcome::CompletedOk(n) => {
                Ok(active.confirm_and_reclaim(n as usize))
            }
            OverlappedCompletionOutcome::CompletedWhitelistedErr(e) => {
                let _ = active.confirm_and_reclaim(0);
                Err(PipeIoError::Disconnected(e))
            }
            OverlappedCompletionOutcome::CancelledConfirmed => {
                let _ = active.confirm_and_reclaim(0);
                Err(PipeIoError::Timeout)
            }
            OverlappedCompletionOutcome::StillPending(e) => {
                active.quarantine("PENDING_IO_CANCEL_UNCONFIRMED");
                Err(PipeIoError::QuarantinedUnconfirmed {
                    win32_error: e,
                    diagnostic_code: "PENDING_IO_CANCEL_UNCONFIRMED",
                })
            }
            OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(e) => {
                active.quarantine("PENDING_IO_COMPLETION_UNCONFIRMED");
                Err(PipeIoError::QuarantinedUnconfirmed {
                    win32_error: e,
                    diagnostic_code: "PENDING_IO_COMPLETION_UNCONFIRMED",
                })
            }
        }
    }

    fn map_canceled_outcome(outcome: OverlappedCompletionOutcome) -> Result<Vec<u8>, PipeIoError> {
        match outcome {
            OverlappedCompletionOutcome::CompletedOk(_)
            | OverlappedCompletionOutcome::CancelledConfirmed => Err(PipeIoError::Timeout),
            OverlappedCompletionOutcome::CompletedWhitelistedErr(e) => {
                Err(PipeIoError::Disconnected(e))
            }
            OverlappedCompletionOutcome::StillPending(e) => {
                Err(PipeIoError::QuarantinedUnconfirmed {
                    win32_error: e,
                    diagnostic_code: "PENDING_IO_CANCEL_UNCONFIRMED",
                })
            }
            OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(e) => {
                Err(PipeIoError::QuarantinedUnconfirmed {
                    win32_error: e,
                    diagnostic_code: "PENDING_IO_COMPLETION_UNCONFIRMED",
                })
            }
        }
    }

    fn read_exact_overlapped(
        pipe: &Arc<SharedPipeHandle>,
        total_len: usize,
        deadline: Instant,
        stop_event: Option<&StopEventHandle>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    ) -> Result<Vec<u8>, PipeIoError> {
        let mut out = Vec::with_capacity(total_len);
        while out.len() < total_len {
            let need = total_len - out.len();
            let chunk = read_chunk_overlapped(
                pipe,
                need,
                deadline,
                stop_event,
                incomplete_notifier.clone(),
            )?;
            if chunk.is_empty() {
                return Err(PipeIoError::Disconnected(WIN32_ERROR_BROKEN_PIPE));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// Reads a `[4-byte LE len][payload]` frame over overlapped Named Pipe, rejecting `0` or
    /// `> max_bytes` BEFORE allocating payload buffer.
    pub fn read_frame_overlapped(
        pipe: &Arc<SharedPipeHandle>,
        max_bytes: usize,
        timeout: Duration,
        stop_event: Option<&StopEventHandle>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    ) -> Result<Vec<u8>, PipeIoError> {
        let deadline = Instant::now() + timeout;
        let hdr = read_exact_overlapped(
            pipe,
            FRAME_HEADER_BYTES,
            deadline,
            stop_event,
            incomplete_notifier.clone(),
        )?;
        let len_u32 = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        if len_u32 == 0 {
            return Err(PipeIoError::MalformedFrameLength(0));
        }
        let len = len_u32 as usize;
        if len > max_bytes {
            return Err(PipeIoError::FrameTooLarge {
                len: len_u32,
                max_bytes,
            });
        }
        read_exact_overlapped(pipe, len, deadline, stop_event, incomplete_notifier)
    }

    /// Writes a pre-framed `[4B LE len][payload]` buffer (NO `FlushFileBuffers` on pipe handle!).
    pub fn write_frame_overlapped(
        pipe: &Arc<SharedPipeHandle>,
        payload: &[u8],
        max_bytes: usize,
        timeout: Duration,
        stop_event: Option<&StopEventHandle>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    ) -> Result<(), PipeIoError> {
        let framed = encode_length_prefixed_frame(payload, max_bytes)?;
        let deadline = Instant::now() + timeout;
        let mut offset = 0usize;
        while offset < framed.len() {
            let chunk = framed[offset..].to_vec();
            let mut unsub = UnsubmittedOverlappedIo::new(
                Arc::clone(pipe),
                PipeOverlappedOp::WriteFile,
                None,
                chunk,
                false,
            )
            .map_err(PipeIoError::OsError)?;
            let (buf_ptr, buf_len) = unsub.buffer_const_ptr_and_len();
            let ov_ptr = unsub.as_submit_overlapped_mut_ptr();
            let mut written: u32 = 0;
            let res = unsafe { WriteFile(pipe.raw(), buf_ptr, buf_len, &mut written, ov_ptr) };
            let last_err = if res == 0 {
                unsafe { GetLastError() }
            } else {
                0
            };
            match classify_submission_return(PipeOverlappedOp::WriteFile, res, last_err) {
                SubmissionReturnClassification::CompletedImmediate => {
                    let _ = unsub.reclaim_and_take_buffer();
                    offset += written as usize;
                }
                SubmissionReturnClassification::TerminalError(e) => {
                    return Err(PipeIoError::Disconnected(e));
                }
                SubmissionReturnClassification::QuarantineRequired {
                    win32_error,
                    diagnostic_code,
                } => {
                    push_to_quarantine(unsub.into_pending());
                    if let Some(ctrl) = incomplete_notifier.as_ref() {
                        ctrl.signal_transport_teardown_incomplete(
                            diagnostic_code,
                            "non-pending overlapped WriteFile error quarantined",
                        );
                    }
                    return Err(PipeIoError::QuarantinedUnconfirmed {
                        win32_error,
                        diagnostic_code,
                    });
                }
                SubmissionReturnClassification::Pending => {
                    let active = ActiveOverlappedIo::new_non_ack(
                        unsub.into_pending(),
                        incomplete_notifier.clone(),
                    );
                    let ack_bytes = wait_non_ack_pending(
                        active,
                        PipeOverlappedOp::WriteFile,
                        deadline,
                        stop_event,
                    )?;
                    if ack_bytes.is_empty() {
                        return Err(PipeIoError::Timeout);
                    }
                    offset += ack_bytes.len();
                }
            }
        }
        Ok(())
    }

    /// Sends Shutdown ACK frame over pipe using TWO-stage linearization (`AckIoPermit` +
    /// `AckIoSubmissionCoordinator`), NO `FlushFileBuffers` on pipe, and same-thread `GetLastError()`.
    pub fn write_shutdown_ack_linearized(
        pipe: &Arc<SharedPipeHandle>,
        payload: &[u8],
        max_bytes: usize,
        gen_id: u64,
        d_ack: Instant,
        max_budget: Duration,
        cutoff: &LockFreeShutdownCutoff,
        coord: &Arc<AckIoSubmissionCoordinator>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    ) -> Result<(), PipeIoError> {
        let framed = encode_length_prefixed_frame(payload, max_bytes)?;
        let permit = cutoff
            .try_admit_ack_io(gen_id, d_ack)
            .map_err(|_| PipeIoError::RejectedAdmission)?;
        let unsub = UnsubmittedOverlappedIo::new(
            Arc::clone(pipe),
            PipeOverlappedOp::WriteFile,
            None,
            framed,
            false,
        )
        .map_err(PipeIoError::OsError)?;
        let prepared =
            PreparedAckIo::register(Arc::clone(coord), AckIoOpKind::AckWrite, unsub, permit)
                .map_err(|_| PipeIoError::RejectedAdmission)?;
        let mut submitting = prepared
            .begin_submit()
            .map_err(|_| PipeIoError::RejectedAdmission)?
            .with_incomplete_notifier(incomplete_notifier.clone());

        let (buf_ptr, buf_len) = submitting.io_mut().buffer_const_ptr_and_len();
        let ov_ptr = submitting.io_mut().as_submit_overlapped_mut_ptr();
        let mut written: u32 = 0;
        let res = unsafe { WriteFile(pipe.raw(), buf_ptr, buf_len, &mut written, ov_ptr) };
        // Capture GetLastError IMMEDIATELY on the exact same OS thread before any other call.
        let last_err = if res == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        match classify_submission_return(PipeOverlappedOp::WriteFile, res, last_err) {
            SubmissionReturnClassification::CompletedImmediate => {
                submitting.finish_completed_immediate();
                if written as usize == buf_len as usize {
                    Ok(())
                } else {
                    Err(PipeIoError::Disconnected(WIN32_ERROR_BROKEN_PIPE))
                }
            }
            SubmissionReturnClassification::TerminalError(e) => {
                submitting.finish_terminal_error();
                Err(PipeIoError::Disconnected(e))
            }
            SubmissionReturnClassification::QuarantineRequired {
                win32_error,
                diagnostic_code,
            } => {
                submitting.quarantine_from_submit(diagnostic_code);
                Err(PipeIoError::QuarantinedUnconfirmed {
                    win32_error,
                    diagnostic_code,
                })
            }
            SubmissionReturnClassification::Pending => {
                let op_id = submitting.op_id();
                let active = submitting.into_pending_active();
                let cap_deadline = d_ack
                    .checked_sub(Duration::from_millis(150))
                    .unwrap_or(d_ack);
                let now = Instant::now();
                let wait_dur = cap_deadline.saturating_duration_since(now).min(max_budget);
                let mut transferred = 0u32;
                let wait_res = unsafe {
                    GetOverlappedResultEx(
                        pipe.raw(),
                        active.io().as_overlapped_const_ptr(),
                        &mut transferred,
                        wait_dur.as_millis().min(u32::MAX as u128) as u32,
                        0,
                    )
                };
                let wait_err = if wait_res == 0 {
                    unsafe { GetLastError() }
                } else {
                    0
                };
                let outcome = match classify_overlapped_completion(
                    PipeOverlappedOp::WriteFile,
                    wait_res,
                    transferred,
                    wait_err,
                ) {
                    OverlappedCompletionOutcome::StillPending(_) => {
                        let c_ms = d_ack
                            .saturating_duration_since(Instant::now())
                            .min(IO_CANCEL_CONFIRM_TIMEOUT)
                            .as_millis() as u32;
                        cancel_and_probe_pending(active, PipeOverlappedOp::WriteFile, c_ms)
                    }
                    other => {
                        match other {
                            OverlappedCompletionOutcome::CompletedOk(n) => {
                                let _ = active.confirm_and_reclaim(n as usize);
                            }
                            OverlappedCompletionOutcome::CompletedWhitelistedErr(_)
                            | OverlappedCompletionOutcome::CancelledConfirmed => {
                                let _ = active.confirm_and_reclaim(0);
                            }
                            OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(_) => {
                                active.quarantine("PENDING_IO_COMPLETION_UNCONFIRMED");
                            }
                            OverlappedCompletionOutcome::StillPending(_) => unreachable!(),
                        }
                        other
                    }
                };
                let _ = op_id;
                match outcome {
                    OverlappedCompletionOutcome::CompletedOk(n)
                        if n as usize == buf_len as usize =>
                    {
                        Ok(())
                    }
                    OverlappedCompletionOutcome::CompletedOk(_) => {
                        Err(PipeIoError::Disconnected(WIN32_ERROR_BROKEN_PIPE))
                    }
                    OverlappedCompletionOutcome::CancelledConfirmed => Err(PipeIoError::Timeout),
                    OverlappedCompletionOutcome::CompletedWhitelistedErr(e) => {
                        Err(PipeIoError::Disconnected(e))
                    }
                    OverlappedCompletionOutcome::StillPending(e) => {
                        Err(PipeIoError::QuarantinedUnconfirmed {
                            win32_error: e,
                            diagnostic_code: "PENDING_IO_CANCEL_UNCONFIRMED",
                        })
                    }
                    OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(e) => {
                        Err(PipeIoError::QuarantinedUnconfirmed {
                            win32_error: e,
                            diagnostic_code: "PENDING_IO_COMPLETION_UNCONFIRMED",
                        })
                    }
                }
            }
        }
    }

    /// Reads Shutdown ACK Receipt frame (`<= 1_024 B`) under its OWN independent reservation-first
    /// `AckIoPermit` + `AckIoSubmissionCoordinator` entry, keeping header + body safe.
    pub fn read_shutdown_receipt_linearized(
        pipe: &Arc<SharedPipeHandle>,
        max_bytes: usize,
        gen_id: u64,
        d_ack: Instant,
        max_budget: Duration,
        cutoff: &LockFreeShutdownCutoff,
        coord: &Arc<AckIoSubmissionCoordinator>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    ) -> Result<Vec<u8>, PipeIoError> {
        let cap = FRAME_HEADER_BYTES + max_bytes;
        let permit = cutoff
            .try_admit_ack_io(gen_id, d_ack)
            .map_err(|_| PipeIoError::RejectedAdmission)?;
        let unsub = UnsubmittedOverlappedIo::new(
            Arc::clone(pipe),
            PipeOverlappedOp::ReadFile,
            None,
            vec![0u8; cap],
            false,
        )
        .map_err(PipeIoError::OsError)?;
        let prepared =
            PreparedAckIo::register(Arc::clone(coord), AckIoOpKind::ReceiptRead, unsub, permit)
                .map_err(|_| PipeIoError::RejectedAdmission)?;
        let mut submitting = prepared
            .begin_submit()
            .map_err(|_| PipeIoError::RejectedAdmission)?
            .with_incomplete_notifier(incomplete_notifier);

        let (buf_ptr, buf_len) = submitting.io_mut().buffer_mut_ptr_and_len();
        let ov_ptr = submitting.io_mut().as_submit_overlapped_mut_ptr();
        let mut read_len: u32 = 0;
        let res = unsafe { ReadFile(pipe.raw(), buf_ptr, buf_len, &mut read_len, ov_ptr) };
        // Capture GetLastError IMMEDIATELY on the exact same OS thread before any other call.
        let last_err = if res == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        let raw_bytes = match classify_submission_return(PipeOverlappedOp::ReadFile, res, last_err)
        {
            SubmissionReturnClassification::CompletedImmediate => {
                let bytes_opt = submitting.io_mut().inner.buffer[..read_len as usize].to_vec();
                submitting.finish_completed_immediate();
                bytes_opt
            }
            SubmissionReturnClassification::TerminalError(e) => {
                submitting.finish_terminal_error();
                return Err(PipeIoError::Disconnected(e));
            }
            SubmissionReturnClassification::QuarantineRequired {
                win32_error,
                diagnostic_code,
            } => {
                submitting.quarantine_from_submit(diagnostic_code);
                return Err(PipeIoError::QuarantinedUnconfirmed {
                    win32_error,
                    diagnostic_code,
                });
            }
            SubmissionReturnClassification::Pending => {
                let active = submitting.into_pending_active();
                let cap_deadline = d_ack
                    .checked_sub(Duration::from_millis(150))
                    .unwrap_or(d_ack);
                let wait_dur = cap_deadline
                    .saturating_duration_since(Instant::now())
                    .min(max_budget);
                let mut transferred = 0u32;
                let wait_res = unsafe {
                    GetOverlappedResultEx(
                        pipe.raw(),
                        active.io().as_overlapped_const_ptr(),
                        &mut transferred,
                        wait_dur.as_millis().min(u32::MAX as u128) as u32,
                        0,
                    )
                };
                let wait_err = if wait_res == 0 {
                    unsafe { GetLastError() }
                } else {
                    0
                };
                match classify_overlapped_completion(
                    PipeOverlappedOp::ReadFile,
                    wait_res,
                    transferred,
                    wait_err,
                ) {
                    OverlappedCompletionOutcome::CompletedOk(n) => {
                        active.confirm_and_reclaim(n as usize)
                    }
                    OverlappedCompletionOutcome::StillPending(_) => {
                        let c_ms = d_ack
                            .saturating_duration_since(Instant::now())
                            .min(IO_CANCEL_CONFIRM_TIMEOUT)
                            .as_millis() as u32;
                        let outcome =
                            cancel_and_probe_pending(active, PipeOverlappedOp::ReadFile, c_ms);
                        return map_canceled_outcome(outcome);
                    }
                    OverlappedCompletionOutcome::CancelledConfirmed => {
                        let _ = active.confirm_and_reclaim(0);
                        return Err(PipeIoError::Timeout);
                    }
                    OverlappedCompletionOutcome::CompletedWhitelistedErr(e) => {
                        let _ = active.confirm_and_reclaim(0);
                        return Err(PipeIoError::Disconnected(e));
                    }
                    OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(e) => {
                        active.quarantine("PENDING_IO_COMPLETION_UNCONFIRMED");
                        return Err(PipeIoError::QuarantinedUnconfirmed {
                            win32_error: e,
                            diagnostic_code: "PENDING_IO_COMPLETION_UNCONFIRMED",
                        });
                    }
                }
            }
        };

        if raw_bytes.len() < FRAME_HEADER_BYTES {
            return Err(PipeIoError::Disconnected(WIN32_ERROR_BROKEN_PIPE));
        }
        let body_len_u32 =
            u32::from_le_bytes([raw_bytes[0], raw_bytes[1], raw_bytes[2], raw_bytes[3]]);
        if body_len_u32 == 0 {
            return Err(PipeIoError::MalformedFrameLength(0));
        }
        let body_len = body_len_u32 as usize;
        if body_len > max_bytes || raw_bytes.len() < FRAME_HEADER_BYTES + body_len {
            return Err(PipeIoError::FrameTooLarge {
                len: body_len_u32,
                max_bytes,
            });
        }
        Ok(raw_bytes[FRAME_HEADER_BYTES..FRAME_HEADER_BYTES + body_len].to_vec())
    }

    struct ImpersonationRevertGuard {
        reverted: bool,
    }

    impl ImpersonationRevertGuard {
        fn revert_now(&mut self) -> Result<(), u32> {
            if self.reverted {
                return Ok(());
            }
            self.reverted = true;
            if unsafe { RevertToSelf() } == 0 {
                Err(unsafe { GetLastError() })
            } else {
                Ok(())
            }
        }
    }

    impl Drop for ImpersonationRevertGuard {
        fn drop(&mut self) {
            if !self.reverted {
                self.reverted = true;
                unsafe {
                    let _ = RevertToSelf();
                }
            }
        }
    }

    fn query_token_user_sid_bytes(token: HANDLE) -> Result<Vec<u8>, u32> {
        let mut needed: u32 = 0;
        unsafe {
            let _ = GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(unsafe { GetLastError() });
        }
        let mut buf = vec![0u8; needed as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr() as *mut c_void,
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(unsafe { GetLastError() });
        }
        Ok(buf)
    }

    /// Executes exact Microsoft Win32 read-before-impersonate SID verification strictly BEFORE
    /// JSON parsing of `HandshakeRequest` bytes (Design §6 #4).
    pub fn read_pre_auth_and_verify_peer_sid(
        pipe: &Arc<SharedPipeHandle>,
        max_pre_auth_bytes: usize,
        timeout: Duration,
        stop_event: Option<&StopEventHandle>,
        incomplete_notifier: Option<Arc<dyn DaemonControlHandle>>,
    ) -> Result<VerifiedPreAuthFrame, PipeIoError> {
        let raw_bytes = ZeroizingPreAuthBytes(read_frame_overlapped(
            pipe,
            max_pre_auth_bytes,
            timeout,
            stop_event,
            incomplete_notifier,
        )?);

        // Query daemon process SID BEFORE impersonating peer.
        let mut proc_token: HANDLE = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut proc_token) } == 0 {
            return Err(PipeIoError::SecurityRejected("OPEN_PROCESS_TOKEN_FAILED"));
        }
        let proc_token_guard = HandleGuard {
            raw: proc_token,
            _not_sync: PhantomData,
        };
        let proc_user_buf = query_token_user_sid_bytes(proc_token_guard.raw())
            .map_err(|_| PipeIoError::SecurityRejected("PROCESS_TOKEN_USER_QUERY_FAILED"))?;
        let proc_user = unsafe { &*(proc_user_buf.as_ptr() as *const TOKEN_USER) };

        if unsafe { ImpersonateNamedPipeClient(pipe.raw()) } == 0 {
            return Err(PipeIoError::SecurityRejected(
                "IMPERSONATE_NAMED_PIPE_CLIENT_FAILED",
            ));
        }
        let mut revert_guard = ImpersonationRevertGuard { reverted: false };

        let sid_check_res: Result<(), &'static str> = (|| {
            let mut client_token: HANDLE = null_mut();
            // OpenAsSelf = 1 (TRUE): rejects SECURITY_ANONYMOUS tokens fail-closed.
            if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut client_token) }
                == 0
            {
                return Err("OPEN_THREAD_TOKEN_REJECTED_OR_ANONYMOUS");
            }
            let client_token_guard = HandleGuard {
                raw: client_token,
                _not_sync: PhantomData,
            };
            let client_user_buf = query_token_user_sid_bytes(client_token_guard.raw())
                .map_err(|_| "CLIENT_TOKEN_USER_QUERY_FAILED")?;
            let client_user = unsafe { &*(client_user_buf.as_ptr() as *const TOKEN_USER) };
            let eq = unsafe { EqualSid(client_user.User.Sid, proc_user.User.Sid) };
            if eq == 0 {
                return Err("PEER_SID_MISMATCH");
            }
            Ok(())
        })();

        // Explicitly revert impersonation IMMEDIATELY regardless of SID check result.
        if let Err(err) = revert_guard.revert_now() {
            return Err(PipeIoError::RevertToSelfFailed(err));
        }
        if let Err(code) = sid_check_res {
            return Err(PipeIoError::SecurityRejected(code));
        }

        // Secondary non-secret PID correlation telemetry ONLY after RevertToSelf succeeds.
        let mut pid_val: u32 = 0;
        let client_pid = if unsafe { GetNamedPipeClientProcessId(pipe.raw(), &mut pid_val) } != 0 {
            Some(pid_val)
        } else {
            None
        };

        Ok(VerifiedPreAuthFrame {
            raw_bytes,
            client_pid,
        })
    }

    /// Targeted Win32 `CancelIoEx(pipe, overlapped_ptr)` helper for `AckIoSubmissionCoordinator` Step 4c.
    pub fn cancel_pending_ack_target(target: &PendingCancelTarget) {
        let res = unsafe {
            CancelIoEx(
                target.pipe_raw as HANDLE,
                target.overlapped_ptr as *const OVERLAPPED,
            )
        };
        let _ = res;
    }

    /// Non-blocking quarantine sweep polling 0ms `GetOverlappedResultEx` with conservative whitelist
    /// and respecting `active_cancel_calls == 0` before retiring confirmed entries.
    pub fn sweep_quarantine(coord: Option<&AckIoSubmissionCoordinator>) -> usize {
        let mut q = quarantine_vec()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut remaining = Vec::with_capacity(q.len());
        for io in q.drain(..) {
            let mut transferred = 0u32;
            let res = unsafe {
                GetOverlappedResultEx(
                    io.pipe().raw(),
                    io.as_overlapped_const_ptr(),
                    &mut transferred,
                    0,
                    0,
                )
            };
            let err = if res == 0 {
                unsafe { GetLastError() }
            } else {
                0
            };
            match classify_overlapped_completion(io.op(), res, transferred, err) {
                OverlappedCompletionOutcome::CompletedOk(_)
                | OverlappedCompletionOutcome::CancelledConfirmed
                | OverlappedCompletionOutcome::CompletedWhitelistedErr(_) => {
                    if let (Some(op_id), Some(c)) = (io.op_id, coord) {
                        c.wait_cancel_and_retire(op_id);
                    }
                    io.zeroize_on_confirmed_drop();
                }
                OverlappedCompletionOutcome::StillPending(_)
                | OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(_) => {
                    remaining.push(io);
                }
            }
        }
        *q = remaining;
        q.len()
    }

    #[allow(dead_code)]
    fn _unused_err_param() -> u32 {
        ERROR_INVALID_PARAMETER
    }

    #[cfg(test)]
    pub mod tests_win {
        use super::*;
        use crate::admission::{
            AckIoOpPhase, AckIoSubmissionCoordinator, LockFreeShutdownCutoff,
            ShutdownAckBarrierController, ShutdownBarrierRegistration,
        };
        use std::sync::atomic::AtomicUsize;

        #[test]
        fn pinned_overlapped_pointer_projection_and_quarantine_lifetime_safety() {
            let pipe = Arc::new(SharedPipeHandle {
                raw: INVALID_HANDLE_VALUE,
            });
            let mut unsub = UnsubmittedOverlappedIo::new(
                Arc::clone(&pipe),
                PipeOverlappedOp::WriteFile,
                Some(7),
                vec![0xAB; 64],
                true,
            )
            .expect("create overlapped");
            let mut_ptr: *mut OVERLAPPED = unsub.as_submit_overlapped_mut_ptr();
            let pending = unsub.into_pending();
            let const_ptr: *const OVERLAPPED = pending.as_overlapped_const_ptr();
            assert_eq!(mut_ptr as usize, const_ptr as usize);

            let ov_addr_before = pending.overlapped_addr();
            let buf_addr_before = pending.buffer_addr();

            // Attach AckIoQuarantineLease and verify zero drop/lease release while quarantined
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let g = match barrier.acquire_or_reject_before_shutdown(Instant::now()) {
                ShutdownBarrierRegistration::Admitted(g) => g,
                _ => panic!("admitted"),
            };
            let permit = cutoff
                .try_admit_ack_io(g.generation_id(), g.deadline())
                .unwrap();
            let lease = permit.into_quarantine_lease().unwrap();
            let mut active = ActiveOverlappedIo::new_non_ack(pending, None);
            active.io.as_mut().unwrap().attach_quarantine_lease(lease);

            let before_q = quarantine_len();
            active.quarantine("PENDING_IO_COMPLETION_UNCONFIRMED");
            assert_eq!(quarantine_len(), before_q + 1);
            assert_eq!(cutoff.ack_snapshot().quarantined_lease_count, 1);

            // Inspect last quarantined item without dropping/mutating it, verify fixed addresses
            {
                let q = quarantine_vec().lock().unwrap();
                let item = q.last().unwrap();
                assert_eq!(item.overlapped_addr(), ov_addr_before);
                assert_eq!(item.buffer_addr(), buf_addr_before);
            }

            // Remove test-created INVALID_HANDLE_VALUE entry cleanly after asserting invariants
            {
                let mut q = quarantine_vec().lock().unwrap();
                let removed = q.pop().unwrap();
                removed.zeroize_on_confirmed_drop();
            }
            assert_eq!(cutoff.ack_snapshot().quarantined_lease_count, 0);
            drop(g);
        }

        #[test]
        fn submitting_unwind_quarantines_and_publishes_outcome() {
            let coord = Arc::new(AckIoSubmissionCoordinator::new());
            let cutoff = Arc::new(LockFreeShutdownCutoff::new());
            let barrier = Arc::new(ShutdownAckBarrierController::new(Arc::clone(&cutoff)));
            let g = match barrier.acquire_or_reject_before_shutdown(Instant::now()) {
                ShutdownBarrierRegistration::Admitted(g) => g,
                _ => panic!("admitted"),
            };
            let permit = cutoff
                .try_admit_ack_io(g.generation_id(), g.deadline())
                .unwrap();
            let pipe = Arc::new(SharedPipeHandle {
                raw: INVALID_HANDLE_VALUE,
            });
            let unsub = UnsubmittedOverlappedIo::new(
                pipe,
                PipeOverlappedOp::WriteFile,
                None,
                vec![1, 2, 3],
                false,
            )
            .unwrap();
            let prep =
                PreparedAckIo::register(Arc::clone(&coord), AckIoOpKind::AckWrite, unsub, permit)
                    .unwrap();
            let submitting = prep.begin_submit().unwrap();
            let op_id = submitting.op_id();

            let before_q = quarantine_len();
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _hold = submitting;
                panic!("simulated panic in Submitting");
            }));
            assert!(res.is_err());
            assert_eq!(quarantine_len(), before_q + 1);
            let snap = coord.seal_submissions_and_snapshot();
            assert!(!snap.is_clean_sealed());
            assert_eq!(snap.submitting_count, 0);
            assert_eq!(snap.quarantined_count, 1);
            assert_eq!(
                snap.entry_phases.get(&op_id),
                Some(&AckIoOpPhase::Quarantined)
            );
            assert_eq!(cutoff.ack_snapshot().quarantined_lease_count, 1);

            coord.wait_cancel_and_retire(op_id);
            {
                let mut q = quarantine_vec().lock().unwrap();
                let removed = q.pop().unwrap();
                removed.zeroize_on_confirmed_drop();
            }
            assert!(coord.snapshot().is_clean_sealed());
            assert_eq!(cutoff.ack_snapshot().quarantined_lease_count, 0);
            let _ = AtomicUsize::new(0);
            drop(g);
        }
    }
}

#[cfg(windows)]
pub use win32_pipe::*;

#[cfg(not(windows))]
pub fn quarantine_len() -> usize {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_api_submission_classification_matches_blocker_j_win32_table() {
        // Common TRUE & ERROR_IO_PENDING
        assert_eq!(
            classify_submission_return(PipeOverlappedOp::WriteFile, 1, 0),
            SubmissionReturnClassification::CompletedImmediate
        );
        assert_eq!(
            classify_submission_return(PipeOverlappedOp::ReadFile, 1, 0),
            SubmissionReturnClassification::CompletedImmediate
        );
        assert_eq!(
            classify_submission_return(PipeOverlappedOp::WriteFile, 0, WIN32_ERROR_IO_PENDING),
            SubmissionReturnClassification::Pending
        );
        assert_eq!(
            classify_submission_return(PipeOverlappedOp::ReadFile, 0, WIN32_ERROR_IO_PENDING),
            SubmissionReturnClassification::Pending
        );

        // WriteFile terminal subset: {109, 232, 233}
        for code in [
            WIN32_ERROR_BROKEN_PIPE,
            WIN32_ERROR_NO_DATA,
            WIN32_ERROR_PIPE_NOT_CONNECTED,
        ] {
            assert_eq!(
                classify_submission_return(PipeOverlappedOp::WriteFile, 0, code),
                SubmissionReturnClassification::TerminalError(code)
            );
        }
        // WriteFile ERROR_HANDLE_EOF (38) & ERROR_OPERATION_ABORTED (995) MUST quarantine!
        assert!(matches!(
            classify_submission_return(PipeOverlappedOp::WriteFile, 0, WIN32_ERROR_HANDLE_EOF),
            SubmissionReturnClassification::QuarantineRequired { .. }
        ));
        assert_eq!(
            classify_submission_return(
                PipeOverlappedOp::WriteFile,
                0,
                WIN32_ERROR_OPERATION_ABORTED
            ),
            SubmissionReturnClassification::QuarantineRequired {
                win32_error: WIN32_ERROR_OPERATION_ABORTED,
                diagnostic_code: "PENDING_IO_SUBMIT_ABORTED_QUARANTINED",
            }
        );

        // ReadFile terminal subset: {109, 233, 38}
        for code in [
            WIN32_ERROR_BROKEN_PIPE,
            WIN32_ERROR_PIPE_NOT_CONNECTED,
            WIN32_ERROR_HANDLE_EOF,
        ] {
            assert_eq!(
                classify_submission_return(PipeOverlappedOp::ReadFile, 0, code),
                SubmissionReturnClassification::TerminalError(code)
            );
        }
        // ReadFile ERROR_NO_DATA (232) on PIPE_WAIT & ERROR_OPERATION_ABORTED (995) MUST quarantine!
        assert!(matches!(
            classify_submission_return(PipeOverlappedOp::ReadFile, 0, WIN32_ERROR_NO_DATA),
            SubmissionReturnClassification::QuarantineRequired { .. }
        ));
        assert_eq!(
            classify_submission_return(
                PipeOverlappedOp::ReadFile,
                0,
                WIN32_ERROR_OPERATION_ABORTED
            ),
            SubmissionReturnClassification::QuarantineRequired {
                win32_error: WIN32_ERROR_OPERATION_ABORTED,
                diagnostic_code: "PENDING_IO_SUBMIT_ABORTED_QUARANTINED",
            }
        );

        // Unclassified submit errors fail-closed to quarantine on both APIs
        assert!(matches!(
            classify_submission_return(PipeOverlappedOp::WriteFile, 0, 5),
            SubmissionReturnClassification::QuarantineRequired { win32_error: 5, .. }
        ));
        assert!(matches!(
            classify_submission_return(PipeOverlappedOp::ReadFile, 0, 6),
            SubmissionReturnClassification::QuarantineRequired { win32_error: 6, .. }
        ));
    }

    #[test]
    fn conservative_completion_classifier_excludes_pipe_connected_and_quarantines_unknowns() {
        assert_eq!(
            classify_overlapped_completion(PipeOverlappedOp::ConnectNamedPipe, 1, 0, 0),
            OverlappedCompletionOutcome::CompletedOk(0)
        );
        // 995 on an already-Pending completion probe IS CancelledConfirmed
        assert_eq!(
            classify_overlapped_completion(
                PipeOverlappedOp::WriteFile,
                0,
                0,
                WIN32_ERROR_OPERATION_ABORTED
            ),
            OverlappedCompletionOutcome::CancelledConfirmed
        );
        assert_eq!(
            classify_overlapped_completion(
                PipeOverlappedOp::ConnectNamedPipe,
                0,
                0,
                WIN32_ERROR_PIPE_CONNECTED
            ),
            OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(WIN32_ERROR_PIPE_CONNECTED)
        );
        assert_eq!(
            classify_overlapped_completion(
                PipeOverlappedOp::ReadFile,
                0,
                0,
                WIN32_ERROR_IO_INCOMPLETE
            ),
            OverlappedCompletionOutcome::StillPending(WIN32_ERROR_IO_INCOMPLETE)
        );
        assert_eq!(
            classify_overlapped_completion(
                PipeOverlappedOp::ConnectNamedPipe,
                0,
                0,
                WIN32_ERROR_BROKEN_PIPE
            ),
            OverlappedCompletionOutcome::CompletedWhitelistedErr(WIN32_ERROR_BROKEN_PIPE)
        );
        assert_eq!(
            classify_overlapped_completion(PipeOverlappedOp::WriteFile, 0, 0, 6),
            OverlappedCompletionOutcome::UnclassifiedErrorQuarantined(6)
        );
    }
}
