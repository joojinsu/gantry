use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use gantry_adapters::ProfileIdentity;
use gantry_ipc::{
    constant_time_eq_32, expected_token_file_name, require_named_pipe_support_for,
    require_windows_named_pipe_support, zeroize_bytes, IpcFoundationError,
    NamedPipePlatformSupport, ProtocolVersion, RuntimeDaemonMode, RuntimeMetadata, SessionToken,
    MAX_RUNTIME_METADATA_BYTES, SESSION_TOKEN_BYTES, SESSION_TOKEN_HEX_LEN,
};

fn valid_hex_a() -> &'static str {
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
}

fn valid_hex_b_last_bit_diff() -> &'static str {
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdee"
}

fn synthetic_profile_identity(profile_name: &str) -> ProfileIdentity {
    let data_root = std::env::temp_dir().join("gantry-ipc-slice1a-synthetic-root");
    ProfileIdentity::resolve_with_inputs(
        None,
        Some(profile_name),
        None,
        &data_root,
        "S-1-5-21-1000-2000-3000-1001",
    )
    .expect("resolve synthetic profile identity")
}

#[test]
fn token_parse_rejects_invalid_and_preserves_constant_time_compare() {
    let tok_a = SessionToken::parse_hex(valid_hex_a()).expect("valid 64 lowercase hex");
    let tok_a2 = SessionToken::parse_hex(valid_hex_a()).expect("valid 64 lowercase hex");
    let tok_b = SessionToken::parse_hex(valid_hex_b_last_bit_diff()).expect("valid token b");

    assert!(tok_a.constant_time_eq(&tok_a2));
    assert!(!tok_a.constant_time_eq(&tok_b));

    assert!(constant_time_eq_32(&[0x5a; 32], &[0x5a; 32]));
    let mut one_bit = [0x5au8; 32];
    one_bit[31] ^= 0x01;
    assert!(!constant_time_eq_32(&[0x5a; 32], &one_bit));

    // Debug must never reveal secret hex.
    let dbg = format!("{tok_a:?}");
    assert_eq!(dbg, "SessionToken(<redacted>)");
    assert!(!dbg.contains("01234567"));

    // Reject uppercase, whitespace, CR/LF, short/long lengths, non-hex.
    let invalid_cases = [
        "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF", // uppercase
        " 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde", // leading space
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n", // LF
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\r", // CR
        "0123456789abcdef",                                                 // too short
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef00", // too long
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdeg", // non-hex 'g'
        "",
    ];
    for case in invalid_cases {
        assert_eq!(
            SessionToken::parse_hex(case).unwrap_err(),
            IpcFoundationError::InvalidTokenFormat,
            "case must fail strict hex parsing"
        );
    }

    // Serde roundtrip preserves exact token without leaking on error.
    let serialized = serde_json::to_string(&tok_a).expect("serialize token");
    assert_eq!(serialized.len(), SESSION_TOKEN_HEX_LEN + 2);
    let roundtrip: SessionToken = serde_json::from_str(&serialized).expect("deserialize token");
    assert!(tok_a.constant_time_eq(&roundtrip));
}

#[test]
fn zeroize_bytes_clears_buffer() {
    let mut buf = [0xabu8; SESSION_TOKEN_BYTES];
    zeroize_bytes(&mut buf);
    assert_eq!(buf, [0u8; SESSION_TOKEN_BYTES]);

    let tok = SessionToken::from_bytes([0x42u8; SESSION_TOKEN_BYTES]);
    tok.with_hex_str(|s| {
        assert_eq!(s.len(), SESSION_TOKEN_HEX_LEN);
        assert!(s.bytes().all(|b| b == b'4' || b == b'2'));
    });
}

#[cfg(windows)]
#[test]
fn windows_csprng_generates_unique_256_bit_tokens_and_platform_is_supported() {
    require_windows_named_pipe_support().expect("Windows target supports Named Pipe IPC");

    let t1 = SessionToken::generate().expect("BCryptGenRandom token 1");
    let t2 = SessionToken::generate().expect("BCryptGenRandom token 2");
    assert!(!t1.constant_time_eq(&t2));

    let zero_tok = SessionToken::from_bytes([0u8; SESSION_TOKEN_BYTES]);
    assert!(!t1.constant_time_eq(&zero_tok));

    t1.with_hex_str(|hex| {
        assert!(SessionToken::parse_hex(hex).is_ok());
    });
}

#[cfg(not(windows))]
#[test]
fn non_windows_token_generation_and_platform_check_fail_closed() {
    assert!(matches!(
        require_windows_named_pipe_support(),
        Err(IpcFoundationError::UnsupportedPlatform { .. })
    ));
    assert!(matches!(
        SessionToken::generate(),
        Err(IpcFoundationError::UnsupportedPlatform { .. })
    ));
}

#[test]
fn non_windows_stub_disposition_always_fails_closed() {
    let err = require_named_pipe_support_for(NamedPipePlatformSupport::Unsupported {
        target_os: "linux",
    })
    .unwrap_err();
    assert_eq!(
        err,
        IpcFoundationError::UnsupportedPlatform { target_os: "linux" }
    );
}

#[test]
fn runtime_metadata_validates_schema_identity_and_rejects_secrets_or_traversal() {
    let identity = synthetic_profile_identity("dev-alpha");
    let other_identity = synthetic_profile_identity("dev-beta");

    let valid_meta = RuntimeMetadata {
        schema_version: 1,
        protocol_version: ProtocolVersion::new(1, 0),
        profile_hash: identity.profile_hash.clone(),
        instance_id: "inst-abc-123".to_string(),
        pid: 4242,
        started_at_unix_ms: 1_733_110_000_000,
        pipe_name: identity.pipe_name.clone(),
        token_file_name: expected_token_file_name(&identity.profile_hash),
        mode: RuntimeDaemonMode::Explicit,
        ready_at_utc: "2026-12-02T08:00:00Z".to_string(),
    };
    let raw = serde_json::to_vec(&valid_meta).expect("serialize metadata");
    let parsed = RuntimeMetadata::parse_json_bytes(&raw).expect("parse valid metadata");
    parsed
        .validate_against_identity(&identity)
        .expect("matches matching ProfileIdentity");

    // Cross-profile identity must fail mismatch check.
    assert_eq!(
        parsed.validate_against_identity(&other_identity),
        Err(IpcFoundationError::MetadataIdentityMismatch {
            field: "profile_hash"
        })
    );

    // Oversized (>16 KiB) metadata rejected prior to parsing.
    let huge = vec![b' '; MAX_RUNTIME_METADATA_BYTES + 1];
    assert_eq!(
        RuntimeMetadata::parse_json_bytes(&huge),
        Err(IpcFoundationError::MetadataTooLarge {
            len: MAX_RUNTIME_METADATA_BYTES + 1,
            max_bytes: MAX_RUNTIME_METADATA_BYTES,
        })
    );

    // Embedding `session_token` or unknown field must be rejected by deny_unknown_fields.
    let mut with_token: serde_json::Value = serde_json::from_slice(&raw).expect("value");
    with_token.as_object_mut().unwrap().insert(
        "session_token".to_string(),
        serde_json::json!(valid_hex_a()),
    );
    assert_eq!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&with_token).unwrap()),
        Err(IpcFoundationError::MetadataInvalidJson)
    );

    // Reject wrong schema_version.
    let mut bad_schema = valid_meta.clone();
    bad_schema.schema_version = 2;
    assert_eq!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&bad_schema).unwrap()),
        Err(IpcFoundationError::UnsupportedMetadataSchema {
            found: 2,
            expected: 1,
        })
    );

    // Reject unsupported future protocol minor version.
    let mut bad_proto = valid_meta.clone();
    bad_proto.protocol_version = ProtocolVersion::new(1, 1);
    assert_eq!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&bad_proto).unwrap()),
        Err(IpcFoundationError::MetadataValidationFailed {
            field: "protocol_version",
            reason: "unsupported protocol version in runtime metadata",
        })
    );

    // Reject token_file_name containing path separators or mismatching profile_hash.
    for bad_token_file in [
        format!("../engine-{}.token", identity.profile_hash),
        format!(r"C:\temp\engine-{}.token", identity.profile_hash),
        format!("sub/engine-{}.token", identity.profile_hash),
        "engine-0000000000000000.token".to_string(),
    ] {
        let mut m = valid_meta.clone();
        m.token_file_name = bad_token_file;
        assert!(matches!(
            RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&m).unwrap()),
            Err(IpcFoundationError::MetadataValidationFailed {
                field: "token_file_name",
                ..
            })
        ));
    }

    // Reject spoofed pipe_name.
    let mut bad_pipe = valid_meta.clone();
    bad_pipe.pipe_name = format!(r"\\other-host\pipe\gantry-engine-{}", identity.profile_hash);
    assert!(matches!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&bad_pipe).unwrap()),
        Err(IpcFoundationError::MetadataValidationFailed {
            field: "pipe_name",
            ..
        })
    ));

    // Reject zero PID, non-positive timestamp, and bad UTC timestamp.
    let mut bad_pid = valid_meta.clone();
    bad_pid.pid = 0;
    assert!(matches!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&bad_pid).unwrap()),
        Err(IpcFoundationError::MetadataValidationFailed { field: "pid", .. })
    ));

    let mut bad_ts = valid_meta.clone();
    bad_ts.started_at_unix_ms = 0;
    assert!(matches!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&bad_ts).unwrap()),
        Err(IpcFoundationError::MetadataValidationFailed {
            field: "started_at_unix_ms",
            ..
        })
    ));

    let mut bad_ready = valid_meta;
    bad_ready.ready_at_utc = "not-a-utc-timestamp".to_string();
    assert!(matches!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&bad_ready).unwrap()),
        Err(IpcFoundationError::MetadataValidationFailed {
            field: "ready_at_utc",
            ..
        })
    ));

    // Ensure ProfileIdentity::resolve_with_inputs path override works consistently too.
    let db_override = ProfileIdentity::resolve_with_inputs(
        Some(PathBuf::from(r"C:\gantry-synthetic\custom\runtime.db")),
        None,
        None,
        &std::env::temp_dir(),
        "S-1-5-21-1000-2000-3000-1001",
    )
    .expect("resolve db override");
    assert_eq!(
        parsed.validate_against_identity(&db_override),
        Err(IpcFoundationError::MetadataIdentityMismatch {
            field: "profile_hash"
        })
    );
}

fn sample_runtime_metadata(identity: &ProfileIdentity, ready_at_utc: &str) -> RuntimeMetadata {
    RuntimeMetadata {
        schema_version: 1,
        protocol_version: ProtocolVersion::new(1, 0),
        profile_hash: identity.profile_hash.clone(),
        instance_id: "inst-abc-123".to_string(),
        pid: 4242,
        started_at_unix_ms: 1_733_110_000_000,
        pipe_name: identity.pipe_name.clone(),
        token_file_name: expected_token_file_name(&identity.profile_hash),
        mode: RuntimeDaemonMode::Explicit,
        ready_at_utc: ready_at_utc.to_string(),
    }
}

#[test]
fn runtime_metadata_exact_16kb_boundary_and_nested_unknown_fields() {
    let identity = synthetic_profile_identity("dev-alpha");
    let meta = sample_runtime_metadata(&identity, "2026-12-02T08:00:00Z");
    let mut padded = serde_json::to_vec(&meta).expect("serialize metadata");
    assert!(padded.len() < MAX_RUNTIME_METADATA_BYTES);
    padded.resize(MAX_RUNTIME_METADATA_BYTES, b' ');
    assert_eq!(padded.len(), MAX_RUNTIME_METADATA_BYTES);

    let parsed = RuntimeMetadata::parse_json_bytes(&padded).expect("exact 16,384 bytes allowed");
    assert_eq!(parsed.profile_hash, identity.profile_hash);
    assert_eq!(parsed.pipe_name, identity.pipe_name);
    assert_eq!(parsed.pid, 4242);

    padded.push(b' ');
    assert_eq!(padded.len(), MAX_RUNTIME_METADATA_BYTES + 1);
    assert_eq!(
        RuntimeMetadata::parse_json_bytes(&padded),
        Err(IpcFoundationError::MetadataTooLarge {
            len: MAX_RUNTIME_METADATA_BYTES + 1,
            max_bytes: MAX_RUNTIME_METADATA_BYTES,
        })
    );

    let mut nested_unknown: serde_json::Value =
        serde_json::to_value(&meta).expect("metadata value");
    nested_unknown["protocol_version"] = serde_json::json!({"major": 1, "minor": 0, "extra": 1});
    assert_eq!(
        RuntimeMetadata::parse_json_bytes(&serde_json::to_vec(&nested_unknown).unwrap()),
        Err(IpcFoundationError::MetadataInvalidJson)
    );
}

#[test]
fn with_hex_str_panic_unwind_completes_without_double_panic() {
    let tok = SessionToken::parse_hex(valid_hex_a()).expect("valid token");
    let res = catch_unwind(AssertUnwindSafe(|| {
        tok.with_hex_str(|_hex| -> () {
            panic!("simulated caller panic inside with_hex_str");
        });
    }));
    assert!(res.is_err());
}

#[test]
fn runtime_metadata_utc_calendar_and_leap_year_policy() {
    let identity = synthetic_profile_identity("dev-alpha");

    let accepted = [
        "2024-02-29T00:00:00Z",
        "2000-02-29T23:59:59Z",
        "0000-01-01T00:00:00Z",
        "0000-02-29T00:00:00Z",
        "2026-04-30T23:59:59.999Z",
    ];
    for ts in accepted {
        let meta = sample_runtime_metadata(&identity, ts);
        let raw = serde_json::to_vec(&meta).expect("serialize");
        let parsed = RuntimeMetadata::parse_json_bytes(&raw)
            .unwrap_or_else(|err| panic!("expected accepted timestamp '{ts}', got {err:?}"));
        assert_eq!(parsed.ready_at_utc, ts);
    }

    let rejected = [
        "2026-02-29T00:00:00Z",
        "1900-02-29T00:00:00Z",
        "2026-02-31T00:00:00Z",
        "2026-04-31T00:00:00Z",
        "2026-06-15T12:34:60Z",
        "2026-12-02T08:00:00+00:00",
        "2026-12-02t08:00:00z",
    ];
    for ts in rejected {
        let meta = sample_runtime_metadata(&identity, ts);
        let raw = serde_json::to_vec(&meta).expect("serialize");
        let err = RuntimeMetadata::parse_json_bytes(&raw)
            .expect_err(&format!("expected rejected timestamp '{ts}'"));
        assert!(
            matches!(
                err,
                IpcFoundationError::MetadataValidationFailed {
                    field: "ready_at_utc",
                    ..
                }
            ),
            "unexpected error for '{ts}': {err:?}"
        );
    }
}
