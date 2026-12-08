use gantry_ipc::{
    evaluate_handshake, negotiate_version, HandshakeAck, HandshakeRejectCode, HandshakeRequest,
    HandshakeServerContext, IpcCapability, IpcClientKind, IpcDaemonState, ProtocolVersion,
    SessionToken, CURRENT_PROTOCOL_VERSION, MAX_POST_AUTH_FRAME_BYTES,
};

fn valid_hex_token() -> &'static str {
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
}

fn other_hex_token() -> &'static str {
    "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
}

fn sample_request_json(overrides: &[(&str, serde_json::Value)]) -> String {
    let mut obj = serde_json::json!({
        "protocol_version": { "major": 1, "minor": 0 },
        "profile_hash": "a1b2c3d4e5f60708",
        "session_token": valid_hex_token(),
        "client_kind": "cli",
        "client_version": "0.1.0",
        "client_id": "gantry-cli",
        "capabilities": ["unary_v1"]
    });
    if let Some(map) = obj.as_object_mut() {
        for (k, v) in overrides {
            map.insert((*k).to_string(), v.clone());
        }
    }
    serde_json::to_string(&obj).expect("serialize test request")
}

#[test]
fn protocol_version_numeric_ordering_and_negotiation() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(1, 0));
    assert!(ProtocolVersion::new(1, 2) < ProtocolVersion::new(1, 10));
    assert!(ProtocolVersion::new(1, 99) < ProtocolVersion::new(2, 0));

    // Exact match passes.
    assert_eq!(
        negotiate_version(ProtocolVersion::new(1, 0), ProtocolVersion::new(1, 0)),
        Some(ProtocolVersion::new(1, 0))
    );
    // Future minor on client fails fail-closed.
    assert_eq!(
        negotiate_version(ProtocolVersion::new(1, 0), ProtocolVersion::new(1, 1)),
        None
    );
    // Older compatible minor negotiates down to client's supported minor within same major.
    assert_eq!(
        negotiate_version(ProtocolVersion::new(1, 2), ProtocolVersion::new(1, 0)),
        Some(ProtocolVersion::new(1, 0))
    );
    // Major mismatch always rejected.
    assert_eq!(
        negotiate_version(ProtocolVersion::new(1, 0), ProtocolVersion::new(2, 0)),
        None
    );
    assert_eq!(
        negotiate_version(ProtocolVersion::new(1, 0), ProtocolVersion::new(0, 9)),
        None
    );
}

#[test]
fn capability_supports_unary_v1_and_async_jobs_v1_only() {
    assert_eq!(IpcCapability::UnaryV1.as_str(), "unary_v1");
    assert_eq!(IpcCapability::AsyncJobsV1.as_str(), "async_jobs_v1");
    assert_eq!(
        IpcCapability::parse_supported("unary_v1"),
        Some(IpcCapability::UnaryV1)
    );
    assert_eq!(
        IpcCapability::parse_supported("async_jobs_v1"),
        Some(IpcCapability::AsyncJobsV1)
    );
    assert_eq!(IpcCapability::parse_supported("event_push_v1"), None);
    assert_eq!(IpcCapability::parse_supported(""), None);
}

#[test]
fn handshake_request_denies_unknown_fields_and_redacts_debug() {
    let raw = sample_request_json(&[]);
    let req: HandshakeRequest = serde_json::from_str(&raw).expect("valid handshake request");
    assert_eq!(req.client_kind, IpcClientKind::Cli);

    let dbg = format!("{req:?}");
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains(valid_hex_token()));

    // Unknown field must fail deserialization cleanly.
    let mut with_extra: serde_json::Value = serde_json::from_str(&raw).expect("json");
    with_extra
        .as_object_mut()
        .unwrap()
        .insert("extra_field".to_string(), serde_json::json!(true));
    assert!(serde_json::from_value::<HandshakeRequest>(with_extra).is_err());

    // Invalid token in JSON must fail without leaking token content in serde error.
    let bad_tok = sample_request_json(&[(
        "session_token",
        serde_json::json!("not_a_real_secret_value"),
    )]);
    let err = serde_json::from_str::<HandshakeRequest>(&bad_tok).unwrap_err();
    assert!(!err.to_string().contains("not_a_real_secret_value"));
}

#[test]
fn evaluate_handshake_accepts_valid_and_rejects_with_fixed_codes() {
    let expected_token = SessionToken::parse_hex(valid_hex_token()).expect("token");
    let ctx = HandshakeServerContext {
        server_version: CURRENT_PROTOCOL_VERSION,
        daemon_instance_id: "inst-1234",
        profile_hash: "a1b2c3d4e5f60708",
        daemon_state: IpcDaemonState::Ready,
        latest_event_seq: 42,
        expected_token: &expected_token,
    };

    // 1. Happy path
    let ok_req: HandshakeRequest =
        serde_json::from_str(&sample_request_json(&[])).expect("parse ok req");
    let ack = evaluate_handshake(&ok_req, &ctx);
    assert_eq!(
        ack,
        HandshakeAck::Accepted {
            negotiated_version: ProtocolVersion::new(1, 0),
            daemon_instance_id: "inst-1234".to_string(),
            profile_hash: "a1b2c3d4e5f60708".to_string(),
            daemon_state: IpcDaemonState::Ready,
            latest_event_seq: 42,
            max_frame_size: MAX_POST_AUTH_FRAME_BYTES as u32,
            supported_capabilities: vec![IpcCapability::UnaryV1],
        }
    );
    let ack_json = serde_json::to_string(&ack).expect("serialize ack");
    assert!(ack_json.contains("\"unary_v1\""));
    assert!(!ack_json.contains("event_push_v1"));
    assert!(!ack_json.contains("async_jobs_v1"));

    // 2. Version mismatch
    let bad_ver: HandshakeRequest = serde_json::from_str(&sample_request_json(&[(
        "protocol_version",
        serde_json::json!({"major": 1, "minor": 1}),
    )]))
    .expect("parse");
    assert_eq!(
        evaluate_handshake(&bad_ver, &ctx),
        HandshakeAck::Rejected {
            server_version: CURRENT_PROTOCOL_VERSION,
            reject_code: HandshakeRejectCode::IpcProtocolVersionMismatch,
        }
    );

    // 3. Unsupported capability (all requested capabilities are mandatory)
    for bad_caps in [
        serde_json::json!(["event_push_v1"]),
        serde_json::json!(["unary_v1", "event_push_v1"]),
    ] {
        let req: HandshakeRequest =
            serde_json::from_str(&sample_request_json(&[("capabilities", bad_caps)]))
                .expect("parse");
        assert_eq!(
            evaluate_handshake(&req, &ctx),
            HandshakeAck::Rejected {
                server_version: CURRENT_PROTOCOL_VERSION,
                reject_code: HandshakeRejectCode::IpcUnsupportedCapability,
            }
        );
    }

    // 4. Profile mismatch (valid 16-hex digest belonging to different profile)
    let diff_profile: HandshakeRequest = serde_json::from_str(&sample_request_json(&[(
        "profile_hash",
        serde_json::json!("0011223344556677"),
    )]))
    .expect("parse");
    assert_eq!(
        evaluate_handshake(&diff_profile, &ctx),
        HandshakeAck::Rejected {
            server_version: CURRENT_PROTOCOL_VERSION,
            reject_code: HandshakeRejectCode::IpcProfileMismatch,
        }
    );

    // 5. Authentication failed (wrong 256-bit token)
    let bad_auth: HandshakeRequest = serde_json::from_str(&sample_request_json(&[(
        "session_token",
        serde_json::json!(other_hex_token()),
    )]))
    .expect("parse");
    assert_eq!(
        evaluate_handshake(&bad_auth, &ctx),
        HandshakeAck::Rejected {
            server_version: CURRENT_PROTOCOL_VERSION,
            reject_code: HandshakeRejectCode::IpcAuthenticationFailed,
        }
    );

    // 6. Malformed handshake (empty capabilities / malformed profile_hash)
    let empty_caps: HandshakeRequest = serde_json::from_str(&sample_request_json(&[(
        "capabilities",
        serde_json::json!([]),
    )]))
    .expect("parse");
    assert_eq!(
        evaluate_handshake(&empty_caps, &ctx),
        HandshakeAck::Rejected {
            server_version: CURRENT_PROTOCOL_VERSION,
            reject_code: HandshakeRejectCode::IpcMalformedHandshake,
        }
    );

    let bad_hash: HandshakeRequest = serde_json::from_str(&sample_request_json(&[(
        "profile_hash",
        serde_json::json!("../bad_hash"),
    )]))
    .expect("parse");
    assert_eq!(
        evaluate_handshake(&bad_hash, &ctx),
        HandshakeAck::Rejected {
            server_version: CURRENT_PROTOCOL_VERSION,
            reject_code: HandshakeRejectCode::IpcMalformedHandshake,
        }
    );

    // Verify exact fixed wire code strings for all 5 rejection codes.
    let expected_wire_codes = [
        (
            HandshakeRejectCode::IpcProtocolVersionMismatch,
            "IPC_PROTOCOL_VERSION_MISMATCH",
        ),
        (
            HandshakeRejectCode::IpcUnsupportedCapability,
            "IPC_UNSUPPORTED_CAPABILITY",
        ),
        (
            HandshakeRejectCode::IpcProfileMismatch,
            "IPC_PROFILE_MISMATCH",
        ),
        (
            HandshakeRejectCode::IpcAuthenticationFailed,
            "IPC_AUTHENTICATION_FAILED",
        ),
        (
            HandshakeRejectCode::IpcMalformedHandshake,
            "IPC_MALFORMED_HANDSHAKE",
        ),
    ];
    for (code, wire_str) in expected_wire_codes {
        let rej = HandshakeAck::Rejected {
            server_version: CURRENT_PROTOCOL_VERSION,
            reject_code: code,
        };
        let serialized = serde_json::to_string(&rej).expect("serialize rejected");
        assert!(serialized.contains(wire_str));
        let roundtrip: HandshakeAck = serde_json::from_str(&serialized).expect("roundtrip ack");
        assert_eq!(roundtrip, rej);
    }
}

#[test]
fn handshake_ack_and_nested_protocol_version_deny_unknown_fields() {
    let nested_extra = sample_request_json(&[(
        "protocol_version",
        serde_json::json!({"major": 1, "minor": 0, "patch": 0}),
    )]);
    assert!(serde_json::from_str::<HandshakeRequest>(&nested_extra).is_err());

    let accepted = HandshakeAck::Accepted {
        negotiated_version: ProtocolVersion::new(1, 0),
        daemon_instance_id: "inst-1234".to_string(),
        profile_hash: "a1b2c3d4e5f60708".to_string(),
        daemon_state: IpcDaemonState::Ready,
        latest_event_seq: 1,
        max_frame_size: MAX_POST_AUTH_FRAME_BYTES as u32,
        supported_capabilities: vec![IpcCapability::UnaryV1],
    };
    let mut accepted_val = serde_json::to_value(&accepted).expect("to_value accepted");
    accepted_val
        .as_object_mut()
        .unwrap()
        .insert("extra_ack_field".to_string(), serde_json::json!(true));
    assert!(serde_json::from_str::<HandshakeAck>(&accepted_val.to_string()).is_err());

    let rejected = HandshakeAck::Rejected {
        server_version: CURRENT_PROTOCOL_VERSION,
        reject_code: HandshakeRejectCode::IpcMalformedHandshake,
    };
    let mut rejected_val = serde_json::to_value(&rejected).expect("to_value rejected");
    rejected_val
        .as_object_mut()
        .unwrap()
        .insert("extra_reject_field".to_string(), serde_json::json!("oops"));
    assert!(serde_json::from_str::<HandshakeAck>(&rejected_val.to_string()).is_err());
}
