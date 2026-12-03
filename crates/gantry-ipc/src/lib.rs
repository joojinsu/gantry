//! Mission 05 Phase B-2.2c Slice 1a & 1b IPC Foundation and Protocol Contracts.
//!
//! Provides platform-neutral wire versioning, unary_v1 handshake DTOs,
//! bounded length-prefixed framing, 256-bit session token primitives,
//! runtime metadata validation, fail-closed non-Windows platform stubs,
//! wire-safe error projection, typed client errors, Unary v1 operation catalog,
//! and non-blocking heavy-operation admission primitives.

pub mod admission;
pub mod client_error;
pub mod discovery;
pub mod error;
pub mod framing;
pub mod platform;
pub mod protocol;
pub mod token;

pub use admission::{
    HeavyOpBusy, HeavyOpPermit, IpcHeavyOpLimiter, CONTROL_PLANE_RESERVED_SLOTS,
    MAX_CONCURRENT_HEAVY_OPS,
};
pub use client_error::{IpcClientError, IpcClientResult, IpcDispatchPhase, IpcLocalErrorCode};
pub use discovery::{
    expected_token_file_name, is_valid_profile_hash, RuntimeDaemonMode, RuntimeMetadata,
    MAX_RUNTIME_METADATA_BYTES, RUNTIME_METADATA_SCHEMA_VERSION,
};
pub use error::{IpcFoundationError, IpcFoundationResult};
pub use framing::{
    read_frame, read_frame_with_limit, read_secret_frame, write_frame, FrameMode,
    ZeroizingFrameBuffer, FRAME_HEADER_BYTES, MAX_POST_AUTH_FRAME_BYTES, MAX_PRE_AUTH_FRAME_BYTES,
};
pub use platform::{
    named_pipe_platform_support, require_named_pipe_support_for,
    require_windows_named_pipe_support, NamedPipePlatformSupport,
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
pub use token::{
    constant_time_eq_32, zeroize_bytes, SessionToken, SESSION_TOKEN_BYTES, SESSION_TOKEN_HEX_LEN,
};
