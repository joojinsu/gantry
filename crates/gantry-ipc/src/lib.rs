//! Mission 05 Phase B-2.2c Slice 1a & 1b IPC Foundation and Protocol Contracts.
//!
//! Provides platform-neutral wire versioning, unary_v1 handshake DTOs,
//! bounded length-prefixed framing, 256-bit session token primitives,
//! runtime metadata validation, fail-closed non-Windows platform stubs,
//! wire-safe error projection, typed client errors, Unary v1 operation catalog,
//! and non-blocking heavy-operation admission primitives.

pub mod admission;
pub mod client;
pub mod client_error;
pub mod discovery;
pub mod discovery_io;
pub mod dispatcher;
pub mod error;
pub mod framing;
pub mod platform;
pub mod platform_client;
pub mod protocol;
pub mod server;
pub mod token;
pub mod windows_pipe;

pub use admission::{
    AckIoAdmissionState, AckIoOpKind, AckIoOpPhase, AckIoPermit, AckIoQuarantineLease,
    AckIoRejectReason, AckIoSnapshot, AckIoSubmissionCoordinator, AckIoSubmissionSnapshot,
    ConnectionReject, ConnectionTier, ControlPlaneSlotBusy, ControlPlaneSlotGuard,
    GeneralExecutionBusy, GeneralExecutionLimiter, GeneralExecutionPermit, HeavyOpBusy,
    HeavyOpPermit, IpcHeavyOpLimiter, LockFreeShutdownCutoff, ProvisionalAckIoReservation,
    ServerAdmissionController, ShutdownAckBarrierController, ShutdownAckBarrierGuard,
    ShutdownBarrierRegistration, ShutdownGenerationRecord, ShutdownGenerationStatus,
    ACK_IO_SEALED_BIT, CONTROL_PLANE_RESERVED_SLOTS, IO_CANCEL_CONFIRM_TIMEOUT,
    MAX_CONCURRENT_CONNECTIONS, MAX_CONCURRENT_HEAVY_OPS, MAX_GENERAL_EXECUTIONS,
    MAX_STANDARD_CONNECTIONS, SHUTDOWN_ACK_BARRIER_BUDGET, SHUTDOWN_ACK_RECEIPT_TIMEOUT,
    SHUTDOWN_ACK_WRITE_TIMEOUT, TRANSPORT_STOP_WAIT_BUDGET,
};
pub use client::{
    LocalIpcClient, CLIENT_CONNECT_TIMEOUT, CLIENT_DEFAULT_READ_TIMEOUT, CLIENT_HANDSHAKE_TIMEOUT,
    CLIENT_SHUTDOWN_RECEIPT_WRITE_TIMEOUT, CLIENT_WRITE_TIMEOUT,
};
pub use client_error::{IpcClientError, IpcClientResult, IpcDispatchPhase, IpcLocalErrorCode};
pub use discovery::{
    expected_token_file_name, is_valid_profile_hash, RuntimeDaemonMode, RuntimeMetadata,
    MAX_RUNTIME_METADATA_BYTES, RUNTIME_METADATA_SCHEMA_VERSION,
};
pub use discovery_io::{
    publish_runtime_discovery, read_verified_discovery, remove_runtime_discovery,
    MAX_TOKEN_FILE_BYTES,
};
pub use dispatcher::{classify_wire_operation, DispatchResult, IpcDispatcher, PreParsedWireOp};
pub use error::{IpcFoundationError, IpcFoundationResult};
pub use framing::{
    read_frame, read_frame_with_limit, read_secret_frame, write_frame, FrameMode,
    ZeroizingFrameBuffer, FRAME_HEADER_BYTES, MAX_POST_AUTH_FRAME_BYTES, MAX_PRE_AUTH_FRAME_BYTES,
};
pub use platform::{
    named_pipe_platform_support, require_named_pipe_support_for,
    require_windows_named_pipe_support, NamedPipePlatformSupport,
};
pub use platform_client::DaemonPlatformClient;
pub use protocol::operations::{
    IpcShutdownAckReceipt, IpcWireRequestEnvelope, ShutdownAckReceiptKind,
    MAX_SHUTDOWN_ACK_RECEIPT_BYTES,
};
pub use protocol::{
    classify_platform_api_operation, evaluate_handshake, is_unspecified_fallback_code,
    negotiate_version, project_app_error_to_wire, DeferredEventPushOperation, EnginePingResponse,
    EngineShutdownAck, EngineStatusSnapshot, ExcludedAsyncJobOperation, HandshakeAck,
    HandshakeRejectCode, HandshakeRequest, HandshakeServerContext, IpcActorContext, IpcCapability,
    IpcClientKind, IpcDaemonState, IpcDiagnosticSeverity, IpcErrorCategory, IpcErrorCode,
    IpcOperation, IpcOperationClass, IpcRequestEnvelope, IpcResponseEnvelope, IpcSafeEntityKind,
    IpcSafeErrorDetails, IpcSafeErrorEnvelope, IpcSafeValidationCode, IpcShutdownMode,
    IpcValidationCode, PlatformApiDisposition, ProtocolVersion, ALL_IPC_ERROR_CATEGORIES,
    CURRENT_PROTOCOL_VERSION, MAX_SAFE_DIAGNOSTIC_POSITION, MAX_SAFE_ERROR_SUMMARY_BYTES,
    MAX_SAFE_VALIDATION_DIAGNOSTICS,
};
pub use server::{
    evaluate_teardown_clean, AcceptAndWorkerRegistry, RegistrySnapshot, TeardownReport,
    ThreadCompletionGuard, WindowsNamedPipeTransportHook, WorkerLaunchReservation, WorkerSlotPhase,
};
pub use token::{
    constant_time_eq_32, zeroize_bytes, SessionToken, SESSION_TOKEN_BYTES, SESSION_TOKEN_HEX_LEN,
};
pub use windows_pipe::{
    classify_overlapped_completion, classify_submission_return, ConnectSubmitOutcome,
    OverlappedCompletionOutcome, PipeIoError, PipeOverlappedOp, SubmissionReturnClassification,
};
