use std::io::{self, Cursor, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};

use gantry_ipc::framing::write_frame_with_limit;
use gantry_ipc::{
    read_frame, read_frame_with_limit, read_secret_frame, write_frame, FrameMode,
    IpcFoundationError, MAX_POST_AUTH_FRAME_BYTES, MAX_PRE_AUTH_FRAME_BYTES,
};

struct TrackingReader {
    data: Vec<u8>,
    pos: usize,
    chunk_size: usize,
    bytes_read_total: usize,
}

impl TrackingReader {
    fn new(data: Vec<u8>, chunk_size: usize) -> Self {
        Self {
            data,
            pos: 0,
            chunk_size: chunk_size.max(1),
            bytes_read_total: 0,
        }
    }
}

impl Read for TrackingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() {
            return Ok(0);
        }
        let remaining = self.data.len() - self.pos;
        let to_copy = buf.len().min(remaining).min(self.chunk_size);
        buf[..to_copy].copy_from_slice(&self.data[self.pos..self.pos + to_copy]);
        self.pos += to_copy;
        self.bytes_read_total += to_copy;
        Ok(to_copy)
    }
}

#[test]
fn framing_roundtrip_and_little_endian_header() {
    let payload = br#"{"hello":"world","len_check":123}"#;
    let mut wire = Vec::new();
    write_frame(&mut wire, FrameMode::PreAuth, payload).expect("write frame");

    let expected_len = (payload.len() as u32).to_le_bytes();
    assert_eq!(&wire[..4], &expected_len);
    assert_eq!(&wire[4..], payload);

    // Partial 2-byte chunked reader verifies exact loop assembly.
    let mut reader = TrackingReader::new(wire, 2);
    let read_back = read_frame(&mut reader, FrameMode::PreAuth).expect("read frame");
    assert_eq!(read_back, payload);
}

#[test]
fn framing_rejects_empty_frames_on_read_and_write() {
    let mut wire = Vec::new();
    assert_eq!(
        write_frame(&mut wire, FrameMode::PreAuth, b""),
        Err(IpcFoundationError::EmptyFrame)
    );
    assert!(wire.is_empty());

    let mut zero_header = Cursor::new(0u32.to_le_bytes().to_vec());
    assert_eq!(
        read_frame(&mut zero_header, FrameMode::PreAuth),
        Err(IpcFoundationError::EmptyFrame)
    );
}

#[test]
fn framing_pre_auth_and_post_auth_exact_boundary_limits() {
    // Pre-auth exact max (65,536) passes; 65,537 fails on both write and read.
    let max_pre = vec![b'a'; MAX_PRE_AUTH_FRAME_BYTES];
    let mut wire_pre = Vec::new();
    write_frame(&mut wire_pre, FrameMode::PreAuth, &max_pre).expect("65536 allowed pre-auth");
    let decoded_pre =
        read_frame(&mut Cursor::new(wire_pre), FrameMode::PreAuth).expect("read 65536");
    assert_eq!(decoded_pre.len(), MAX_PRE_AUTH_FRAME_BYTES);

    let over_pre = vec![b'a'; MAX_PRE_AUTH_FRAME_BYTES + 1];
    let mut unused = Vec::new();
    assert_eq!(
        write_frame(&mut unused, FrameMode::PreAuth, &over_pre),
        Err(IpcFoundationError::FrameTooLarge {
            len: (MAX_PRE_AUTH_FRAME_BYTES + 1) as u32,
            max_bytes: MAX_PRE_AUTH_FRAME_BYTES,
        })
    );
    assert!(unused.is_empty());

    // Same 65,537 payload succeeds under PostAuth mode.
    let mut wire_post_small = Vec::new();
    write_frame(&mut wire_post_small, FrameMode::PostAuth, &over_pre)
        .expect("65537 allowed post-auth");
    let decoded_post_small = read_frame(&mut Cursor::new(wire_post_small), FrameMode::PostAuth)
        .expect("read 65537 post-auth");
    assert_eq!(decoded_post_small.len(), MAX_PRE_AUTH_FRAME_BYTES + 1);

    // Post-auth exact max (4,194,304) passes; 4,194,305 fails.
    let max_post = vec![b'b'; MAX_POST_AUTH_FRAME_BYTES];
    let mut wire_post = Vec::new();
    write_frame(&mut wire_post, FrameMode::PostAuth, &max_post).expect("4MiB allowed post-auth");
    let decoded_post =
        read_frame(&mut Cursor::new(wire_post), FrameMode::PostAuth).expect("read 4MiB");
    assert_eq!(decoded_post.len(), MAX_POST_AUTH_FRAME_BYTES);

    let over_post = vec![b'b'; MAX_POST_AUTH_FRAME_BYTES + 1];
    assert_eq!(
        write_frame(&mut unused, FrameMode::PostAuth, &over_post),
        Err(IpcFoundationError::FrameTooLarge {
            len: (MAX_POST_AUTH_FRAME_BYTES + 1) as u32,
            max_bytes: MAX_POST_AUTH_FRAME_BYTES,
        })
    );
}

#[test]
fn framing_rejects_oversized_header_before_reading_or_allocating_payload() {
    // Header claims 65,537 bytes (or u32::MAX), followed by fake body bytes.
    // Reader must stop strictly at 4 header bytes without touching payload bytes.
    for claimed_len in [(MAX_PRE_AUTH_FRAME_BYTES + 1) as u32, u32::MAX] {
        let mut raw = Vec::new();
        raw.extend_from_slice(&claimed_len.to_le_bytes());
        raw.extend_from_slice(b"MUST_NOT_BE_READ");

        let mut tracker = TrackingReader::new(raw, 4);
        let res = read_frame(&mut tracker, FrameMode::PreAuth);
        assert_eq!(
            res,
            Err(IpcFoundationError::FrameTooLarge {
                len: claimed_len,
                max_bytes: MAX_PRE_AUTH_FRAME_BYTES,
            })
        );
        assert_eq!(
            tracker.bytes_read_total, 4,
            "oversized frame must be rejected strictly from header without reading payload"
        );
    }

    // Also test overflow defense via limit=0 / explicit u32::MAX under PostAuth.
    let mut max_hdr = Vec::new();
    max_hdr.extend_from_slice(&u32::MAX.to_le_bytes());
    let mut tracker = TrackingReader::new(max_hdr, 4);
    assert_eq!(
        read_frame_with_limit(&mut tracker, MAX_POST_AUTH_FRAME_BYTES),
        Err(IpcFoundationError::FrameTooLarge {
            len: u32::MAX,
            max_bytes: MAX_POST_AUTH_FRAME_BYTES,
        })
    );
    assert_eq!(tracker.bytes_read_total, 4);
}

#[test]
fn framing_distinguishes_eof_truncated_header_and_truncated_body() {
    let mut empty = Cursor::new(Vec::<u8>::new());
    assert_eq!(
        read_frame(&mut empty, FrameMode::PreAuth),
        Err(IpcFoundationError::UnexpectedEof)
    );

    for n in 1..=3 {
        let mut partial_hdr = Cursor::new(vec![1u8; n]);
        assert_eq!(
            read_frame(&mut partial_hdr, FrameMode::PreAuth),
            Err(IpcFoundationError::TruncatedHeader { bytes_read: n })
        );
    }

    let mut truncated_body = Vec::new();
    truncated_body.extend_from_slice(&10u32.to_le_bytes());
    truncated_body.extend_from_slice(b"abcd");
    let mut cursor = Cursor::new(truncated_body);
    assert_eq!(
        read_frame(&mut cursor, FrameMode::PreAuth),
        Err(IpcFoundationError::TruncatedBody {
            expected: 10,
            bytes_read: 4,
        })
    );
}

#[test]
fn secret_frame_buffer_redacts_debug_and_rejects_truncation() {
    let secret_payload = br#"{"session_token":"deadbeef"}"#;
    let mut wire = Vec::new();
    write_frame(&mut wire, FrameMode::PreAuth, secret_payload).expect("write");

    let buf = read_secret_frame(&mut Cursor::new(wire), FrameMode::PreAuth).expect("read secret");
    assert_eq!(buf.as_slice(), secret_payload);
    let dbg = format!("{buf:?}");
    assert!(dbg.contains("<redacted"));
    assert!(!dbg.contains("deadbeef"));

    let mut bad_wire = Vec::new();
    bad_wire.extend_from_slice(&16u32.to_le_bytes());
    bad_wire.extend_from_slice(b"part");
    assert_eq!(
        read_secret_frame(&mut Cursor::new(bad_wire), FrameMode::PreAuth).unwrap_err(),
        IpcFoundationError::TruncatedBody {
            expected: 16,
            bytes_read: 4,
        }
    );
}

#[test]
fn framing_post_auth_read_rejects_4194305_before_reading_body() {
    let over_post_len = (MAX_POST_AUTH_FRAME_BYTES + 1) as u32;
    let mut raw = Vec::new();
    raw.extend_from_slice(&over_post_len.to_le_bytes());
    raw.extend_from_slice(b"MUST_NOT_BE_READ");

    let mut tracker = TrackingReader::new(raw, 4);
    assert_eq!(
        read_frame(&mut tracker, FrameMode::PostAuth),
        Err(IpcFoundationError::FrameTooLarge {
            len: over_post_len,
            max_bytes: MAX_POST_AUTH_FRAME_BYTES,
        })
    );
    assert_eq!(tracker.bytes_read_total, 4);
}

struct InterruptedReader {
    data: Vec<u8>,
    pos: usize,
    interrupt_at: Vec<usize>,
}

impl Read for InterruptedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(idx) = self.interrupt_at.iter().position(|&p| p == self.pos) {
            self.interrupt_at.remove(idx);
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "simulated EINTR",
            ));
        }
        if self.pos >= self.data.len() {
            return Ok(0);
        }
        let to_copy = buf.len().min(self.data.len() - self.pos).min(2);
        buf[..to_copy].copy_from_slice(&self.data[self.pos..self.pos + to_copy]);
        self.pos += to_copy;
        Ok(to_copy)
    }
}

#[test]
fn framing_retries_on_interrupted_during_header_and_body() {
    let payload = br#"{"session_token":"interrupted_retry_ok"}"#;
    let mut wire = Vec::new();
    write_frame(&mut wire, FrameMode::PreAuth, payload).expect("write");

    let mut reader = InterruptedReader {
        data: wire.clone(),
        pos: 0,
        interrupt_at: vec![0, 2, 4, 8],
    };
    let decoded = read_frame(&mut reader, FrameMode::PreAuth).expect("retry read_frame");
    assert_eq!(decoded, payload);

    let mut secret_reader = InterruptedReader {
        data: wire,
        pos: 0,
        interrupt_at: vec![1, 4, 10],
    };
    let secret =
        read_secret_frame(&mut secret_reader, FrameMode::PreAuth).expect("retry read_secret_frame");
    assert_eq!(secret.as_slice(), payload);
}

struct PanickingReader {
    wire: Vec<u8>,
    pos: usize,
    panic_after: usize,
}

impl Read for PanickingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.panic_after {
            panic!("simulated reader panic after partial secret body");
        }
        let to_copy = buf
            .len()
            .min(self.panic_after - self.pos)
            .min(self.wire.len() - self.pos);
        buf[..to_copy].copy_from_slice(&self.wire[self.pos..self.pos + to_copy]);
        self.pos += to_copy;
        Ok(to_copy)
    }
}

#[test]
fn read_secret_frame_unwind_on_reader_panic_completes_without_double_panic() {
    let mut wire = Vec::new();
    wire.extend_from_slice(&32u32.to_le_bytes());
    wire.extend_from_slice(&[b's'; 32]);

    let mut reader = PanickingReader {
        wire,
        pos: 0,
        panic_after: 12,
    };
    let res = catch_unwind(AssertUnwindSafe(|| {
        let _ = read_secret_frame(&mut reader, FrameMode::PreAuth);
    }));
    assert!(res.is_err());
}

struct CountingWriter {
    write_calls: usize,
    bytes_written: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_calls += 1;
        self.bytes_written += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn frame_length_overflow_display_and_write_zero_bytes_on_limit_error() {
    let overflow_msg = IpcFoundationError::FrameLengthOverflow { len: 4_294_967_296 }.to_string();
    assert!(overflow_msg.contains("4294967296"));
    assert!(!overflow_msg.contains("overflows platform usize"));

    let mut writer = CountingWriter {
        write_calls: 0,
        bytes_written: 0,
    };
    assert_eq!(
        write_frame_with_limit(&mut writer, 8, b"123456789"),
        Err(IpcFoundationError::FrameTooLarge {
            len: 9,
            max_bytes: 8,
        })
    );
    assert_eq!(writer.write_calls, 0);
    assert_eq!(writer.bytes_written, 0);
}
