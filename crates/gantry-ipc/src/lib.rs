//! Mission 05 Phase B-2.2c Slice 1a IPC Foundation.
//!
//! Provides platform-neutral wire versioning, unary_v1 handshake DTOs,
//! bounded length-prefixed framing, 256-bit session token primitives,
//! runtime metadata validation, and fail-closed non-Windows platform stubs.

pub mod discovery;
pub mod error;
pub mod framing;
pub mod platform;
pub mod protocol;
pub mod token;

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
    evaluate_handshake, negotiate_version, HandshakeAck, HandshakeRejectCode, HandshakeRequest,
    HandshakeServerContext, IpcCapability, IpcClientKind, IpcDaemonState, ProtocolVersion,
    CURRENT_PROTOCOL_VERSION,
};
pub use token::{
    constant_time_eq_32, zeroize_bytes, SessionToken, SESSION_TOKEN_BYTES, SESSION_TOKEN_HEX_LEN,
};
