use std::fmt;

use serde::{Deserialize, Serialize};

use crate::discovery::is_valid_profile_hash;
use crate::framing::MAX_POST_AUTH_FRAME_BYTES;
use crate::protocol::version::{negotiate_version, ProtocolVersion};
use crate::token::SessionToken;

const MAX_CLIENT_VERSION_LEN: usize = 64;
const MAX_CLIENT_ID_LEN: usize = 128;
const MAX_CAPABILITIES_COUNT: usize = 16;

/// Typed IPC capabilities supported by the local engine daemon (`unary_v1` + `async_jobs_v1`).
///
/// `event_push_v1` remains deferred outside this revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IpcCapability {
    #[serde(rename = "unary_v1")]
    UnaryV1,
    #[serde(rename = "async_jobs_v1")]
    AsyncJobsV1,
}

impl IpcCapability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnaryV1 => "unary_v1",
            Self::AsyncJobsV1 => "async_jobs_v1",
        }
    }

    pub fn parse_supported(raw: &str) -> Option<Self> {
        match raw {
            "unary_v1" => Some(Self::UnaryV1),
            "async_jobs_v1" => Some(Self::AsyncJobsV1),
            _ => None,
        }
    }
}

/// Authenticated client kind declared in `HandshakeRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcClientKind {
    Cli,
    Desktop,
}

/// Safe daemon lifecycle state summary returned in `HandshakeAck::Accepted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcDaemonState {
    Starting,
    Recovering,
    Ready,
    Draining,
    Stopped,
    FailedClosed,
}

/// Initial client handshake request sent immediately after pipe connection.
///
/// Rejects unknown wire fields (`deny_unknown_fields`), omits `Clone` to minimize secret copies,
/// and redacts `session_token` in `Debug`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandshakeRequest {
    pub protocol_version: ProtocolVersion,
    pub profile_hash: String,
    pub session_token: SessionToken,
    pub client_kind: IpcClientKind,
    pub client_version: String,
    pub client_id: String,
    pub capabilities: Vec<String>,
}

impl fmt::Debug for HandshakeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandshakeRequest")
            .field("protocol_version", &self.protocol_version)
            .field("profile_hash", &self.profile_hash)
            .field("session_token", &"<redacted>")
            .field("client_kind", &self.client_kind)
            .field("client_version", &self.client_version)
            .field("client_id", &self.client_id)
            .field("capabilities", &self.capabilities)
            .finish()
    }
}

/// Fixed allowlisted handshake rejection codes for Slice 1a (no `AppError` or raw text leaked).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandshakeRejectCode {
    #[serde(rename = "IPC_PROTOCOL_VERSION_MISMATCH")]
    IpcProtocolVersionMismatch,
    #[serde(rename = "IPC_UNSUPPORTED_CAPABILITY")]
    IpcUnsupportedCapability,
    #[serde(rename = "IPC_PROFILE_MISMATCH")]
    IpcProfileMismatch,
    #[serde(rename = "IPC_AUTHENTICATION_FAILED")]
    IpcAuthenticationFailed,
    #[serde(rename = "IPC_MALFORMED_HANDSHAKE")]
    IpcMalformedHandshake,
}

/// Server handshake acknowledgment returned to the connecting client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum HandshakeAck {
    Accepted {
        negotiated_version: ProtocolVersion,
        daemon_instance_id: String,
        profile_hash: String,
        daemon_state: IpcDaemonState,
        latest_event_seq: i64,
        max_frame_size: u32,
        supported_capabilities: Vec<IpcCapability>,
    },
    Rejected {
        server_version: ProtocolVersion,
        reject_code: HandshakeRejectCode,
    },
}

/// Server-side verification inputs required to evaluate a [`HandshakeRequest`].
pub struct HandshakeServerContext<'a> {
    pub server_version: ProtocolVersion,
    pub daemon_instance_id: &'a str,
    pub profile_hash: &'a str,
    pub daemon_state: IpcDaemonState,
    pub latest_event_seq: i64,
    pub expected_token: &'a SessionToken,
}

/// Pure deterministic Slice 1a handshake validator returning only [`HandshakeAck`].
///
/// Every capability requested by the client is treated as mandatory: any unsupported capability
/// fails closed with `IPC_UNSUPPORTED_CAPABILITY`.
pub fn evaluate_handshake(
    req: &HandshakeRequest,
    ctx: &HandshakeServerContext<'_>,
) -> HandshakeAck {
    let reject = |code: HandshakeRejectCode| HandshakeAck::Rejected {
        server_version: ctx.server_version,
        reject_code: code,
    };

    if !is_valid_profile_hash(&req.profile_hash)
        || !is_valid_non_empty_ascii_field(&req.client_version, MAX_CLIENT_VERSION_LEN)
        || !is_valid_non_empty_ascii_field(&req.client_id, MAX_CLIENT_ID_LEN)
        || req.capabilities.is_empty()
        || req.capabilities.len() > MAX_CAPABILITIES_COUNT
        || req
            .capabilities
            .iter()
            .any(|cap| !is_valid_non_empty_ascii_field(cap, 64))
    {
        return reject(HandshakeRejectCode::IpcMalformedHandshake);
    }

    let Some(negotiated_version) = negotiate_version(ctx.server_version, req.protocol_version)
    else {
        return reject(HandshakeRejectCode::IpcProtocolVersionMismatch);
    };

    let mut supported_capabilities = Vec::with_capacity(req.capabilities.len());
    for raw_cap in &req.capabilities {
        let Some(cap) = IpcCapability::parse_supported(raw_cap) else {
            return reject(HandshakeRejectCode::IpcUnsupportedCapability);
        };
        if !supported_capabilities.contains(&cap) {
            supported_capabilities.push(cap);
        }
    }

    if req.profile_hash != ctx.profile_hash {
        return reject(HandshakeRejectCode::IpcProfileMismatch);
    }

    if !req.session_token.constant_time_eq(ctx.expected_token) {
        return reject(HandshakeRejectCode::IpcAuthenticationFailed);
    }

    HandshakeAck::Accepted {
        negotiated_version,
        daemon_instance_id: ctx.daemon_instance_id.to_string(),
        profile_hash: ctx.profile_hash.to_string(),
        daemon_state: ctx.daemon_state,
        latest_event_seq: ctx.latest_event_seq,
        max_frame_size: MAX_POST_AUTH_FRAME_BYTES as u32,
        supported_capabilities,
    }
}

fn is_valid_non_empty_ascii_field(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value.trim() == value
        && value.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}
