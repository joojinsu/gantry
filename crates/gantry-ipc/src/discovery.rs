use gantry_adapters::ProfileIdentity;
use serde::{Deserialize, Serialize};

use crate::error::{IpcFoundationError, IpcFoundationResult};
use crate::protocol::version::{negotiate_version, ProtocolVersion, CURRENT_PROTOCOL_VERSION};

/// Supported schema version for `engine-{profile_hash}.runtime.json`.
pub const RUNTIME_METADATA_SCHEMA_VERSION: u32 = 1;

/// Maximum JSON byte length accepted when parsing discovery metadata (16 KiB).
pub const MAX_RUNTIME_METADATA_BYTES: usize = 16 * 1024;

const PROFILE_HASH_HEX_LEN: usize = 16;
const MAX_INSTANCE_ID_LEN: usize = 128;

/// Daemon residency mode recorded in `RuntimeMetadata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeDaemonMode {
    Auto,
    Explicit,
}

/// Non-secret daemon discovery metadata contract (`engine-{profile_hash}.runtime.json`, schema v1).
///
/// Session tokens are NEVER stored in this struct; `deny_unknown_fields` rejects any payload
/// containing extra/secret fields such as `session_token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeMetadata {
    pub schema_version: u32,
    pub protocol_version: ProtocolVersion,
    pub profile_hash: String,
    pub instance_id: String,
    pub pid: u32,
    pub started_at_unix_ms: i64,
    pub pipe_name: String,
    pub token_file_name: String,
    pub mode: RuntimeDaemonMode,
    pub ready_at_utc: String,
}

/// Returns the canonical profile-scoped token file name (`engine-{profile_hash}.token`).
pub fn expected_token_file_name(profile_hash: &str) -> String {
    format!("engine-{profile_hash}.token")
}

/// Validates that `hash` is an exact 16-character lowercase ASCII hex digest.
pub fn is_valid_profile_hash(hash: &str) -> bool {
    hash.len() == PROFILE_HASH_HEX_LEN
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl RuntimeMetadata {
    /// Parses raw JSON bytes into `RuntimeMetadata` enforcing the 16 KiB cap, strict field
    /// schema (`deny_unknown_fields`), protocol version, safe token file naming, and field bounds.
    ///
    /// Performs zero filesystem I/O and never opens paths contained in metadata.
    pub fn parse_json_bytes(raw: &[u8]) -> IpcFoundationResult<Self> {
        if raw.len() > MAX_RUNTIME_METADATA_BYTES {
            return Err(IpcFoundationError::MetadataTooLarge {
                len: raw.len(),
                max_bytes: MAX_RUNTIME_METADATA_BYTES,
            });
        }

        let meta: Self =
            serde_json::from_slice(raw).map_err(|_| IpcFoundationError::MetadataInvalidJson)?;
        meta.validate_self()?;
        Ok(meta)
    }

    /// Validates internal structural and semantic invariants on `RuntimeMetadata`.
    pub fn validate_self(&self) -> IpcFoundationResult<()> {
        if self.schema_version != RUNTIME_METADATA_SCHEMA_VERSION {
            return Err(IpcFoundationError::UnsupportedMetadataSchema {
                found: self.schema_version,
                expected: RUNTIME_METADATA_SCHEMA_VERSION,
            });
        }

        if negotiate_version(CURRENT_PROTOCOL_VERSION, self.protocol_version).is_none() {
            return Err(IpcFoundationError::MetadataValidationFailed {
                field: "protocol_version",
                reason: "unsupported protocol version in runtime metadata",
            });
        }

        if !is_valid_profile_hash(&self.profile_hash) {
            return Err(IpcFoundationError::MetadataValidationFailed {
                field: "profile_hash",
                reason: "must be exactly 16 lowercase ASCII hex characters",
            });
        }

        if self.instance_id.is_empty()
            || self.instance_id.len() > MAX_INSTANCE_ID_LEN
            || !self
                .instance_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(IpcFoundationError::MetadataValidationFailed {
                field: "instance_id",
                reason: "must be 1..=128 safe ASCII identifier characters",
            });
        }

        if self.pid == 0 {
            return Err(IpcFoundationError::MetadataValidationFailed {
                field: "pid",
                reason: "process id must be greater than zero",
            });
        }

        if self.started_at_unix_ms <= 0 {
            return Err(IpcFoundationError::MetadataValidationFailed {
                field: "started_at_unix_ms",
                reason: "process start timestamp must be positive",
            });
        }

        let expected_pipe = format!(r"\\.\pipe\gantry-engine-{}", self.profile_hash);
        if self.pipe_name != expected_pipe {
            return Err(IpcFoundationError::MetadataValidationFailed {
                field: "pipe_name",
                reason: "pipe_name does not match canonical Windows named pipe format",
            });
        }

        validate_safe_token_file_name(&self.token_file_name, &self.profile_hash)?;
        validate_utc_rfc3339(&self.ready_at_utc)?;

        Ok(())
    }

    /// Confirms that parsed `RuntimeMetadata` matches the caller's resolved [`ProfileIdentity`].
    pub fn validate_against_identity(&self, identity: &ProfileIdentity) -> IpcFoundationResult<()> {
        self.validate_self()?;

        if self.profile_hash != identity.profile_hash {
            return Err(IpcFoundationError::MetadataIdentityMismatch {
                field: "profile_hash",
            });
        }
        if self.pipe_name != identity.pipe_name {
            return Err(IpcFoundationError::MetadataIdentityMismatch { field: "pipe_name" });
        }
        if self.token_file_name != expected_token_file_name(&identity.profile_hash) {
            return Err(IpcFoundationError::MetadataIdentityMismatch {
                field: "token_file_name",
            });
        }

        Ok(())
    }
}

fn validate_safe_token_file_name(file_name: &str, profile_hash: &str) -> IpcFoundationResult<()> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains(':')
        || file_name.contains("..")
        || file_name.bytes().any(|b| b == 0 || b < 0x20)
        || file_name != expected_token_file_name(profile_hash)
    {
        return Err(IpcFoundationError::MetadataValidationFailed {
            field: "token_file_name",
            reason: "must equal fixed engine-{profile_hash}.token without path separators",
        });
    }
    Ok(())
}

fn validate_utc_rfc3339(ts: &str) -> IpcFoundationResult<()> {
    // Expect minimum `YYYY-MM-DDTHH:MM:SSZ` (20 chars), optionally with fractional seconds.
    let bytes = ts.as_bytes();
    if bytes.len() < 20 || bytes.len() > 35 || *bytes.last().unwrap_or(&0) != b'Z' {
        return Err(IpcFoundationError::MetadataValidationFailed {
            field: "ready_at_utc",
            reason: "must be an RFC 3339 UTC timestamp ending in Z",
        });
    }
    let digit_indices = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18];
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || digit_indices
            .iter()
            .any(|&idx| !bytes[idx].is_ascii_digit())
    {
        return Err(IpcFoundationError::MetadataValidationFailed {
            field: "ready_at_utc",
            reason: "malformed UTC timestamp format",
        });
    }

    let year = parse_four_digits(&bytes[0..4]);
    let month = parse_two_digits(&bytes[5..7]);
    let day = parse_two_digits(&bytes[8..10]);
    let hour = parse_two_digits(&bytes[11..13]);
    let minute = parse_two_digits(&bytes[14..16]);
    let second = parse_two_digits(&bytes[17..19]);
    let max_day = days_in_month(year, month);
    if max_day == 0 || !(1..=max_day).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return Err(IpcFoundationError::MetadataValidationFailed {
            field: "ready_at_utc",
            reason: "UTC timestamp field out of valid calendar/clock range",
        });
    }

    let middle = &bytes[19..bytes.len() - 1];
    if !middle.is_empty() {
        if middle.len() < 2 || middle[0] != b'.' || !middle[1..].iter().all(u8::is_ascii_digit) {
            return Err(IpcFoundationError::MetadataValidationFailed {
                field: "ready_at_utc",
                reason: "invalid fractional seconds in UTC timestamp",
            });
        }
    }

    Ok(())
}

const fn is_leap_year(year: u16) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

const fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

const fn parse_four_digits(quad: &[u8]) -> u16 {
    (quad[0] - b'0') as u16 * 1000
        + (quad[1] - b'0') as u16 * 100
        + (quad[2] - b'0') as u16 * 10
        + (quad[3] - b'0') as u16
}

const fn parse_two_digits(pair: &[u8]) -> u8 {
    (pair[0] - b'0') * 10 + (pair[1] - b'0')
}
