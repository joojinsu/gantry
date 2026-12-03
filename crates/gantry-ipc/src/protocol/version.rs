use std::fmt;

use serde::{Deserialize, Serialize};

/// Current IPC wire protocol version advertised by the daemon in Slice 1a (`1.0`).
pub const CURRENT_PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::new(1, 0);

/// Explicit major/minor IPC protocol version compared numerically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolVersion {
    pub major: u16,
    pub minor: u16,
}

impl ProtocolVersion {
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Negotiates protocol version using numeric major equality and minor <= server minor:
/// - Rejects any `major` mismatch (`None`).
/// - Rejects unsupported future client minor versions (`client.minor > server.minor`).
/// - Accepts matching or compatible older client minor within the same major version,
///   negotiating the lower compatible minor `(server.major, client.minor)`.
pub fn negotiate_version(
    server: ProtocolVersion,
    client: ProtocolVersion,
) -> Option<ProtocolVersion> {
    if client.major != server.major {
        return None;
    }
    if client.minor > server.minor {
        return None;
    }
    Some(ProtocolVersion::new(server.major, client.minor))
}
