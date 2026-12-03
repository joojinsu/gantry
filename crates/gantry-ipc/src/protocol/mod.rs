pub mod handshake;
pub mod operations;
pub mod safe_error;
pub mod version;

pub use handshake::{
    evaluate_handshake, HandshakeAck, HandshakeRejectCode, HandshakeRequest,
    HandshakeServerContext, IpcCapability, IpcClientKind, IpcDaemonState,
};
pub use operations::{
    classify_platform_api_operation, DeferredEventPushOperation, EnginePingResponse,
    EngineShutdownAck, EngineStatusSnapshot, ExcludedAsyncJobOperation, IpcActorContext,
    IpcOperation, IpcOperationClass, IpcRequestEnvelope, IpcResponseEnvelope, IpcShutdownMode,
    PlatformApiDisposition,
};
pub use safe_error::{
    is_unspecified_fallback_code, project_app_error_to_wire, IpcDiagnosticSeverity,
    IpcErrorCategory, IpcErrorCode, IpcSafeEntityKind, IpcSafeErrorDetails, IpcSafeErrorEnvelope,
    IpcSafeValidationCode, IpcValidationCode, ALL_IPC_ERROR_CATEGORIES,
    MAX_SAFE_DIAGNOSTIC_POSITION, MAX_SAFE_ERROR_SUMMARY_BYTES, MAX_SAFE_VALIDATION_DIAGNOSTICS,
};
pub use version::{negotiate_version, ProtocolVersion, CURRENT_PROTOCOL_VERSION};
