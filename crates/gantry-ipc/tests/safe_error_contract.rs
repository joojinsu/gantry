use std::collections::HashSet;

use gantry_app::AppError;
use gantry_ipc::{
    project_app_error_to_wire, IpcClientError, IpcDiagnosticSeverity, IpcDispatchPhase,
    IpcErrorCategory, IpcErrorCode, IpcLocalErrorCode, IpcOperation, IpcSafeEntityKind,
    IpcSafeErrorDetails, IpcSafeErrorEnvelope, IpcSafeValidationCode, IpcValidationCode,
    ALL_IPC_ERROR_CATEGORIES, MAX_SAFE_DIAGNOSTIC_POSITION, MAX_SAFE_ERROR_SUMMARY_BYTES,
    MAX_SAFE_VALIDATION_DIAGNOSTICS,
};

fn assert_no_sentinels_in_envelope(env: &IpcSafeErrorEnvelope, sentinels: &[&str]) {
    let serialized = serde_json::to_string(env).expect("serialize safe envelope");
    for sentinel in sentinels {
        assert!(
            !serialized.contains(sentinel),
            "sentinel '{sentinel}' leaked into serialized envelope: {serialized}"
        );
        assert!(
            !env.summary.contains(sentinel),
            "sentinel '{sentinel}' leaked into summary: {}",
            env.summary
        );
    }
    assert!(
        env.summary.len() <= MAX_SAFE_ERROR_SUMMARY_BYTES,
        "summary exceeded 256 bytes: {}",
        env.summary.len()
    );
}

#[test]
fn projects_all_nine_app_error_variants_without_leaking_secrets() {
    let secret_path = r"C:\Users\alice\secret-project\.gantry\harness.toml";
    let secret_sql = "SELECT secret FROM tokens WHERE id = 'raw-sql-sentinel'";
    let secret_msg = "RAW_MESSAGE_SENTINEL_12345";
    let secret_op = "custom_dynamic_op_sentinel";
    let secret_id = "user_custom_secret_id_sentinel";

    let valid_prj_uuid = "prj_550e8400-e29b-41d4-a716-446655440000";

    let validation_err: AppError = serde_json::from_value(serde_json::json!({
        "code": "ValidationFailed",
        "details": {
            "message": format!("{secret_msg} {secret_path}"),
            "diagnostics": [
                {
                    "code": "MANIFEST_INVALID_ID",
                    "severity": "Error",
                    "path": secret_path,
                    "line": 12,
                    "column": 5,
                    "message": secret_sql
                }
            ]
        }
    }))
    .expect("deserialize AppError::ValidationFailed");

    let cases = vec![
        AppError::Domain {
            message: format!("{secret_msg} {secret_sql}"),
        },
        validation_err,
        AppError::PolicyViolation {
            rule: "PATH_TRAVERSAL".to_string(),
            message: secret_path.to_string(),
        },
        AppError::ApprovalError {
            message: format!("{secret_msg} {secret_path}"),
        },
        AppError::Conflict {
            kind: "STALE_HASH_CONFLICT".to_string(),
            message: secret_msg.to_string(),
        },
        AppError::Storage {
            operation: secret_op.to_string(),
            message: format!("{secret_sql} {secret_path}"),
        },
        AppError::Filesystem {
            operation: "read_project_file".to_string(),
            message: secret_path.to_string(),
        },
        AppError::Configuration {
            message: secret_path.to_string(),
        },
        AppError::NotFound {
            entity: "Project".to_string(),
            id: valid_prj_uuid.to_string(),
        },
        AppError::NotFound {
            entity: "GraphDefinition".to_string(),
            id: secret_path.to_string(),
        },
        AppError::NotFound {
            entity: "Mission".to_string(),
            id: secret_id.to_string(),
        },
    ];

    let sentinels = [secret_path, secret_sql, secret_msg, secret_op, secret_id];
    let mut seen_categories = HashSet::new();

    for err in cases {
        let env = project_app_error_to_wire(&err);
        seen_categories.insert(env.category);
        assert_no_sentinels_in_envelope(&env, &sentinels);
    }

    assert_eq!(seen_categories.len(), 9);
}

#[test]
fn closed_categories_fallbacks_and_deny_unknown_fields() {
    assert_eq!(ALL_IPC_ERROR_CATEGORIES.len(), 13);

    // Unknown category/code/detail deserialization fails closed.
    assert!(serde_json::from_str::<IpcErrorCategory>(r#""unknown_cat""#).is_err());
    assert!(serde_json::from_str::<IpcErrorCode>(r#""DYNAMIC_ARBITRARY_CODE""#).is_err());

    let valid = IpcSafeErrorEnvelope::from_fixed(
        IpcErrorCategory::Domain,
        IpcErrorCode::DomainError,
        false,
        false,
        None,
    );
    let mut val = serde_json::to_value(&valid).expect("to_value");
    val.as_object_mut()
        .unwrap()
        .insert("extra_wire_field".to_string(), serde_json::json!(true));
    assert!(serde_json::from_value::<IpcSafeErrorEnvelope>(val).is_err());

    // Unmapped dynamic Storage / Conflict / Policy / NotFound map to fixed Unspecified* fallbacks.
    let unmapped_storage = project_app_error_to_wire(&AppError::Storage {
        operation: "select_from_secret_table".to_string(),
        message: "raw sqlite error".to_string(),
    });
    assert_eq!(unmapped_storage.category, IpcErrorCategory::Storage);
    assert_eq!(unmapped_storage.code, IpcErrorCode::UnspecifiedStorage);
    assert!(!unmapped_storage.retryable);
    assert!(!unmapped_storage.outcome_unknown);

    let unmapped_conflict = project_app_error_to_wire(&AppError::Conflict {
        kind: "CUSTOM_CONFLICT_XYZ".to_string(),
        message: "raw".to_string(),
    });
    assert_eq!(unmapped_conflict.code, IpcErrorCode::UnspecifiedConflict);
    assert!(!unmapped_conflict.retryable);

    let unmapped_policy = project_app_error_to_wire(&AppError::PolicyViolation {
        rule: "CUSTOM_POLICY_XYZ".to_string(),
        message: "raw".to_string(),
    });
    assert_eq!(
        unmapped_policy.code,
        IpcErrorCode::UnspecifiedPolicyViolation
    );

    let unmapped_fs = project_app_error_to_wire(&AppError::Filesystem {
        operation: "custom_fs_op".to_string(),
        message: r"C:\secret\path".to_string(),
    });
    assert_eq!(unmapped_fs.code, IpcErrorCode::UnspecifiedFilesystem);
    assert!(!unmapped_fs.outcome_unknown);

    let unknown_entity = project_app_error_to_wire(&AppError::NotFound {
        entity: "SecretCustomEntity".to_string(),
        id: "prj_550e8400-e29b-41d4-a716-446655440000".to_string(),
    });
    assert_eq!(unknown_entity.code, IpcErrorCode::UnspecifiedNotFound);
    assert_eq!(
        unknown_entity.details,
        Some(IpcSafeErrorDetails::OpaqueEntityRef {
            entity: IpcSafeEntityKind::Unknown,
            opaque_id: None,
        })
    );

    // Reject unknown field inside OpaqueEntityRef and ValidationCodes.
    let bad_details = serde_json::json!({
        "detail_kind": "opaque_entity_ref",
        "entity": "project",
        "opaque_id": null,
        "extra": 1
    });
    assert!(serde_json::from_value::<IpcSafeErrorDetails>(bad_details).is_err());

    let bad_diag = serde_json::json!({
        "code": "MANIFEST_MISSING",
        "severity": "error",
        "line": 1,
        "column": 1,
        "path": ".gantry/harness.toml"
    });
    assert!(serde_json::from_value::<IpcSafeValidationCode>(bad_diag).is_err());
}

#[test]
fn typed_entity_strict_40_char_uuidv4_parser_and_suppression() {
    let valid_uuid = "550e8400-e29b-41d4-a716-446655440000";
    let uuid_kinds = [
        (IpcSafeEntityKind::Project, "prj"),
        (IpcSafeEntityKind::HarnessSnapshot, "hsn"),
        (IpcSafeEntityKind::ChangeRequest, "chg"),
        (IpcSafeEntityKind::ApprovalRequest, "apr"),
        (IpcSafeEntityKind::Mission, "msn"),
        (IpcSafeEntityKind::Task, "tsk"),
        (IpcSafeEntityKind::GraphRun, "run"),
    ];

    for (kind, prefix) in uuid_kinds {
        let valid_id = format!("{prefix}_{valid_uuid}");
        assert_eq!(valid_id.len(), 40);
        assert_eq!(kind.parse_strict_opaque_id(&valid_id), Some(valid_id));

        // Reject wrong prefix, uppercase, wrong length, wrong version/variant, non-ASCII, arbitrary IDs.
        let invalid_inputs = [
            format!("bad_{valid_uuid}"),
            format!("{prefix}_550E8400-E29B-41D4-A716-446655440000"),
            format!("{prefix}_550e8400-e29b-11d4-a716-446655440000"), // UUID v1 instead of v4
            format!("{prefix}_550e8400-e29b-41d4-0716-446655440000"), // invalid variant '0'
            format!("{prefix}_550e8400e29b41d4a716446655440000"),     // missing hyphens
            format!("{prefix}_alpha-01"),
            format!("{prefix}_{valid_uuid}extra"),
            "prj_\u{00e9}50e8400-e29b-41d4-a716-446655440000".to_string(),
            String::new(),
        ];
        for bad in invalid_inputs {
            assert_eq!(
                kind.parse_strict_opaque_id(&bad),
                None,
                "expected None for invalid opaque id '{bad}' on {kind:?}"
            );
        }
    }

    // Path/user-defined entity kinds ALWAYS suppress opaque_id even with valid UUID strings.
    let suppressed_kinds = [
        IpcSafeEntityKind::GraphDefinition,
        IpcSafeEntityKind::HarnessArtifact,
        IpcSafeEntityKind::HarnessFileOnDisk,
        IpcSafeEntityKind::Tool,
        IpcSafeEntityKind::ProviderProfile,
        IpcSafeEntityKind::Unknown,
    ];
    for kind in suppressed_kinds {
        assert_eq!(
            kind.parse_strict_opaque_id(".gantry/graphs/demo.json"),
            None
        );
        assert_eq!(
            kind.parse_strict_opaque_id(&format!("prj_{valid_uuid}")),
            None
        );
    }
}

#[test]
fn validation_diagnostic_allowlist_position_bounds_and_32_cap_truncation() {
    let mut diagnostics = Vec::new();
    for i in 0..40usize {
        let (code, sev, line, col) = match i {
            0 => ("UNKNOWN_DYNAMIC_CODE_SECRET", "Info", 0usize, 5usize),
            1 => (
                "POLICY_WEAKENING_RULE_REMOVED",
                "Warn",
                MAX_SAFE_DIAGNOSTIC_POSITION + 1,
                10usize,
            ),
            2 => (
                "BudgetExceeded",
                "Error",
                MAX_SAFE_DIAGNOSTIC_POSITION,
                1usize,
            ),
            _ => ("MANIFEST_PARSE_ERROR", "Error", i + 1, i + 2),
        };
        diagnostics.push(serde_json::json!({
            "code": code,
            "severity": sev,
            "path": format!("C:/secret/file_{i}.toml"),
            "line": line,
            "column": col,
            "message": format!("raw secret message {i}")
        }));
    }

    let err: AppError = serde_json::from_value(serde_json::json!({
        "code": "ValidationFailed",
        "details": {
            "message": "raw validation summary with secret/path",
            "diagnostics": diagnostics
        }
    }))
    .expect("deserialize 40 diagnostics");

    let env = project_app_error_to_wire(&err);
    assert_eq!(env.category, IpcErrorCategory::ValidationFailed);
    assert_eq!(env.code, IpcErrorCode::ValidationFailed);
    assert!(!env.retryable);
    assert!(!env.outcome_unknown);

    let wire_json = serde_json::to_string(&env).expect("serialize envelope");
    assert!(!wire_json.contains("\"path\""));
    assert!(!wire_json.contains("\"message\""));
    assert!(!wire_json.contains("C:/secret"));
    assert!(!wire_json.contains("raw secret message"));
    assert!(!wire_json.contains("UNKNOWN_DYNAMIC_CODE_SECRET"));

    match env.details.expect("details") {
        IpcSafeErrorDetails::ValidationCodes {
            diagnostics,
            total_count,
            truncated,
        } => {
            assert_eq!(total_count, 40);
            assert!(truncated);
            assert_eq!(diagnostics.len(), MAX_SAFE_VALIDATION_DIAGNOSTICS);

            assert_eq!(
                diagnostics[0].code,
                IpcValidationCode::UnspecifiedValidationCode
            );
            assert_eq!(diagnostics[0].severity, IpcDiagnosticSeverity::Info);
            assert_eq!(diagnostics[0].line, None); // 0 rejected
            assert_eq!(diagnostics[0].column, Some(5));

            assert_eq!(
                diagnostics[1].code,
                IpcValidationCode::PolicyWeakeningRuleRemoved
            );
            assert_eq!(diagnostics[1].severity, IpcDiagnosticSeverity::Warn);
            assert_eq!(diagnostics[1].line, None); // > 1_000_000 rejected
            assert_eq!(diagnostics[1].column, Some(10));

            assert_eq!(diagnostics[2].code, IpcValidationCode::BudgetExceeded);
            assert_eq!(diagnostics[2].severity, IpcDiagnosticSeverity::Error);
            assert_eq!(diagnostics[2].line, Some(1_000_000));
            assert_eq!(diagnostics[2].column, Some(1));
        }
        other => panic!("unexpected details variant: {other:?}"),
    }
}

#[test]
fn client_error_dispatch_phases_retryability_and_outcome_unknown_matrix() {
    // 1. Server Remote busy -> (retryable=true, outcome_unknown=false)
    let busy = IpcClientError::Remote(IpcSafeErrorEnvelope::heavy_op_busy());
    assert_eq!(busy.phase(), IpcDispatchPhase::ResponseReceived);
    assert!(busy.retryable());
    assert!(!busy.outcome_unknown());

    // Storage transient busy vs corruption
    let storage_busy = project_app_error_to_wire(&AppError::Storage {
        operation: "STORAGE_TRANSIENT_BUSY".to_string(),
        message: "db locked".to_string(),
    });
    assert!(storage_busy.retryable);
    assert!(!storage_busy.outcome_unknown);

    let storage_corrupt = project_app_error_to_wire(&AppError::Storage {
        operation: "STORAGE_CORRUPT_OR_UNAVAILABLE".to_string(),
        message: "corrupt".to_string(),
    });
    assert!(!storage_corrupt.retryable);
    assert!(!storage_corrupt.outcome_unknown);

    // Uncertain server-side conflict / fs apply -> (retryable=false, outcome_unknown=true)
    let uncertain_lock = project_app_error_to_wire(&AppError::Conflict {
        kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
        message: "uncertain".to_string(),
    });
    assert!(!uncertain_lock.retryable);
    assert!(uncertain_lock.outcome_unknown);

    // 2. Before dispatch -> NotDispatched, outcome_unknown=false
    let before_busy = IpcClientError::TransportBeforeDispatch {
        code: IpcLocalErrorCode::PipeConnectBusy,
        retryable: true,
    };
    assert_eq!(before_busy.phase(), IpcDispatchPhase::NotDispatched);
    assert!(before_busy.retryable());
    assert!(!before_busy.outcome_unknown());

    // 3. After dispatch: Query -> (retryable=true, outcome_unknown=true)
    let query_lost = IpcClientError::transport_after_dispatch(
        IpcLocalErrorCode::ResponseReadTimeout,
        IpcOperation::GetMission,
        false,
    );
    assert_eq!(
        query_lost.phase(),
        IpcDispatchPhase::DispatchedOutcomeUnknown
    );
    assert!(query_lost.retryable());
    assert!(query_lost.outcome_unknown());

    // 4. After dispatch: Non-persistent mutation -> NEVER retryable even WITH idempotency key -> (false, true)
    let non_idemp_with_key = IpcClientError::transport_after_dispatch(
        IpcLocalErrorCode::PipeDisconnectedAfterDispatch,
        IpcOperation::ApplyApprovedHarnessChange,
        true,
    );
    assert_eq!(
        non_idemp_with_key.phase(),
        IpcDispatchPhase::DispatchedOutcomeUnknown
    );
    assert!(!non_idemp_with_key.retryable());
    assert!(non_idemp_with_key.outcome_unknown());

    // 5. After dispatch: Persistent-idempotent mutation WITHOUT key -> (false, true)
    let idemp_no_key = IpcClientError::transport_after_dispatch(
        IpcLocalErrorCode::ResponseReadTimeout,
        IpcOperation::CreateMission,
        false,
    );
    assert!(!idemp_no_key.retryable());
    assert!(idemp_no_key.outcome_unknown());

    // 6. After dispatch: Persistent-idempotent mutation WITH key -> (true, true)
    let idemp_with_key = IpcClientError::transport_after_dispatch(
        IpcLocalErrorCode::ResponseReadTimeout,
        IpcOperation::CreateMission,
        true,
    );
    assert_eq!(
        idemp_with_key.phase(),
        IpcDispatchPhase::DispatchedOutcomeUnknown
    );
    assert!(idemp_with_key.retryable());
    assert!(idemp_with_key.outcome_unknown());

    // 7. Protocol / Security / Unsupported -> always non-retryable
    let proto_err = IpcClientError::ProtocolViolation {
        code: IpcLocalErrorCode::FrameDecodingInvalid,
        after_dispatch: false,
    };
    assert!(!proto_err.retryable());
    assert!(!proto_err.outcome_unknown());

    let sec_err = IpcClientError::SecurityRejected {
        code: IpcLocalErrorCode::PeerIdentityVerificationFailed,
    };
    assert!(!sec_err.retryable());
    assert!(!sec_err.outcome_unknown());
    assert_eq!(sec_err.cli_exit_code(), 3);

    let async_req = IpcClientError::async_job_api_required();
    assert_eq!(async_req.phase(), IpcDispatchPhase::NotDispatched);
    assert!(!async_req.retryable());
    assert!(!async_req.outcome_unknown());
}

#[test]
fn legacy_display_app_error_never_creates_empty_not_found_id() {
    let suppressed_not_found =
        IpcClientError::Remote(project_app_error_to_wire(&AppError::NotFound {
            entity: "GraphDefinition".to_string(),
            id: ".gantry/graphs/secret.json".to_string(),
        }));
    let legacy = suppressed_not_found.to_legacy_display_app_error();
    match &legacy {
        AppError::NotFound { id, .. } => {
            panic!("legacy display projection must never fabricate NotFound with empty/suppressed id (got '{id}')");
        }
        AppError::Domain { message } => {
            assert!(!message.is_empty());
            assert!(!message.contains("secret.json"));
        }
        other => panic!("unexpected legacy variant: {other:?}"),
    }
    assert_eq!(legacy.exit_code(), 1);
    assert_eq!(suppressed_not_found.cli_exit_code(), 1);

    let safe_uuid_not_found =
        IpcClientError::Remote(project_app_error_to_wire(&AppError::NotFound {
            entity: "Project".to_string(),
            id: "prj_550e8400-e29b-41d4-a716-446655440000".to_string(),
        }));
    assert_eq!(
        safe_uuid_not_found.to_legacy_display_app_error(),
        AppError::NotFound {
            entity: "Project".to_string(),
            id: "prj_550e8400-e29b-41d4-a716-446655440000".to_string(),
        }
    );

    let validation_remote = IpcClientError::Remote(project_app_error_to_wire(
        &serde_json::from_value::<AppError>(serde_json::json!({
            "code": "ValidationFailed",
            "details": { "message": "raw secret", "diagnostics": [] }
        }))
        .unwrap(),
    ));
    assert_eq!(validation_remote.cli_exit_code(), 2);
    assert_eq!(
        validation_remote.to_legacy_display_app_error().exit_code(),
        2
    );

    let conflict_remote = IpcClientError::Remote(project_app_error_to_wire(&AppError::Conflict {
        kind: "STALE_HASH_CONFLICT".to_string(),
        message: "raw".to_string(),
    }));
    assert_eq!(conflict_remote.cli_exit_code(), 4);
    assert_eq!(conflict_remote.to_legacy_display_app_error().exit_code(), 4);
}

#[test]
fn aud_s1b_01_unsupported_operation_messages_match_error_code() {
    let async_err = IpcClientError::UnsupportedOperation {
        code: IpcErrorCode::IpcAsyncJobApiRequired,
    };
    assert_eq!(
        async_err.to_legacy_display_app_error(),
        AppError::Domain {
            message: "operation requires async job API in a later protocol revision".to_string(),
        }
    );

    let cap_err = IpcClientError::UnsupportedOperation {
        code: IpcErrorCode::IpcUnsupportedCapability,
    };
    assert_eq!(
        cap_err.to_legacy_display_app_error(),
        AppError::Domain {
            message: "operation requires an unsupported IPC capability".to_string(),
        }
    );

    let other_err = IpcClientError::UnsupportedOperation {
        code: IpcErrorCode::DomainError,
    };
    assert_eq!(
        other_err.to_legacy_display_app_error(),
        AppError::Domain {
            message: "unsupported IPC operation: DOMAIN_ERROR".to_string(),
        }
    );
}

#[test]
fn mvp_policy_conflict_and_fs_codes_preserve_specific_wire_mappings() {
    let pol = project_app_error_to_wire(&AppError::PolicyViolation {
        rule: "PROJECT_NOT_ONBOARDED".to_string(),
        message: "onboard C:\\Users\\secret\\repo".to_string(),
    });
    assert_eq!(pol.code, IpcErrorCode::ProjectNotOnboarded);
    assert!(!pol.summary.contains("C:\\Users"));

    let git_env = project_app_error_to_wire(&AppError::PolicyViolation {
        rule: "GIT_STAGE_FORBIDDEN_PATH".to_string(),
        message: "secret .env".to_string(),
    });
    assert_eq!(git_env.code, IpcErrorCode::GitStageForbiddenPath);

    let git_path = project_app_error_to_wire(&AppError::PolicyViolation {
        rule: "GIT_EXPLICIT_PATH_REQUIRED".to_string(),
        message: "bad arg".to_string(),
    });
    assert_eq!(git_path.code, IpcErrorCode::GitExplicitPathRequired);

    let drift = project_app_error_to_wire(&AppError::Conflict {
        kind: "STAGED_DIFF_DRIFT_DETECTED".to_string(),
        message: "digest mismatch".to_string(),
    });
    assert_eq!(drift.code, IpcErrorCode::StagedDiffDriftDetected);

    let fs_op = project_app_error_to_wire(&AppError::Filesystem {
        operation: "git_add_explicit".to_string(),
        message: "C:\\Users\\secret\\repo".to_string(),
    });
    assert_eq!(fs_op.code, IpcErrorCode::FilesystemWriteFailed);
}
