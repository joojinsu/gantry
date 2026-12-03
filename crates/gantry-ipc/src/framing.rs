use std::fmt;
use std::io::{self, Read, Write};

use crate::error::{IpcFoundationError, IpcFoundationResult};
use crate::token::zeroize_bytes;

/// 4-byte little-endian unsigned payload length prefix.
pub const FRAME_HEADER_BYTES: usize = 4;

/// Maximum serialized payload bytes permitted before handshake authentication completes (64 KiB).
pub const MAX_PRE_AUTH_FRAME_BYTES: usize = 65_536;

/// Maximum serialized payload bytes permitted after handshake authentication completes (4 MiB).
pub const MAX_POST_AUTH_FRAME_BYTES: usize = 4_194_304;

/// Framing size limit mode distinguishing pre-authentication and post-authentication frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameMode {
    PreAuth,
    PostAuth,
}

impl FrameMode {
    pub const fn max_payload_bytes(self) -> usize {
        match self {
            Self::PreAuth => MAX_PRE_AUTH_FRAME_BYTES,
            Self::PostAuth => MAX_POST_AUTH_FRAME_BYTES,
        }
    }
}

/// Heap buffer for serialized secret-bearing frames (such as pre-auth `HandshakeRequest` bytes).
///
/// # Secret Lifetime & Zeroization Responsibility
/// - Callers deserializing `HandshakeRequest` frames MUST read into [`ZeroizingFrameBuffer`] via
///   [`read_secret_frame`], deserialize immediately, and drop the buffer as soon as parsing
///   completes.
/// - `ZeroizingFrameBuffer` intentionally omits `Clone`, redacts `Debug`, and owns the backing
///   `Vec<u8>` immediately upon payload allocation so `Drop` runs [`zeroize_bytes`] on normal drop,
///   `TruncatedBody` / `IoError` early return, and `panic = "unwind"`.
/// - Best-effort guarantee only: `Drop` does not run under `panic = "abort"`, and user-space
///   buffer zeroization cannot purge intermediate copies held in OS pipe buffers, `serde_json`
///   internal buffers, CPU registers, or crash dumps.
pub struct ZeroizingFrameBuffer(Vec<u8>);

impl ZeroizingFrameBuffer {
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for ZeroizingFrameBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ZeroizingFrameBuffer(<redacted; {} bytes>)",
            self.0.len()
        )
    }
}

impl Drop for ZeroizingFrameBuffer {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

/// Reads a single `[4-byte LE u32 len][payload]` frame enforcing the `mode` payload ceiling
/// prior to allocating the payload buffer.
pub fn read_frame<R: Read>(reader: &mut R, mode: FrameMode) -> IpcFoundationResult<Vec<u8>> {
    read_frame_with_limit(reader, mode.max_payload_bytes())
}

/// Reads a secret-bearing frame (e.g., pre-auth handshake JSON) into a [`ZeroizingFrameBuffer`].
pub fn read_secret_frame<R: Read>(
    reader: &mut R,
    mode: FrameMode,
) -> IpcFoundationResult<ZeroizingFrameBuffer> {
    let len = read_frame_header_len(reader, mode.max_payload_bytes())?;
    let mut buf = ZeroizingFrameBuffer(vec![0u8; len]);
    read_frame_body(reader, &mut buf.0)?;
    Ok(buf)
}

/// Reads a single `[4-byte LE u32 len][payload]` frame enforcing `max_bytes`.
pub fn read_frame_with_limit<R: Read>(
    reader: &mut R,
    max_bytes: usize,
) -> IpcFoundationResult<Vec<u8>> {
    let len = read_frame_header_len(reader, max_bytes)?;
    let mut payload = vec![0u8; len];
    read_frame_body(reader, &mut payload)?;
    Ok(payload)
}

fn read_frame_header_len<R: Read>(reader: &mut R, max_bytes: usize) -> IpcFoundationResult<usize> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    let mut header_read = 0usize;
    while header_read < FRAME_HEADER_BYTES {
        match reader.read(&mut header[header_read..]) {
            Ok(0) => {
                if header_read == 0 {
                    return Err(IpcFoundationError::UnexpectedEof);
                }
                return Err(IpcFoundationError::TruncatedHeader {
                    bytes_read: header_read,
                });
            }
            Ok(n) => header_read += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(IpcFoundationError::from(err)),
        }
    }

    let len_u32 = u32::from_le_bytes(header);
    if len_u32 == 0 {
        return Err(IpcFoundationError::EmptyFrame);
    }

    let len = usize::try_from(len_u32).map_err(|_| IpcFoundationError::FrameLengthOverflow {
        len: u64::from(len_u32),
    })?;
    if len > max_bytes {
        // Reject oversized frames strictly BEFORE allocating or reading payload bytes.
        return Err(IpcFoundationError::FrameTooLarge {
            len: len_u32,
            max_bytes,
        });
    }

    Ok(len)
}

fn read_frame_body<R: Read>(reader: &mut R, buf: &mut [u8]) -> IpcFoundationResult<()> {
    let mut body_read = 0usize;
    while body_read < buf.len() {
        match reader.read(&mut buf[body_read..]) {
            Ok(0) => {
                return Err(IpcFoundationError::TruncatedBody {
                    expected: buf.len(),
                    bytes_read: body_read,
                });
            }
            Ok(n) => body_read += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(IpcFoundationError::from(err)),
        }
    }
    Ok(())
}

/// Validates payload bounds and writes `[4-byte LE u32 len][payload]` without panicking.
pub fn write_frame<W: Write>(
    writer: &mut W,
    mode: FrameMode,
    payload: &[u8],
) -> IpcFoundationResult<()> {
    write_frame_with_limit(writer, mode.max_payload_bytes(), payload)
}

/// Validates `max_bytes` and writes `[4-byte LE u32 len][payload]`.
pub fn write_frame_with_limit<W: Write>(
    writer: &mut W,
    max_bytes: usize,
    payload: &[u8],
) -> IpcFoundationResult<()> {
    if payload.is_empty() {
        return Err(IpcFoundationError::EmptyFrame);
    }
    let len_u32 =
        u32::try_from(payload.len()).map_err(|_| IpcFoundationError::FrameLengthOverflow {
            len: payload.len() as u64,
        })?;
    if payload.len() > max_bytes {
        return Err(IpcFoundationError::FrameTooLarge {
            len: len_u32,
            max_bytes,
        });
    }

    writer.write_all(&len_u32.to_le_bytes())?;
    writer.write_all(payload)?;
    Ok(())
}
