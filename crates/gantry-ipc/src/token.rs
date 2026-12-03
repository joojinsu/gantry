use std::fmt;
use std::sync::atomic::{compiler_fence, Ordering};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{IpcFoundationError, IpcFoundationResult};

/// 256-bit session token byte length.
pub const SESSION_TOKEN_BYTES: usize = 32;

/// Canonical wire/text encoding length: 64 lowercase ASCII hex characters.
pub const SESSION_TOKEN_HEX_LEN: usize = 64;

/// Best-effort user-space zeroization using volatile writes plus a compiler fence.
///
/// Executes on normal completion, error returns, and `Drop` during `panic = "unwind"`;
/// `Drop`-based zeroization does not execute under `panic = "abort"`.
///
/// Note on honest security limits: this reduces in-process heap/stack exposure of the buffer
/// itself, but cannot guarantee removal of intermediate copies created by the OS kernel,
/// pipe buffers, `serde_json` allocations, CPU registers, or crash dumps.
pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid mutable reference to an initialized byte inside `buf`.
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Constant-time comparison over two fixed-length 32-byte buffers without early exit.
pub fn constant_time_eq_32(a: &[u8; SESSION_TOKEN_BYTES], b: &[u8; SESSION_TOKEN_BYTES]) -> bool {
    let mut diff: u8 = 0;
    for i in 0..SESSION_TOKEN_BYTES {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Secret 256-bit per-instance session token wrapper.
///
/// Deliberately omits `Clone`, `Copy`, and `Display`; `Debug` always emits `<redacted>`.
/// `Drop` performs best-effort volatile zeroization on the boxed 32-byte backing buffer.
pub struct SessionToken {
    bytes: Box<[u8; SESSION_TOKEN_BYTES]>,
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

impl Drop for SessionToken {
    fn drop(&mut self) {
        zeroize_bytes(self.bytes.as_mut());
    }
}

impl SessionToken {
    /// Wraps raw 32-byte entropy in a heap-pinned buffer and clears the caller's stack copy.
    pub fn from_bytes(mut bytes: [u8; SESSION_TOKEN_BYTES]) -> Self {
        let boxed = Box::new(bytes);
        zeroize_bytes(&mut bytes);
        Self { bytes: boxed }
    }

    /// Parses an exact 64-character lowercase ASCII hex token (`^[0-9a-f]{64}$`).
    ///
    /// Rejects uppercase hex, leading/trailing whitespace, CR/LF, wrong lengths, and non-hex bytes.
    pub fn parse_hex(raw: &str) -> IpcFoundationResult<Self> {
        let raw_bytes = raw.as_bytes();
        if raw_bytes.len() != SESSION_TOKEN_HEX_LEN {
            return Err(IpcFoundationError::InvalidTokenFormat);
        }

        let mut decoded = Box::new([0u8; SESSION_TOKEN_BYTES]);
        for (i, pair) in raw_bytes.chunks_exact(2).enumerate() {
            let Some(hi) = decode_lower_hex_nibble(pair[0]) else {
                zeroize_bytes(decoded.as_mut());
                return Err(IpcFoundationError::InvalidTokenFormat);
            };
            let Some(lo) = decode_lower_hex_nibble(pair[1]) else {
                zeroize_bytes(decoded.as_mut());
                return Err(IpcFoundationError::InvalidTokenFormat);
            };
            decoded[i] = (hi << 4) | lo;
        }

        Ok(Self { bytes: decoded })
    }

    /// Generates a 256-bit session token using Windows CNG (`BCryptGenRandom`).
    ///
    /// Fails closed on `NTSTATUS != STATUS_SUCCESS` (`0`) and returns `UnsupportedPlatform`
    /// on non-Windows targets.
    pub fn generate() -> IpcFoundationResult<Self> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Security::Cryptography::{
                BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            };

            let mut buf = Box::new([0u8; SESSION_TOKEN_BYTES]);
            // SAFETY: `buf` points to 32 writable bytes, `hAlgorithm` is NULL as required
            // when passing `BCRYPT_USE_SYSTEM_PREFERRED_RNG`.
            let status = unsafe {
                BCryptGenRandom(
                    std::ptr::null_mut(),
                    buf.as_mut_ptr(),
                    SESSION_TOKEN_BYTES as u32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            };
            if status != 0 {
                zeroize_bytes(buf.as_mut());
                return Err(IpcFoundationError::CsprngFailure { ntstatus: status });
            }
            Ok(Self { bytes: buf })
        }

        #[cfg(not(windows))]
        {
            Err(IpcFoundationError::UnsupportedPlatform {
                target_os: std::env::consts::OS,
            })
        }
    }

    /// Performs fixed-length 32-byte constant-time equality check.
    pub fn constant_time_eq(&self, other: &Self) -> bool {
        constant_time_eq_32(&self.bytes, &other.bytes)
    }

    /// Encodes the token into a temporary stack hex buffer, invokes `f`, and zeroes the buffer
    /// via RAII `Drop` on both normal return and `panic = "unwind"` (`Drop` does not run under
    /// `panic = "abort"`, and non-user-space/register/OS copies cannot be purged).
    pub fn with_hex_str<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&str) -> R,
    {
        const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut hex = [0u8; SESSION_TOKEN_HEX_LEN];
        let hex_guard = SliceZeroizeGuard(&mut hex);
        for (i, &byte) in self.bytes.iter().enumerate() {
            hex_guard.0[i * 2] = HEX_DIGITS[(byte >> 4) as usize];
            hex_guard.0[i * 2 + 1] = HEX_DIGITS[(byte & 0x0f) as usize];
        }
        let s = match std::str::from_utf8(hex_guard.0) {
            Ok(s) => s,
            Err(_) => unreachable!("hex encoder writes only ASCII hex bytes"),
        };
        f(s)
    }
}

struct SliceZeroizeGuard<'a>(&'a mut [u8]);

impl Drop for SliceZeroizeGuard<'_> {
    fn drop(&mut self) {
        zeroize_bytes(self.0);
    }
}

impl Serialize for SessionToken {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.with_hex_str(|s| serializer.serialize_str(s))
    }
}

impl<'de> Deserialize<'de> for SessionToken {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut raw = String::deserialize(deserializer)?;
        let parsed = Self::parse_hex(&raw);
        // Best-effort clear of temporary deserialized string buffer before returning.
        // SAFETY: writing `0u8` preserves valid UTF-8 while clearing secret bytes before drop.
        unsafe {
            zeroize_bytes(raw.as_bytes_mut());
        }
        drop(raw);
        parsed.map_err(|_| serde::de::Error::custom("invalid session token format"))
    }
}

const fn decode_lower_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + (b - b'a')),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{SliceZeroizeGuard, SESSION_TOKEN_HEX_LEN};

    #[test]
    fn slice_zeroize_guard_zeroizes_on_panic_unwind() {
        let mut buf = [0xAAu8; SESSION_TOKEN_HEX_LEN];
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let guard = SliceZeroizeGuard(&mut buf);
            guard.0[0] = b'f';
            guard.0[SESSION_TOKEN_HEX_LEN - 1] = b'0';
            panic!("simulated closure panic");
        }));
        assert!(res.is_err());
        assert_eq!(buf, [0u8; SESSION_TOKEN_HEX_LEN]);
    }
}
