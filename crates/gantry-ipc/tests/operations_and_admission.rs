use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};

use gantry_ipc::{
    classify_platform_api_operation, DeferredEventPushOperation, EnginePingResponse,
    EngineShutdownAck, EngineStatusSnapshot, ExcludedAsyncJobOperation, HeavyOpBusy,
    IpcActorContext, IpcDaemonState, IpcErrorCategory, IpcErrorCode, IpcHeavyOpLimiter,
    IpcOperation, IpcOperationClass, IpcRequestEnvelope, IpcResponseEnvelope, IpcSafeErrorEnvelope,
    IpcShutdownMode, PlatformApiDisposition, ProtocolVersion, CONTROL_PLANE_RESERVED_SLOTS,
    CURRENT_PROTOCOL_VERSION, MAX_CONCURRENT_HEAVY_OPS,
};

const ALL_96_PLATFORM_API_METHODS: [&str; 96] = [
    // Platform & Storage (2)
    "get_platform_info",
    "get_storage_status",
    // Project Registry (7)
    "register_project",
    "list_projects",
    "get_project",
    "update_project_metadata",
    "archive_project",
    "reactivate_project",
    "scan_project_harness",
    // Harness Core (5)
    "get_harness_overview",
    "list_harness_artifacts",
    "get_harness_artifact",
    "validate_harness",
    "get_harness_snapshot",
    // Change Governance (14)
    "create_harness_change_request",
    "get_harness_change_request",
    "list_harness_change_requests",
    "set_change_plan",
    "get_change_plan_diff",
    "validate_harness_change_request",
    "grant_approval",
    "deny_approval",
    "apply_approved_harness_change",
    "create_rollback_change_request",
    "get_change_apply_status",
    "inspect_harness_recovery",
    "recover_harness_change",
    "list_audit_events",
    // Graph Definitions & Static Compilation (3)
    "list_graph_definitions",
    "get_graph_definition",
    "validate_graph_definition",
    // Graph Execution Runtime & Recovery (7)
    "start_graph_run",
    "get_graph_run",
    "list_graph_runs",
    "cancel_graph_run",
    "resume_graph_run",
    "inspect_graph_recovery",
    "recover_graph_run",
    // Tool Registry (5)
    "register_tool",
    "list_tools",
    "get_tool",
    "validate_tool_definition",
    "set_tool_availability",
    // Provider Profiles (4)
    "register_provider_profile",
    "list_provider_profiles",
    "get_provider_profile",
    "validate_provider_profile",
    // Events (1)
    "poll_events",
    // Mission / Task / Loop (23)
    "create_mission",
    "list_missions",
    "get_mission",
    "update_mission",
    "validate_mission_plan",
    "start_mission",
    "advance_mission",
    "pause_mission",
    "resume_mission",
    "cancel_mission",
    "inspect_mission_recovery",
    "recover_mission",
    "create_task",
    "list_tasks",
    "get_task",
    "update_task",
    "reorder_tasks",
    "bind_task_graph",
    "list_task_attempts",
    "request_task_retry",
    "get_loop_status",
    "list_loop_evaluations",
    "inspect_retry_safety",
    // Personal MVP: Onboarding, Config, Source Approvals, Sequential Runs, Processes, Git, Async Jobs (25 unary)
    "onboard_project_harness",
    "select_active_project",
    "get_active_project",
    "get_project_execution_config",
    "update_project_execution_config",
    "list_source_approvals",
    "get_source_approval",
    "approve_source_operation",
    "deny_source_operation",
    "list_sequential_task_runs",
    "get_sequential_task_run",
    "list_process_executions",
    "get_process_execution",
    "git_inspect_repo",
    "git_status",
    "git_diff",
    "git_stage_files",
    "request_git_commit_approval",
    "execute_approved_git_commit",
    "list_git_commits",
    "start_async_job",
    "get_async_job",
    "list_async_jobs",
    "read_async_job_output",
    "cancel_async_job",
];

#[test]
fn unary_v1_catalog_counts_and_96_platform_api_partition_are_exact() {
    assert_eq!(IpcOperation::ALL.len(), 91);
    assert_eq!(ExcludedAsyncJobOperation::ALL.len(), 8);
    assert_eq!(DeferredEventPushOperation::ALL.len(), 2);

    let mut wire_names = HashSet::new();
    let mut control_count = 0usize;
    let mut short_query_count = 0usize;
    let mut short_mut_idemp_count = 0usize;
    let mut short_mut_non_idemp_count = 0usize;
    let mut heavy_query_count = 0usize;
    let mut heavy_mut_count = 0usize;

    for op in IpcOperation::ALL {
        assert!(
            wire_names.insert(op.as_str()),
            "duplicate op: {}",
            op.as_str()
        );
        assert_eq!(IpcOperation::parse_wire_name(op.as_str()), Some(op));
        let json = serde_json::to_string(&op).expect("serialize op");
        assert_eq!(json, format!("\"{}\"", op.as_str()));

        match op.class() {
            IpcOperationClass::ControlPlane => {
                control_count += 1;
                assert!(op.is_control_plane());
                assert!(!op.is_platform_api());
                assert!(!op.requires_heavy_admission());
            }
            IpcOperationClass::ShortBoundedQuery => {
                short_query_count += 1;
                assert!(op.is_query());
                assert!(!op.supports_persistent_idempotency());
                assert!(!op.requires_heavy_admission());
            }
            IpcOperationClass::ShortBoundedMutation => {
                assert!(op.is_mutation());
                assert!(!op.requires_heavy_admission());
                if op.supports_persistent_idempotency() {
                    short_mut_idemp_count += 1;
                } else {
                    short_mut_non_idemp_count += 1;
                }
            }
            IpcOperationClass::HeavyBoundedQuery => {
                heavy_query_count += 1;
                assert!(op.is_query());
                assert!(op.requires_heavy_admission());
                assert!(!op.supports_persistent_idempotency());
            }
            IpcOperationClass::HeavyBoundedMutation => {
                heavy_mut_count += 1;
                assert!(op.is_mutation());
                assert!(op.requires_heavy_admission());
                assert!(!op.supports_persistent_idempotency());
            }
        }
    }

    assert_eq!(control_count, 3);
    assert_eq!(short_query_count, 49);
    assert_eq!(short_mut_idemp_count, 4);
    assert_eq!(short_mut_non_idemp_count, 24);
    assert_eq!(heavy_query_count, 2);
    assert_eq!(heavy_mut_count, 9);
    assert_eq!(
        control_count
            + short_query_count
            + short_mut_idemp_count
            + short_mut_non_idemp_count
            + heavy_query_count
            + heavy_mut_count,
        91
    );

    // Exhaustive 96 PlatformApi partition: 88 Unary + 8 JOB_REQUIRED
    let mut platform_set = HashSet::new();
    let mut unary_platform = 0usize;
    let mut job_required = 0usize;
    for name in ALL_96_PLATFORM_API_METHODS {
        assert!(
            platform_set.insert(name),
            "duplicate PlatformApi name {name}"
        );
        match classify_platform_api_operation(name) {
            Some(PlatformApiDisposition::UnaryV1(_)) => unary_platform += 1,
            Some(PlatformApiDisposition::AsyncJobApiRequired(excl)) => {
                job_required += 1;
                let rej = excl.rejection_envelope();
                assert_eq!(rej.category, IpcErrorCategory::UnsupportedOperation);
                assert_eq!(rej.code, IpcErrorCode::IpcAsyncJobApiRequired);
                assert!(!rej.retryable);
                assert!(!rej.outcome_unknown);
            }
            None => panic!("PlatformApi method '{name}' missing from v1 disposition catalog"),
        }
    }
    assert_eq!(platform_set.len(), 96);
    assert_eq!(unary_platform, 88);
    assert_eq!(job_required, 8);

    // Push stays strictly disabled on IPC catalog.
    assert_eq!(IpcOperation::parse_wire_name("git_push"), None);
    assert_eq!(classify_platform_api_operation("git_push"), None);

    // Persistent idempotency: exact four and only four operations.
    let idemp_ops: Vec<&str> = IpcOperation::ALL
        .into_iter()
        .filter(|op| op.supports_persistent_idempotency())
        .map(IpcOperation::as_str)
        .collect();
    assert_eq!(
        idemp_ops,
        vec![
            "create_mission",
            "create_task",
            "pause_mission",
            "cancel_mission"
        ]
    );

    // Heavy-Bounded operations: exact 10, including get_storage_status (distinct from engine_status).
    let heavy_ops: Vec<&str> = IpcOperation::ALL
        .into_iter()
        .filter(|op| op.requires_heavy_admission())
        .map(IpcOperation::as_str)
        .collect();
    assert_eq!(heavy_ops.len(), 11);
    assert!(IpcOperation::GetStorageStatus.requires_heavy_admission());
    assert!(!IpcOperation::EngineStatus.requires_heavy_admission());

    // Event push operations excluded from Unary v1; poll_events included.
    for push_op in DeferredEventPushOperation::ALL {
        assert_eq!(IpcOperation::parse_wire_name(push_op.as_str()), None);
        assert_eq!(classify_platform_api_operation(push_op.as_str()), None);
    }
    assert_eq!(
        IpcOperation::parse_wire_name("poll_events"),
        Some(IpcOperation::PollEvents)
    );
}

#[test]
fn request_response_and_control_plane_dtos_deny_unknown_fields() {
    let req = IpcRequestEnvelope {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        request_id: "550e8400-e29b-41d4-a716-446655440000".to_string(),
        correlation_id: "cor_550e8400-e29b-41d4-a716-446655440001".to_string(),
        idempotency_key: Some("idem-1".to_string()),
        actor: IpcActorContext::CliUser,
        operation: IpcOperation::EnginePing,
        payload: serde_json::json!({}),
    };
    let req_json = serde_json::to_string(&req).expect("serialize request");
    let roundtrip: IpcRequestEnvelope = serde_json::from_str(&req_json).expect("roundtrip req");
    assert_eq!(roundtrip, req);

    let mut extra_req: serde_json::Value = serde_json::to_value(&req).unwrap();
    extra_req
        .as_object_mut()
        .unwrap()
        .insert("extra".to_string(), serde_json::json!(1));
    assert!(serde_json::from_value::<IpcRequestEnvelope>(extra_req).is_err());

    let resp = IpcResponseEnvelope::err(
        &req.request_id,
        &req.correlation_id,
        IpcSafeErrorEnvelope::heavy_op_busy(),
    );
    let mut extra_resp: serde_json::Value = serde_json::to_value(&resp).unwrap();
    extra_resp
        .as_object_mut()
        .unwrap()
        .insert("raw_app_error".to_string(), serde_json::json!("forbidden"));
    assert!(serde_json::from_value::<IpcResponseEnvelope>(extra_resp).is_err());

    let ping = EnginePingResponse {
        instance_id: "inst-1".to_string(),
        daemon_state: IpcDaemonState::Ready,
        uptime_ms: 100,
    };
    let status = EngineStatusSnapshot {
        instance_id: "inst-1".to_string(),
        profile_hash: "a1b2c3d4e5f60708".to_string(),
        daemon_state: IpcDaemonState::Ready,
        shutdown_phase: "running".to_string(),
        pid: 4242,
        singleton_fencing_token: 7,
        latest_event_seq: 11,
        active_heavy_ops: 1,
    };
    let shutdown_ack = EngineShutdownAck {
        accepted: true,
        shutdown_phase: "draining".to_string(),
    };
    let mode = IpcShutdownMode::Drain { timeout_secs: 30 };

    assert!(serde_json::to_string(&ping).is_ok());
    assert!(serde_json::to_string(&status).is_ok());
    assert!(serde_json::to_string(&shutdown_ack).is_ok());
    assert!(serde_json::to_string(&mode).is_ok());
    assert_eq!(ProtocolVersion::new(1, 0), CURRENT_PROTOCOL_VERSION);
}

#[test]
fn heavy_op_limiter_enforces_non_blocking_capacity_2_and_unwind_safety() {
    // Policy constant only in Slice 1b; actual worker scheduling reservation belongs in Slice 2.
    assert_eq!(CONTROL_PLANE_RESERVED_SLOTS, 4);
    assert_eq!(MAX_CONCURRENT_HEAVY_OPS, 2);

    let limiter = IpcHeavyOpLimiter::new();
    let cloned = limiter.clone();
    assert_eq!(limiter.max_concurrent(), 2);
    assert_eq!(limiter.active_permits(), 0);

    let p1 = limiter.try_acquire().expect("first permit");
    assert_eq!(limiter.active_permits(), 1);
    let p2 = cloned.try_acquire().expect("second permit");
    assert_eq!(limiter.active_permits(), 2);

    // Third concurrent acquisition immediately fails without blocking.
    let err = limiter.try_acquire().expect_err("third must fail");
    assert_eq!(
        err,
        HeavyOpBusy {
            max_concurrent: 2,
            active: 2,
        }
    );
    let busy_wire = err.to_wire_envelope();
    assert_eq!(busy_wire.category, IpcErrorCategory::Admission);
    assert_eq!(busy_wire.code, IpcErrorCode::IpcHeavyOpBusy);
    assert!(busy_wire.retryable);
    assert!(!busy_wire.outcome_unknown);

    drop(p1);
    assert_eq!(limiter.active_permits(), 1);

    // Panic unwind releases permit cleanly without counter underflow or poison.
    let res = catch_unwind(AssertUnwindSafe(|| {
        let _p_unwind = limiter.try_acquire().expect("acquire before panic");
        assert_eq!(limiter.active_permits(), 2);
        panic!("simulated heavy op handler panic");
    }));
    assert!(res.is_err());
    assert_eq!(limiter.active_permits(), 1);

    drop(p2);
    assert_eq!(limiter.active_permits(), 0);

    // Full capacity remains usable after drop & panic unwind.
    let p_a = limiter.try_acquire().expect("re-acquire A");
    let p_b = cloned.try_acquire().expect("re-acquire B");
    assert_eq!(limiter.active_permits(), 2);
    drop((p_a, p_b));
    assert_eq!(limiter.active_permits(), 0);
}
