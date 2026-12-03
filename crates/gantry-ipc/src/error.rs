use std::fmt;
use std::io;

/// Secret-free foundation errors returned by `gantry-ipc` Slice 1a primitives.
///
/// Never stores raw session tokens, raw JSON payloads, or local filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcFoundationError {
    EmptyFrame,
    FrameTooLarge {
        len: u32,
        max_bytes: usize,
    },
    FrameLengthOverflow {
        len: u64,
    },
    UnexpectedEof,
    TruncatedHeader {
        bytes_read: usize,
    },
    TruncatedBody {
        expected: usize,
        bytes_read: usize,
    },
    IoError {
        kind: io::ErrorKind,
    },
    InvalidTokenFormat,
    CsprngFailure {
        ntstatus: i32,
    },
    MetadataTooLarge {
        len: usize,
        max_bytes: usize,
    },
    MetadataInvalidJson,
    UnsupportedMetadataSchema {
        found: u32,
        expected: u32,
    },
    MetadataValidationFailed {
        field: &'static str,
        reason: &'static str,
    },
    MetadataIdentityMismatch {
        field: &'static str,
    },
    UnsupportedPlatform {
        target_os: &'static str,
    },
}

impl fmt::Display for IpcFoundationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFrame => f.write_str("IPC frame payload must not be empty"),
            Self::FrameTooLarge { len, max_bytes } => write!(
                f,
                "IPC frame payload length ({len} bytes) exceeds limit ({max_bytes} bytes)"
            ),
            Self::FrameLengthOverflow { len } => {
                write!(
                    f,
                    "IPC frame length ({len}) exceeds representable frame length bounds"
                )
            }
            Self::UnexpectedEof => f.write_str("unexpected EOF before IPC frame header"),
            Self::TruncatedHeader { bytes_read } => {
                write!(
                    f,
                    "truncated IPC frame header ({bytes_read} of 4 bytes read)"
                )
            }
            Self::TruncatedBody {
                expected,
                bytes_read,
            } => write!(
                f,
                "truncated IPC frame body ({bytes_read} of {expected} bytes read)"
            ),
            Self::IoError { kind } => write!(f, "IPC I/O error ({kind:?})"),
            Self::InvalidTokenFormat => f.write_str("invalid session token format"),
            Self::CsprngFailure { ntstatus } => {
                write!(f, "OS CSPRNG failure (ntstatus=0x{ntstatus:08x})")
            }
            Self::MetadataTooLarge { len, max_bytes } => write!(
                f,
                "runtime metadata ({len} bytes) exceeds limit ({max_bytes} bytes)"
            ),
            Self::MetadataInvalidJson => f.write_str("runtime metadata JSON is invalid"),
            Self::UnsupportedMetadataSchema { found, expected } => write!(
                f,
                "unsupported runtime metadata schema_version {found} (expected {expected})"
            ),
            Self::MetadataValidationFailed { field, reason } => {
                write!(
                    f,
                    "runtime metadata validation failed for '{field}': {reason}"
                )
            }
            Self::MetadataIdentityMismatch { field } => {
                write!(
                    f,
                    "runtime metadata mismatch against ProfileIdentity for '{field}'"
                )
            }
            Self::UnsupportedPlatform { target_os } => write!(
                f,
                "Windows Named Pipe IPC is unsupported on target OS '{target_os}'"
            ),
        }
    }
}

impl std::error::Error for IpcFoundationError {}

impl From<io::Error> for IpcFoundationError {
    fn from(value: io::Error) -> Self {
        Self::IoError { kind: value.kind() }
    }
}

pub type IpcFoundationResult<T> = Result<T, IpcFoundationError>;
