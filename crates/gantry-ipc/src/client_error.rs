use gantry_app::AppError;

use crate::protocol::operations::IpcOperation;
use crate::protocol::safe_error::{
    IpcErrorCategory, IpcErrorCode, IpcSafeErrorDetails, IpcSafeErrorEnvelope,
};

/// Request dispatch certainty phase exposed to IPC callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IpcDispatchPhase {
    NotDispatched,
    DispatchedOutcomeUnknown,
    ResponseReceived,
}

/// Closed local transport/protocol/security error classification inside `IpcClientError`.
///
/// Never embeds raw OS error messages, paths, or secret material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IpcLocalErrorCode {
    PipeNotFound,
    PipeConnectBusy,
    ConnectTimeout,
    RuntimeMetadataInvalid,
    TokenUnavailable,
    HandshakeRejected,
    PeerIdentityVerificationFailed,
    WriteBeforeDispatchFailed,
    ResponseReadTimeout,
    PipeDisconnectedAfterDispatch,
    FrameEncodingInvalid,
    FrameDecodingInvalid,
    UnexpectedResponsePayload,
}

impl IpcLocalErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PipeNotFound => "IPC_PIPE_NOT_FOUND",
            Self::PipeConnectBusy => "IPC_PIPE_CONNECT_BUSY",
            Self::ConnectTimeout => "IPC_CONNECT_TIMEOUT",
            Self::RuntimeMetadataInvalid => "IPC_RUNTIME_METADATA_INVALID",
            Self::TokenUnavailable => "IPC_TOKEN_UNAVAILABLE",
            Self::HandshakeRejected => "IPC_HANDSHAKE_REJECTED",
            Self::PeerIdentityVerificationFailed => "IPC_PEER_IDENTITY_VERIFICATION_FAILED",
            Self::WriteBeforeDispatchFailed => "IPC_WRITE_BEFORE_DISPATCH_FAILED",
            Self::ResponseReadTimeout => "IPC_RESPONSE_READ_TIMEOUT",
            Self::PipeDisconnectedAfterDispatch => "IPC_PIPE_DISCONNECTED_AFTER_DISPATCH",
            Self::FrameEncodingInvalid => "IPC_FRAME_ENCODING_INVALID",
            Self::FrameDecodingInvalid => "IPC_FRAME_DECODING_INVALID",
            Self::UnexpectedResponsePayload => "IPC_UNEXPECTED_RESPONSE_PAYLOAD",
        }
    }

    pub const fn summary(self) -> &'static str {
        match self {
            Self::PipeNotFound => "daemon named pipe endpoint was not found",
            Self::PipeConnectBusy => "daemon named pipe endpoint is temporarily busy",
            Self::ConnectTimeout => "timed out connecting to daemon named pipe",
            Self::RuntimeMetadataInvalid => "daemon runtime discovery metadata is invalid",
            Self::TokenUnavailable => "daemon session token could not be loaded",
            Self::HandshakeRejected => "daemon rejected the IPC handshake",
            Self::PeerIdentityVerificationFailed => "daemon peer OS identity verification failed",
            Self::WriteBeforeDispatchFailed => "IPC request failed before dispatch to daemon",
            Self::ResponseReadTimeout => "timed out waiting for daemon IPC response after dispatch",
            Self::PipeDisconnectedAfterDispatch => {
                "IPC connection closed after request dispatch before response"
            }
            Self::FrameEncodingInvalid => "failed to encode bounded IPC frame",
            Self::FrameDecodingInvalid => "received malformed IPC frame or envelope",
            Self::UnexpectedResponsePayload => "received incompatible IPC response payload",
        }
    }
}

/// Primary typed result for `LocalIpcClient` operations (`VAL-OQ-01`).
pub type IpcClientResult<T> = Result<T, IpcClientError>;

/// Primary client-side IPC error boundary preserving `retryable`, `outcome_unknown`, and
/// dispatch phase without loss across `PlatformApi` conversions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcClientError {
    /// A valid [`IpcSafeErrorEnvelope`] was received from the daemon (`phase == ResponseReceived`).
    Remote(IpcSafeErrorEnvelope),

    /// Transport or discovery failed prior to full request write (`phase == NotDispatched`).
    TransportBeforeDispatch {
        code: IpcLocalErrorCode,
        retryable: bool,
    },

    /// Transport failed/timed out after request dispatch (`phase == DispatchedOutcomeUnknown`).
    ///
    /// Mutations without explicit persistent-idempotency support ALWAYS report `retryable() == false`.
    TransportAfterDispatch {
        code: IpcLocalErrorCode,
        is_query: bool,
        idempotency_key_present: bool,
        operation_supports_persistent_idempotency: bool,
    },

    /// Frame/protocol violation detected locally; never retryable.
    ProtocolViolation {
        code: IpcLocalErrorCode,
        after_dispatch: bool,
    },

    /// Peer OS identity / token / handshake security failure; never retryable.
    SecurityRejected { code: IpcLocalErrorCode },

    /// Requested operation is unsupported in Unary v1 (for example B-2.2d `async_jobs_v1`).
    UnsupportedOperation { code: IpcErrorCode },
}

impl IpcClientError {
    /// Constructs a `TransportAfterDispatch` error from the dispatched [`IpcOperation`] and
    /// whether the caller supplied a non-empty persistent idempotency key.
    pub fn transport_after_dispatch(
        code: IpcLocalErrorCode,
        operation: IpcOperation,
        idempotency_key_present: bool,
    ) -> Self {
        Self::TransportAfterDispatch {
            code,
            is_query: operation.is_query(),
            idempotency_key_present,
            operation_supports_persistent_idempotency: operation.supports_persistent_idempotency(),
        }
    }

    pub fn async_job_api_required() -> Self {
        Self::UnsupportedOperation {
            code: IpcErrorCode::IpcAsyncJobApiRequired,
        }
    }

    /// Returns the deterministic dispatch certainty phase implied by this variant.
    pub const fn phase(&self) -> IpcDispatchPhase {
        match self {
            Self::Remote(_) => IpcDispatchPhase::ResponseReceived,
            Self::TransportBeforeDispatch { .. }
            | Self::SecurityRejected { .. }
            | Self::UnsupportedOperation { .. } => IpcDispatchPhase::NotDispatched,
            Self::TransportAfterDispatch { .. } => IpcDispatchPhase::DispatchedOutcomeUnknown,
            Self::ProtocolViolation { after_dispatch, .. } => {
                if *after_dispatch {
                    IpcDispatchPhase::DispatchedOutcomeUnknown
                } else {
                    IpcDispatchPhase::NotDispatched
                }
            }
        }
    }

    /// Advisory retryability signal enforcing zero automatic retry for non-idempotent
    /// post-dispatch mutations.
    pub const fn retryable(&self) -> bool {
        match self {
            Self::Remote(env) => env.retryable,
            Self::TransportBeforeDispatch { retryable, .. } => *retryable,
            Self::TransportAfterDispatch {
                is_query,
                idempotency_key_present,
                operation_supports_persistent_idempotency,
                ..
            } => {
                *is_query
                    || (*idempotency_key_present && *operation_supports_persistent_idempotency)
            }
            Self::ProtocolViolation { .. }
            | Self::SecurityRejected { .. }
            | Self::UnsupportedOperation { .. } => false,
        }
    }

    /// Returns `true` whenever server-side mutation completion or rollback is uncertain.
    pub const fn outcome_unknown(&self) -> bool {
        match self {
            Self::Remote(env) => env.outcome_unknown,
            Self::TransportBeforeDispatch { .. }
            | Self::SecurityRejected { .. }
            | Self::UnsupportedOperation { .. } => false,
            Self::TransportAfterDispatch { .. } => true,
            Self::ProtocolViolation { after_dispatch, .. } => *after_dispatch,
        }
    }

    /// Matches existing `AppError::exit_code()` CLI semantics (2, 3, 4, or 1).
    pub const fn cli_exit_code(&self) -> u8 {
        match self {
            Self::Remote(env) => match env.category {
                IpcErrorCategory::ValidationFailed => 2,
                IpcErrorCategory::PolicyViolation | IpcErrorCategory::ApprovalError => 3,
                IpcErrorCategory::Conflict => 4,
                IpcErrorCategory::Domain
                | IpcErrorCategory::Storage
                | IpcErrorCategory::Filesystem
                | IpcErrorCategory::Configuration
                | IpcErrorCategory::NotFound
                | IpcErrorCategory::Protocol
                | IpcErrorCategory::Security
                | IpcErrorCategory::Admission
                | IpcErrorCategory::UnsupportedOperation => 1,
            },
            Self::SecurityRejected { .. } => 3,
            Self::TransportBeforeDispatch { .. }
            | Self::TransportAfterDispatch { .. }
            | Self::ProtocolViolation { .. }
            | Self::UnsupportedOperation { .. } => 1,
        }
    }

    /// Narrow display and CLI `exit_code()` compatibility projection only.
    ///
    /// - Callers MUST NOT derive retry decisions or `outcome_unknown` from this return value.
    /// - Never fabricates `AppError::NotFound { id: "" }` when `opaque_id` is `None`.
    pub fn to_legacy_display_app_error(&self) -> AppError {
        match self {
            Self::Remote(env) => match env.category {
                IpcErrorCategory::ValidationFailed => AppError::ValidationFailed {
                    message: env.summary.clone(),
                    diagnostics: Vec::new(),
                },
                IpcErrorCategory::PolicyViolation => AppError::PolicyViolation {
                    rule: env.code.as_str().to_string(),
                    message: env.summary.clone(),
                },
                IpcErrorCategory::ApprovalError => AppError::ApprovalError {
                    message: env.summary.clone(),
                },
                IpcErrorCategory::Conflict => AppError::Conflict {
                    kind: env.code.as_str().to_string(),
                    message: env.summary.clone(),
                },
                IpcErrorCategory::Storage => AppError::Storage {
                    operation: env.code.as_str().to_string(),
                    message: env.summary.clone(),
                },
                IpcErrorCategory::Filesystem => AppError::Filesystem {
                    operation: env.code.as_str().to_string(),
                    message: env.summary.clone(),
                },
                IpcErrorCategory::Configuration => AppError::Configuration {
                    message: env.summary.clone(),
                },
                IpcErrorCategory::NotFound => match &env.details {
                    Some(IpcSafeErrorDetails::OpaqueEntityRef {
                        entity,
                        opaque_id: Some(id),
                    }) => AppError::NotFound {
                        entity: entity.as_display_name().to_string(),
                        id: id.clone(),
                    },
                    _ => AppError::Domain {
                        message: env.summary.clone(),
                    },
                },
                IpcErrorCategory::Domain
                | IpcErrorCategory::Protocol
                | IpcErrorCategory::Security
                | IpcErrorCategory::Admission
                | IpcErrorCategory::UnsupportedOperation => AppError::Domain {
                    message: env.summary.clone(),
                },
            },
            Self::SecurityRejected { code } => AppError::PolicyViolation {
                rule: code.as_str().to_string(),
                message: code.summary().to_string(),
            },
            Self::TransportBeforeDispatch { code, .. }
            | Self::TransportAfterDispatch { code, .. }
            | Self::ProtocolViolation { code, .. } => AppError::Domain {
                message: code.summary().to_string(),
            },
            Self::UnsupportedOperation { code } => AppError::Domain {
                message: match code {
                    IpcErrorCode::IpcAsyncJobApiRequired => {
                        "operation requires async job API in a later protocol revision".to_string()
                    }
                    IpcErrorCode::IpcUnsupportedCapability => {
                        "operation requires an unsupported IPC capability".to_string()
                    }
                    other => format!("unsupported IPC operation: {}", other.as_str()),
                },
            },
        }
    }
}
