use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gantry_adapters::ProfileIdentity;

use crate::client_error::{IpcClientError, IpcClientResult, IpcLocalErrorCode};
use crate::discovery::RuntimeMetadata;
use crate::discovery_io::read_verified_discovery;
use crate::framing::{FRAME_HEADER_BYTES, MAX_POST_AUTH_FRAME_BYTES, MAX_PRE_AUTH_FRAME_BYTES};
use crate::protocol::handshake::{HandshakeAck, HandshakeRequest, IpcCapability, IpcClientKind};
use crate::protocol::operations::{
    EnginePingResponse, EngineShutdownAck, EngineStatusSnapshot, ExcludedAsyncJobOperation,
    IpcActorContext, IpcOperation, IpcRequestEnvelope, IpcResponseEnvelope, IpcShutdownAckReceipt,
    IpcShutdownMode, ShutdownAckReceiptKind, MAX_SHUTDOWN_ACK_RECEIPT_BYTES,
};
use crate::protocol::version::CURRENT_PROTOCOL_VERSION;
use crate::token::SessionToken;

pub const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_millis(3_000);
pub const CLIENT_HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(2_000);
pub const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_millis(10_000);
pub const CLIENT_DEFAULT_READ_TIMEOUT: Duration = Duration::from_millis(30_000);
pub const CLIENT_SHUTDOWN_RECEIPT_WRITE_TIMEOUT: Duration = Duration::from_millis(400);

#[cfg(windows)]
mod win_client {
    use super::*;
    use crate::windows_pipe::{
        open_client_pipe, read_frame_overlapped, write_frame_overlapped, PipeIoError,
        SharedPipeHandle,
    };

    /// Primary typed Windows Named Pipe IPC client exposing `IpcClientResult<T>` everywhere.
    /// Does NOT implement `PlatformApi` (deferred to B-2.3a CLI / B-2.3b Desktop cutovers).
    pub struct LocalIpcClient {
        pipe: Arc<SharedPipeHandle>,
        client_kind: IpcClientKind,
        server_metadata: RuntimeMetadata,
        handshake_ack: HandshakeAck,
        next_req_seq: AtomicU64,
    }

    impl LocalIpcClient {
        pub fn connect_for_identity(
            identity: &ProfileIdentity,
            client_kind: IpcClientKind,
            client_version: impl Into<String>,
            client_id: impl Into<String>,
        ) -> IpcClientResult<Self> {
            let (meta, token) = read_verified_discovery(identity)?;
            Self::connect_with_discovery(
                meta,
                token,
                client_kind,
                client_version.into(),
                client_id.into(),
            )
        }

        pub fn connect_with_discovery(
            meta: RuntimeMetadata,
            token: SessionToken,
            client_kind: IpcClientKind,
            client_version: String,
            client_id: String,
        ) -> IpcClientResult<Self> {
            let pipe =
                open_client_pipe(&meta.pipe_name, CLIENT_CONNECT_TIMEOUT).map_err(|e| match e {
                    PipeIoError::Timeout => IpcClientError::TransportBeforeDispatch {
                        code: IpcLocalErrorCode::ConnectTimeout,
                        retryable: true,
                    },
                    PipeIoError::SecurityRejected(_) => IpcClientError::SecurityRejected {
                        code: IpcLocalErrorCode::PeerIdentityVerificationFailed,
                    },
                    PipeIoError::Disconnected(_) => IpcClientError::TransportBeforeDispatch {
                        code: IpcLocalErrorCode::PipeNotFound,
                        retryable: false,
                    },
                    _ => IpcClientError::TransportBeforeDispatch {
                        code: IpcLocalErrorCode::PipeConnectBusy,
                        retryable: true,
                    },
                })?;

            let req = HandshakeRequest {
                protocol_version: CURRENT_PROTOCOL_VERSION,
                profile_hash: meta.profile_hash.clone(),
                session_token: token,
                client_kind,
                client_version,
                client_id,
                capabilities: vec![
                    IpcCapability::UnaryV1.as_str().to_string(),
                    IpcCapability::AsyncJobsV1.as_str().to_string(),
                ],
            };
            let json = serde_json::to_vec(&req).map_err(|_| IpcClientError::ProtocolViolation {
                code: IpcLocalErrorCode::FrameEncodingInvalid,
                after_dispatch: false,
            })?;
            write_frame_overlapped(
                &pipe,
                &json,
                MAX_PRE_AUTH_FRAME_BYTES,
                CLIENT_HANDSHAKE_TIMEOUT,
                None,
                None,
            )
            .map_err(|e| match e {
                PipeIoError::FrameTooLarge { .. } | PipeIoError::MalformedFrameLength(_) => {
                    IpcClientError::ProtocolViolation {
                        code: IpcLocalErrorCode::FrameEncodingInvalid,
                        after_dispatch: false,
                    }
                }
                _ => IpcClientError::TransportBeforeDispatch {
                    code: IpcLocalErrorCode::WriteBeforeDispatchFailed,
                    retryable: true,
                },
            })?;

            let ack_raw = read_frame_overlapped(
                &pipe,
                MAX_PRE_AUTH_FRAME_BYTES,
                CLIENT_HANDSHAKE_TIMEOUT,
                None,
                None,
            )
            .map_err(|e| match e {
                PipeIoError::SecurityRejected(_) => IpcClientError::SecurityRejected {
                    code: IpcLocalErrorCode::PeerIdentityVerificationFailed,
                },
                PipeIoError::FrameTooLarge { .. } | PipeIoError::MalformedFrameLength(_) => {
                    IpcClientError::ProtocolViolation {
                        code: IpcLocalErrorCode::FrameDecodingInvalid,
                        after_dispatch: false,
                    }
                }
                _ => IpcClientError::SecurityRejected {
                    code: IpcLocalErrorCode::HandshakeRejected,
                },
            })?;

            let ack: HandshakeAck = serde_json::from_slice(&ack_raw).map_err(|_| {
                IpcClientError::ProtocolViolation {
                    code: IpcLocalErrorCode::FrameDecodingInvalid,
                    after_dispatch: false,
                }
            })?;
            match &ack {
                HandshakeAck::Accepted { .. } => {}
                HandshakeAck::Rejected { .. } => {
                    return Err(IpcClientError::SecurityRejected {
                        code: IpcLocalErrorCode::HandshakeRejected,
                    });
                }
            }

            Ok(Self {
                pipe,
                client_kind,
                server_metadata: meta,
                handshake_ack: ack,
                next_req_seq: AtomicU64::new(1),
            })
        }

        pub fn server_metadata(&self) -> &RuntimeMetadata {
            &self.server_metadata
        }

        pub fn handshake_ack(&self) -> &HandshakeAck {
            &self.handshake_ack
        }

        pub const fn client_kind(&self) -> IpcClientKind {
            self.client_kind
        }

        pub fn engine_ping(
            &mut self,
            actor: IpcActorContext,
        ) -> IpcClientResult<EnginePingResponse> {
            let corr = gantry_domain::CorrelationId::new().to_string();
            self.call(
                IpcOperation::EnginePing,
                actor,
                corr,
                None,
                &serde_json::json!({}),
            )
        }

        pub fn engine_status(
            &mut self,
            actor: IpcActorContext,
        ) -> IpcClientResult<EngineStatusSnapshot> {
            let corr = gantry_domain::CorrelationId::new().to_string();
            self.call(
                IpcOperation::EngineStatus,
                actor,
                corr,
                None,
                &serde_json::json!({}),
            )
        }

        /// Executes `engine_shutdown` and sends best-effort `IpcShutdownAckReceipt` strictly
        /// AFTER validating `EngineShutdownAck` via `AUD-S1B-03`. Receipt write failure never
        /// invalidates an already-validated `Ok(ack)`.
        pub fn engine_shutdown(
            &mut self,
            actor: IpcActorContext,
            mode: IpcShutdownMode,
        ) -> IpcClientResult<EngineShutdownAck> {
            let corr = gantry_domain::CorrelationId::new().to_string();
            let req_id = format!("req_{}", self.next_req_seq.fetch_add(1, Ordering::Relaxed));
            let ack: EngineShutdownAck = self.call_with_req_id(
                IpcOperation::EngineShutdown,
                actor,
                req_id.clone(),
                corr.clone(),
                None,
                &mode,
            )?;

            if ack.accepted {
                let receipt = IpcShutdownAckReceipt {
                    control_kind: ShutdownAckReceiptKind::ShutdownAckReceipt,
                    protocol_version: CURRENT_PROTOCOL_VERSION,
                    request_id: req_id,
                    correlation_id: corr,
                };
                if let Ok(bytes) = serde_json::to_vec(&receipt) {
                    let _ = write_frame_overlapped(
                        &self.pipe,
                        &bytes,
                        MAX_SHUTDOWN_ACK_RECEIPT_BYTES,
                        CLIENT_SHUTDOWN_RECEIPT_WRITE_TIMEOUT,
                        None,
                        None,
                    );
                }
            }
            Ok(ack)
        }

        pub fn call_excluded_async_job_op(
            &self,
            _op: ExcludedAsyncJobOperation,
        ) -> IpcClientResult<()> {
            Err(IpcClientError::async_job_api_required())
        }

        pub fn call<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
            &mut self,
            op: IpcOperation,
            actor: IpcActorContext,
            correlation_id: impl Into<String>,
            idempotency_key: Option<&str>,
            params: &Req,
        ) -> IpcClientResult<Resp> {
            let req_id = format!("req_{}", self.next_req_seq.fetch_add(1, Ordering::Relaxed));
            self.call_with_req_id(
                op,
                actor,
                req_id,
                correlation_id.into(),
                idempotency_key,
                params,
            )
        }

        fn call_with_req_id<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
            &mut self,
            op: IpcOperation,
            actor: IpcActorContext,
            request_id: String,
            correlation_id: String,
            idempotency_key: Option<&str>,
            params: &Req,
        ) -> IpcClientResult<Resp> {
            let idemp_present = idempotency_key.is_some_and(|k| !k.trim().is_empty());
            let payload =
                serde_json::to_value(params).map_err(|_| IpcClientError::ProtocolViolation {
                    code: IpcLocalErrorCode::FrameEncodingInvalid,
                    after_dispatch: false,
                })?;
            let env = IpcRequestEnvelope {
                protocol_version: CURRENT_PROTOCOL_VERSION,
                request_id: request_id.clone(),
                correlation_id: correlation_id.clone(),
                idempotency_key: idempotency_key.map(ToOwned::to_owned),
                actor,
                operation: op,
                payload,
            };
            let wire_bytes =
                serde_json::to_vec(&env).map_err(|_| IpcClientError::ProtocolViolation {
                    code: IpcLocalErrorCode::FrameEncodingInvalid,
                    after_dispatch: false,
                })?;
            if wire_bytes.len() > MAX_POST_AUTH_FRAME_BYTES {
                return Err(IpcClientError::ProtocolViolation {
                    code: IpcLocalErrorCode::FrameEncodingInvalid,
                    after_dispatch: false,
                });
            }

            write_frame_overlapped(
                &self.pipe,
                &wire_bytes,
                MAX_POST_AUTH_FRAME_BYTES,
                CLIENT_WRITE_TIMEOUT,
                None,
                None,
            )
            .map_err(|e| match e {
                PipeIoError::FrameTooLarge { .. } | PipeIoError::MalformedFrameLength(_) => {
                    IpcClientError::ProtocolViolation {
                        code: IpcLocalErrorCode::FrameEncodingInvalid,
                        after_dispatch: false,
                    }
                }
                _ => IpcClientError::TransportBeforeDispatch {
                    code: IpcLocalErrorCode::WriteBeforeDispatchFailed,
                    retryable: true,
                },
            })?;

            // Dispatch boundary crossed: every post-write failure MUST preserve DispatchedOutcomeUnknown.
            let resp_bytes = read_frame_overlapped(
                &self.pipe,
                MAX_POST_AUTH_FRAME_BYTES,
                CLIENT_DEFAULT_READ_TIMEOUT,
                None,
                None,
            )
            .map_err(|e| match e {
                PipeIoError::Timeout => IpcClientError::transport_after_dispatch(
                    IpcLocalErrorCode::ResponseReadTimeout,
                    op,
                    idemp_present,
                ),
                PipeIoError::FrameTooLarge { .. } | PipeIoError::MalformedFrameLength(_) => {
                    IpcClientError::ProtocolViolation {
                        code: IpcLocalErrorCode::FrameDecodingInvalid,
                        after_dispatch: true,
                    }
                }
                _ => IpcClientError::transport_after_dispatch(
                    IpcLocalErrorCode::PipeDisconnectedAfterDispatch,
                    op,
                    idemp_present,
                ),
            })?;

            let resp_env: IpcResponseEnvelope =
                serde_json::from_slice(&resp_bytes).map_err(|_| {
                    IpcClientError::ProtocolViolation {
                        code: IpcLocalErrorCode::FrameDecodingInvalid,
                        after_dispatch: true,
                    }
                })?;
            // AUD-S1B-03 strict response invariant validation BEFORE application delivery.
            let payload_val = resp_env.validate_and_into_result(&request_id, &correlation_id)?;
            serde_json::from_value::<Resp>(payload_val).map_err(|_| {
                IpcClientError::ProtocolViolation {
                    code: IpcLocalErrorCode::UnexpectedResponsePayload,
                    after_dispatch: true,
                }
            })
        }

        /// Sends a raw pre-built request frame for low-level integration testing (e.g., wrong op strings).
        pub fn send_raw_post_auth_bytes(&mut self, wire_bytes: &[u8]) -> IpcClientResult<Vec<u8>> {
            if wire_bytes.len() > MAX_POST_AUTH_FRAME_BYTES {
                return Err(IpcClientError::ProtocolViolation {
                    code: IpcLocalErrorCode::FrameEncodingInvalid,
                    after_dispatch: false,
                });
            }
            write_frame_overlapped(
                &self.pipe,
                wire_bytes,
                MAX_POST_AUTH_FRAME_BYTES,
                CLIENT_WRITE_TIMEOUT,
                None,
                None,
            )
            .map_err(|_| IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::WriteBeforeDispatchFailed,
                retryable: true,
            })?;
            read_frame_overlapped(
                &self.pipe,
                MAX_POST_AUTH_FRAME_BYTES,
                CLIENT_DEFAULT_READ_TIMEOUT,
                None,
                None,
            )
            .map_err(|_| IpcClientError::TransportAfterDispatch {
                code: IpcLocalErrorCode::PipeDisconnectedAfterDispatch,
                is_query: false,
                idempotency_key_present: false,
                operation_supports_persistent_idempotency: false,
            })
        }
    }

    pub fn open_raw_client_pipe_for_test(
        pipe_name: &str,
        timeout: Duration,
    ) -> Result<Arc<SharedPipeHandle>, crate::windows_pipe::PipeIoError> {
        open_client_pipe(pipe_name, timeout)
    }

    pub fn write_raw_bytes_for_test(
        pipe: &Arc<SharedPipeHandle>,
        raw_bytes: &[u8],
    ) -> Result<(), crate::windows_pipe::PipeIoError> {
        let len = raw_bytes.len();
        let _ = (FRAME_HEADER_BYTES, len);
        write_frame_overlapped(
            pipe,
            raw_bytes,
            MAX_POST_AUTH_FRAME_BYTES,
            CLIENT_WRITE_TIMEOUT,
            None,
            None,
        )
    }
}

#[cfg(windows)]
pub use win_client::{open_raw_client_pipe_for_test, write_raw_bytes_for_test, LocalIpcClient};

#[cfg(not(windows))]
pub struct LocalIpcClient;

#[cfg(not(windows))]
impl LocalIpcClient {
    pub fn connect_for_identity(
        _identity: &ProfileIdentity,
        _client_kind: IpcClientKind,
        _client_version: impl Into<String>,
        _client_id: impl Into<String>,
    ) -> IpcClientResult<Self> {
        Err(IpcClientError::TransportBeforeDispatch {
            code: IpcLocalErrorCode::PipeNotFound,
            retryable: false,
        })
    }

    pub fn call<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
        &mut self,
        _op: IpcOperation,
        _actor: IpcActorContext,
        _correlation_id: impl Into<String>,
        _idempotency_key: Option<&str>,
        _params: &Req,
    ) -> IpcClientResult<Resp> {
        Err(IpcClientError::TransportBeforeDispatch {
            code: IpcLocalErrorCode::PipeNotFound,
            retryable: false,
        })
    }

    pub fn engine_status(
        &mut self,
        _actor: IpcActorContext,
    ) -> IpcClientResult<EngineStatusSnapshot> {
        Err(IpcClientError::TransportBeforeDispatch {
            code: IpcLocalErrorCode::PipeNotFound,
            retryable: false,
        })
    }

    pub fn engine_shutdown(
        &mut self,
        _actor: IpcActorContext,
        _mode: IpcShutdownMode,
    ) -> IpcClientResult<EngineShutdownAck> {
        Err(IpcClientError::TransportBeforeDispatch {
            code: IpcLocalErrorCode::PipeNotFound,
            retryable: false,
        })
    }
}

// Assert client handle safety.
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<LocalIpcClient>();
};
