use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gantry_adapters::{BuiltinToolExecutor, LocalFilesystemAdapter, MockAgentProvider};
use gantry_app::{
    AppError, AppResult, BindTaskGraphInput, CreateChangeRequestInput, CreateMissionInput,
    CreateTaskInput, GrantApprovalCommand, GraphFaultHook, GraphFaultPoint, LoopFaultHook,
    LoopFaultPoint, MissionExecutionPolicy, PlatformApi, PlatformApp, RegisterProjectRequest,
    ReorderTasksInput, RequestContext, RequestTaskRetryInput, ResumeGraphRunInput,
    StartGraphRunInput, StoragePort,
};
use gantry_domain::{
    ApprovalMode, ChangeOrigin, EvaluationVerdict, GraphRunStatus, MissionStatus, PlanOrigin,
    ProjectId, TaskAttemptId, TaskStatus, UtcTimestamp,
};
use gantry_graph::{
    EdgeKind, GraphBudget, GraphDefinition, GraphEdgeSpec, GraphNodeSpec, GraphNodeType,
    NodeConfig, RetryPolicy, GRAPH_SCHEMA_VERSION,
};
use gantry_loop::RetrySafetyDecision;
use gantry_storage::{DatabaseConfig, SqliteStorage};
use rusqlite::params;
use serde_json::json;
use tempfile::TempDir;

struct TestEnv {
    _db_dir: TempDir,
    proj_dir: TempDir,
    storage: Arc<SqliteStorage>,
    tool_exec: Arc<BuiltinToolExecutor>,
    app: PlatformApp,
    project_id: ProjectId,
    snapshot_id: gantry_domain::HarnessSnapshotId,
    ctx: RequestContext,
}

impl TestEnv {
    fn new() -> Self {
        let db_dir = TempDir::new().expect("db dir");
        let proj_dir = TempDir::new().expect("proj dir");
        fs::create_dir_all(proj_dir.path().join(".gantry/graphs")).expect("mkdir graphs");
        fs::write(
            proj_dir.path().join(".gantry/harness.toml"),
            "schema_version = 1\nid = \"m04-h\"\nname = \"M04 Harness\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
        )
        .expect("write manifest");

        let storage = Arc::new(
            SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_dir.path().join("m04.db")))
                .expect("open & migrate"),
        );
        let fs_adapter = Arc::new(LocalFilesystemAdapter::new());
        let tool_exec = Arc::new(BuiltinToolExecutor::new());
        let provider = Arc::new(MockAgentProvider::new());

        let app =
            PlatformApp::with_runtime(storage.clone(), fs_adapter, tool_exec.clone(), provider);
        app.seed_builtin_catalog(
            &BuiltinToolExecutor::builtin_tool_definitions(),
            &MockAgentProvider::default_provider_profiles(),
        )
        .expect("seed catalog");

        let ctx = RequestContext::for_cli("m04-test");
        let proj = app
            .register_project(
                &ctx,
                RegisterProjectRequest {
                    name: "M04 Project".to_string(),
                    root_path: proj_dir.path().to_str().expect("utf8").to_string(),
                    adapter_profile: "rust-sqlite".to_string(),
                    description: "Mission 04 Loop tests".to_string(),
                },
            )
            .expect("register project");
        let scan = app
            .scan_project_harness(&ctx, &proj.project_id)
            .expect("scan harness");

        Self {
            _db_dir: db_dir,
            proj_dir,
            storage,
            tool_exec,
            app,
            project_id: proj.project_id,
            snapshot_id: scan.snapshot_id.expect("scan snapshot_id"),
            ctx,
        }
    }

    fn write_graph(&self, rel: &str, def: &GraphDefinition) {
        let full = self.proj_dir.path().join(rel);
        if let Some(p) = full.parent() {
            fs::create_dir_all(p).expect("mkdir");
        }
        fs::write(full, serde_json::to_string_pretty(def).expect("json")).expect("write graph");
    }
}

struct OnceFaultHook {
    target_point: GraphFaultPoint,
    target_node: String,
    fired: AtomicBool,
}

impl OnceFaultHook {
    fn new(point: GraphFaultPoint, node: &str) -> Self {
        Self {
            target_point: point,
            target_node: node.to_string(),
            fired: AtomicBool::new(false),
        }
    }
}

impl GraphFaultHook for OnceFaultHook {
    fn check(&self, point: GraphFaultPoint, node_id: &str) -> AppResult<()> {
        if point == self.target_point
            && node_id == self.target_node
            && !self.fired.swap(true, Ordering::SeqCst)
        {
            return Err(AppError::Storage {
                operation: "fault_injection".to_string(),
                message: format!("simulated crash at {point:?} on '{node_id}'"),
            });
        }
        Ok(())
    }
}

fn echo_graph(id: &str, msg: &str) -> GraphDefinition {
    GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: id.to_string(),
        name: format!("Echo {id}"),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "echo_node".to_string(),
            display_name: "Echo".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.echo".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([("message".to_string(), json!(msg))]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    }
}

fn gate_then_echo_graph(id: &str) -> GraphDefinition {
    GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: id.to_string(),
        name: "Gate Then Echo".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![
            GraphNodeSpec {
                node_id: "gate".to_string(),
                display_name: "Approval Gate".to_string(),
                node_type: GraphNodeType::ApprovalGateNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::ApprovalGate {
                    approval_mode: ApprovalMode::ExplicitGate,
                    scope_summary: "Approve Loop task continuation".to_string(),
                    ttl_minutes: Some(30),
                },
            },
            GraphNodeSpec {
                node_id: "echo".to_string(),
                display_name: "Echo After Gate".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.echo".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::new(),
                    static_args: BTreeMap::from([("message".to_string(), json!("approved"))]),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
        ],
        edges: vec![GraphEdgeSpec {
            edge_id: "e1".to_string(),
            from_node: "gate".to_string(),
            from_port: "out".to_string(),
            to_node: "echo".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        }],
    }
}

fn non_idemp_write_node(
    node_id: &str,
    retry: RetryPolicy,
    key_tmpl: Option<&str>,
) -> GraphNodeSpec {
    GraphNodeSpec {
        node_id: node_id.to_string(),
        display_name: "Workspace Write".to_string(),
        node_type: GraphNodeType::ToolNode,
        inputs: vec![],
        outputs: vec![],
        retry,
        config: NodeConfig::Tool {
            tool_id: "gantry.mock.workspace_write".to_string(),
            tool_version: "1.0.0".to_string(),
            input_mapping: BTreeMap::new(),
            static_args: BTreeMap::from([
                ("target".to_string(), json!("loop_out.txt")),
                ("content".to_string(), json!("once")),
            ]),
            idempotency_key_template: key_tmpl.map(ToString::to_string),
            timeout_ms: Some(5_000),
        },
    }
}

#[test]
fn mission_04_lifecycle_multi_task_pinning_reorder_validation_and_approval_flow() {
    let env = TestEnv::new();
    env.write_graph(".gantry/graphs/t1.json", &gate_then_echo_graph("m04-t1"));
    env.write_graph(".gantry/graphs/t2.json", &echo_graph("m04-t2", "step2"));

    // 1. Archived project blocks mission creation; reactivation restores creation.
    env.app
        .archive_project(&env.ctx, &env.project_id)
        .expect("archive");
    assert!(matches!(
        env.app.create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "Blocked Archived".to_string(),
                goal: String::new(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        ),
        Err(AppError::PolicyViolation { ref rule, .. }) if rule == "PROJECT_ARCHIVED"
    ));
    env.app
        .reactivate_project(&env.ctx, &env.project_id)
        .expect("reactivate");

    // 2. Create Mission pinned to snapshot_id, then re-scan Harness to produce a newer snapshot;
    // Mission's pinned snapshot MUST NOT drift.
    let mission = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "Multi-Task Feature".to_string(),
                goal: "Run Task 1 gate then Task 2 echo".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create mission");
    let scan2 = env
        .app
        .scan_project_harness(&env.ctx, &env.project_id)
        .expect("second scan");
    assert_ne!(
        scan2.snapshot_id.expect("scan2 snapshot_id"),
        env.snapshot_id
    );

    // 3. Create unbound Task -> start MUST fail cleanly before executing; bind later.
    let task_b = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: mission.mission_id.clone(),
                seq_no: Some(1),
                title: "Step B (initially first)".to_string(),
                acceptance_criteria: "Echo succeeds".to_string(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: None,
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create task b");
    assert!(env
        .app
        .start_mission(&env.ctx, &mission.mission_id)
        .is_err());

    // Create a fresh mission for full multi-task + reorder + approval run (since failed analysis set mission 1 Failed).
    let m2 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "Ordered Gate + Echo".to_string(),
                goal: "Execute ordered tasks with approval gate".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m2");

    let t_echo = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m2.mission_id.clone(),
                seq_no: Some(1),
                title: "Echo Task".to_string(),
                acceptance_criteria: "passes".to_string(),
                max_attempts: 2,
                validator_id: Some("harness_bundle".to_string()),
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/t2.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("t_echo");
    let t_gate = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m2.mission_id.clone(),
                seq_no: Some(2),
                title: "Gated Task".to_string(),
                acceptance_criteria: "approved".to_string(),
                max_attempts: 1,
                validator_id: Some("harness_bundle".to_string()),
                validation_payload: json!({}),
                graph_relative_path: None,
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("t_gate");
    let t_gate = env
        .app
        .bind_task_graph(
            &env.ctx,
            BindTaskGraphInput {
                task_id: t_gate.task_id.clone(),
                expected_version: t_gate.version,
                relative_path: Some(".gantry/graphs/t1.json".to_string()),
                raw_json: None,
                inputs: json!({}),
                granted_permissions: vec![],
                validator_id: None,
                validation_payload: None,
            },
        )
        .expect("bind t_gate");

    // Reorder so t_gate runs #1, t_echo runs #2
    let reordered = env
        .app
        .reorder_tasks(
            &env.ctx,
            ReorderTasksInput {
                mission_id: m2.mission_id.clone(),
                expected_mission_version: m2.version,
                ordered_task_ids: vec![t_gate.task_id.clone(), t_echo.task_id.clone()],
            },
        )
        .expect("reorder tasks");
    assert_eq!(reordered[0].task_id, t_gate.task_id);
    assert_eq!(reordered[0].seq_no, 1);
    assert_eq!(reordered[1].task_id, t_echo.task_id);
    assert_eq!(reordered[1].seq_no, 2);

    // Start mission -> Task #1 hits ApprovalGateNode -> Mission Blocked / WaitingApproval!
    let paused = env
        .app
        .start_mission(&env.ctx, &m2.mission_id)
        .expect("start m2");
    assert_eq!(paused.mission.status, MissionStatus::Blocked);
    assert_eq!(paused.mission.snapshot_id, env.snapshot_id);
    assert!(paused.mission.plan_hash.is_some());
    assert_eq!(paused.tasks[0].status, TaskStatus::Blocked);
    assert_eq!(paused.tasks[1].status, TaskStatus::Pending);

    // Reorder after start MUST be rejected!
    assert!(matches!(
        env.app.reorder_tasks(
            &env.ctx,
            ReorderTasksInput {
                mission_id: m2.mission_id.clone(),
                expected_mission_version: paused.mission.version,
                ordered_task_ids: vec![t_echo.task_id.clone(), t_gate.task_id.clone()],
            },
        ),
        Err(AppError::Conflict { ref kind, .. }) if kind == "MISSION_PLAN_FROZEN"
    ));

    // Resuming BEFORE GrantApproval MUST fail closed (no auto-approve).
    assert!(matches!(
        env.app.resume_mission(&env.ctx, &m2.mission_id),
        Err(AppError::ApprovalError { .. })
    ));

    // GrantApproval explicitly using REV-02 GrantApprovalCommand, then resume Mission -> completes BOTH tasks!
    let gate_run_id = paused.tasks[0].latest_run_id.clone().expect("gate run_id");
    let run_detail = env
        .app
        .get_graph_run(&env.ctx, &gate_run_id)
        .expect("get gate run");
    let apr = &run_detail.approvals[0];
    env.app
        .grant_approval(
            &env.ctx,
            GrantApprovalCommand {
                approval_id: apr.approval_id.clone(),
                expected_bound_hash: apr.bound_hash.clone(),
                approval_mode: ApprovalMode::ExplicitGate,
                rationale: "Authorized by operator".to_string(),
            },
        )
        .expect("grant gate approval");

    let completed = env
        .app
        .resume_mission(&env.ctx, &m2.mission_id)
        .expect("resume mission after approval");
    assert_eq!(completed.mission.status, MissionStatus::Completed);
    assert_eq!(completed.mission.snapshot_id, env.snapshot_id);
    assert_eq!(completed.tasks[0].status, TaskStatus::Completed);
    assert_eq!(completed.tasks[1].status, TaskStatus::Completed);
    assert_eq!(completed.attempts.len(), 2);
    assert_eq!(completed.evaluations.len(), 2);
    assert!(completed
        .evaluations
        .iter()
        .all(|e| e.verdict == EvaluationVerdict::Pass));
    assert_eq!(completed.validation_reports.len(), 2);
    assert_eq!(completed.graph_runs.len(), 2);
    let _ = task_b;
}

#[test]
fn mission_04_cross_layer_retry_safety_all_7_mandatory_cases() {
    let env = TestEnv::new();

    // Case 1: Pre-side-effect transient failure BEFORE non-idempotent node runs -> SafeToRetry -> succeeds on attempt 2, write occurs ONCE!
    let pre_fail_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs-case1".to_string(),
        name: "Case 1".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![
            GraphNodeSpec {
                node_id: "flaky_first".to_string(),
                display_name: "Flaky Read First".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.mock.flaky".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::new(),
                    static_args: BTreeMap::from([
                        ("fail_times".to_string(), json!(1)),
                        ("scope_key".to_string(), json!("m04_case1_pre")),
                    ]),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
            non_idemp_write_node("write_after", RetryPolicy::default(), None),
        ],
        edges: vec![GraphEdgeSpec {
            edge_id: "e1".to_string(),
            from_node: "flaky_first".to_string(),
            from_port: "out".to_string(),
            to_node: "write_after".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        }],
    };
    env.write_graph(".gantry/graphs/rs_case1.json", &pre_fail_graph);

    let m1 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS Case 1 Pre-Side-Effect".to_string(),
                goal: String::new(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m1");
    env.app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m1.mission_id.clone(),
                seq_no: Some(1),
                title: "Pre-fail then write".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs_case1.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("t1");
    let res1 = env
        .app
        .start_mission(&env.ctx, &m1.mission_id)
        .expect("start case 1");
    assert_eq!(res1.mission.status, MissionStatus::Completed);
    assert_eq!(res1.mission.retries_used, 1);
    assert_eq!(res1.attempts.len(), 2);
    assert_eq!(
        res1.attempts[0].retry_safety_decision,
        Some(RetrySafetyDecision::SafeToRetry)
    );
    assert_eq!(env.tool_exec.workspace_write_count(), 1);

    // Case 2: Non-idempotent Tool completes FIRST, later node fails -> RequiresIntervention -> whole-Task retry DENIED!
    let writes_before_c2 = env.tool_exec.workspace_write_count();
    let post_write_fail_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs-case2".to_string(),
        name: "Case 2".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![
            non_idemp_write_node("write_first", RetryPolicy::default(), None),
            GraphNodeSpec {
                node_id: "fail_later".to_string(),
                display_name: "Fail Later".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.mock.flaky".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::new(),
                    static_args: BTreeMap::from([
                        ("fail_times".to_string(), json!(5)),
                        ("scope_key".to_string(), json!("m04_case2_later")),
                    ]),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
        ],
        edges: vec![GraphEdgeSpec {
            edge_id: "e1".to_string(),
            from_node: "write_first".to_string(),
            from_port: "out".to_string(),
            to_node: "fail_later".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        }],
    };
    env.write_graph(".gantry/graphs/rs_case2.json", &post_write_fail_graph);

    let m2 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS Case 2 Post-Write Fail".to_string(),
                goal: String::new(),
                retry_budget: 3,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m2");
    let t2 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m2.mission_id.clone(),
                seq_no: Some(1),
                title: "Write then fail".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 3,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs_case2.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("t2");
    let res2 = env
        .app
        .start_mission(&env.ctx, &m2.mission_id)
        .expect("start case 2");
    assert_eq!(res2.mission.status, MissionStatus::Blocked);
    assert_eq!(res2.attempts.len(), 1);
    assert_eq!(
        res2.attempts[0].retry_safety_decision,
        Some(RetrySafetyDecision::RequiresIntervention)
    );
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before_c2 + 1);
    // Explicit request_task_retry MUST ALSO deny replay!
    assert!(matches!(
        env.app.request_task_retry(
            &env.ctx,
            RequestTaskRetryInput {
                task_id: t2.task_id.clone(),
                rationale: "try anyway".to_string(),
            },
        ),
        Err(AppError::PolicyViolation { ref rule, .. }) if rule == "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED"
    ));
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before_c2 + 1);

    // Case 3: Crash leaving incomplete non-idempotent NodeIntent -> NeedsIntervention preserved, no attempt 2!
    let writes_before_c3 = env.tool_exec.workspace_write_count();
    let single_write_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs-case3".to_string(),
        name: "Case 3".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![non_idemp_write_node(
            "write_step",
            RetryPolicy::default(),
            None,
        )],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs_case3.json", &single_write_graph);

    let m3 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS Case 3 Crash Intent".to_string(),
                goal: String::new(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m3");
    let t3 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m3.mission_id.clone(),
                seq_no: Some(1),
                title: "Crash after side effect".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs_case3.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("t3");

    // Simulate crash during linked GraphRun for t3 by launching the graph with fault hook and linking attempt 1 cleanly.
    let hook_c3 = OnceFaultHook::new(GraphFaultPoint::AfterSideEffectBeforePersist, "write_step");
    let crash_res = env.app.start_graph_run_with_fault_hook(
        &env.ctx,
        StartGraphRunInput {
            project_id: env.project_id.clone(),
            task_id: Some(t3.task_id.clone()),
            relative_path: Some(".gantry/graphs/rs_case3.json".to_string()),
            raw_json: None,
            inputs: json!({}),
            granted_permissions: vec!["workspace:write".to_string()],
        },
        &hook_c3,
    );
    assert!(crash_res.is_err());
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before_c3 + 1);
    let crashed_runs = env
        .app
        .list_graph_runs(&env.ctx, Some(&env.project_id))
        .unwrap();
    let crashed_run_id = crashed_runs
        .iter()
        .find(|r| r.task_id.as_ref() == Some(&t3.task_id))
        .expect("linked crashed run")
        .run_id
        .clone();

    let now_ts = gantry_domain::UtcTimestamp::now().to_rfc3339_utc();
    env.storage
        .insert_task_attempt(&gantry_app::NewTaskAttemptRow {
            attempt_id: TaskAttemptId::new(),
            mission_id: m3.mission_id.clone(),
            task_id: t3.task_id.clone(),
            attempt_no: 1,
            run_id: crashed_run_id.clone(),
            status: "Running".to_string(),
            now_utc: now_ts.clone(),
        })
        .expect("insert crashed attempt");
    env.storage
        .update_task_runtime_state(&gantry_app::TaskStatePatch {
            task_id: t3.task_id.clone(),
            status: TaskStatus::Running,
            attempt_count: Some(1),
            latest_run_id: Some(Some(crashed_run_id)),
            latest_evaluation_id: None,
            latest_validation_report_id: None,
            blocked_reason: None,
            last_error_code: None,
            last_error_message: None,
            now_utc: now_ts.clone(),
        })
        .expect("set task Running");
    env.storage
        .update_mission_runtime_state(&gantry_app::MissionStatePatch {
            mission_id: m3.mission_id.clone(),
            expected_version: Some(m3.version),
            status: MissionStatus::Executing,
            plan_hash: Some(Some("sha256:crashed".to_string())),
            plan_frozen_at: Some(Some(now_ts.clone())),
            retries_used: None,
            active_task_id: Some(Some(t3.task_id.clone())),
            pause_requested: None,
            paused_from_status: None,
            blocked_reason: None,
            last_error_code: None,
            last_error_message: None,
            fencing_token: None,
            started_at: Some(Some(now_ts.clone())),
            completed_at: None,
            now_utc: now_ts,
        })
        .expect("set mission Executing");

    let insp_c3 = env
        .app
        .inspect_mission_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect c3");
    assert!(insp_c3
        .candidates
        .iter()
        .any(|c| c.mission_id == m3.mission_id && c.classification == "NeedsIntervention"));

    let rec_c3 = env
        .app
        .recover_mission(&env.ctx, &m3.mission_id)
        .expect("recover m3");
    assert_eq!(rec_c3.mission.status, MissionStatus::Blocked);
    assert_eq!(rec_c3.attempts.len(), 1);
    assert_eq!(
        rec_c3.graph_runs[0].status,
        GraphRunStatus::NeedsIntervention
    );
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before_c3 + 1);

    // Case 4: Validation FAILS after non-idempotent side effect -> RequiresIntervention, NO blind replay!
    let writes_before_c4 = env.tool_exec.workspace_write_count();
    let m4 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS Case 4 Val Fail After Side Effect".to_string(),
                goal: String::new(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m4");
    env.app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m4.mission_id.clone(),
                seq_no: Some(1),
                title: "Write then Validation Fail".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({ "force_fail": true }),
                graph_relative_path: Some(".gantry/graphs/rs_case3.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("t4");
    let res4 = env
        .app
        .start_mission(&env.ctx, &m4.mission_id)
        .expect("start case 4");
    assert_eq!(res4.mission.status, MissionStatus::Blocked);
    assert_eq!(res4.attempts.len(), 1);
    assert_eq!(
        res4.evaluations[0].verdict,
        EvaluationVerdict::EscalationRequired
    );
    assert_eq!(
        res4.evaluations[0].retry_safety_decision,
        RetrySafetyDecision::RequiresIntervention
    );
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before_c4 + 1);

    // Case 5: Idempotent-only Graph transient failure -> bounded whole-Task retry succeeds within budget;
    // budget exhaustion stops cleanly.
    let idemp_flaky_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs-case5".to_string(),
        name: "Case 5".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "flaky_idemp".to_string(),
            display_name: "Flaky ReadOnly".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.flaky".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("fail_times".to_string(), json!(1)),
                    ("scope_key".to_string(), json!("m04_case5_idemp")),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs_case5.json", &idemp_flaky_graph);
    let m5 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS Case 5 Idempotent Retry".to_string(),
                goal: String::new(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m5");
    env.app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m5.mission_id.clone(),
                seq_no: Some(1),
                title: "Idempotent retryable".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs_case5.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("t5");
    let res5 = env
        .app
        .start_mission(&env.ctx, &m5.mission_id)
        .expect("case 5 pass");
    assert_eq!(res5.mission.status, MissionStatus::Completed);
    assert_eq!(res5.attempts.len(), 2);

    // Case 6: Corrupt / tampered checkpoint evidence -> inspect_retry_safety returns RequiresIntervention!
    let run_id_for_corrupt = res5.attempts[1].run_id.clone();
    let conn = env.storage.open_connection().expect("conn");
    conn.execute(
        "UPDATE checkpoints SET state_digest = 'sha256:corrupted' WHERE run_id = ?1",
        params![run_id_for_corrupt.as_str()],
    )
    .expect("corrupt checkpoint");
    drop(conn);
    let insp_c6 = env
        .app
        .inspect_retry_safety(&env.ctx, &res5.tasks[0].task_id)
        .expect("inspect c6");
    assert_eq!(
        insp_c6.assessment.decision,
        RetrySafetyDecision::RequiresIntervention
    );
    assert_eq!(
        insp_c6.assessment.reason_code,
        "INTERVENTION_EVIDENCE_INCOMPLETE"
    );

    // Case 7: M03-HARDEN-01 non-idempotent node-level retry (even with allow_non_idempotent_with_key=true & key) STILL rejected at Task bind!
    let harden_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs-case7".to_string(),
        name: "Case 7".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![non_idemp_write_node(
            "bad_retry",
            RetryPolicy {
                max_attempts: 2,
                retry_on_transient_only: true,
                allow_non_idempotent_with_key: true,
            },
            Some("{{run_id}}:{{node_id}}:1"),
        )],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs_case7.json", &harden_graph);
    let m7 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS Case 7 Harden Check".to_string(),
                goal: String::new(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m7");
    let err7 = env.app.create_task(
        &env.ctx,
        CreateTaskInput {
            mission_id: m7.mission_id.clone(),
            seq_no: Some(1),
            title: "Rejected M03-HARDEN-01 graph".to_string(),
            acceptance_criteria: String::new(),
            max_attempts: 1,
            validator_id: None,
            validation_payload: json!({}),
            graph_relative_path: Some(".gantry/graphs/rs_case7.json".to_string()),
            graph_inputs: json!({}),
            granted_permissions: vec!["workspace:write".to_string()],
        },
    );
    assert!(matches!(
        err7,
        Err(AppError::ValidationFailed { ref diagnostics, .. })
            if diagnostics.iter().any(|d| d.code == "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE")
    ));
}

#[test]
fn mission_04_budget_exceeded_pause_resume_cancel_idempotency_locks_and_v3_upgrade() {
    let env = TestEnv::new();

    // 1. BudgetExceeded is terminal (NOT retried and NOT converted to WaitingApproval)
    let budget_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-budget".to_string(),
        name: "Budget Test".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget {
            max_tokens: 10,
            max_steps: 5,
            max_elapsed_ms: 5_000,
            max_parallelism: 1,
            max_total_loop_iterations: 2,
        },
        nodes: vec![GraphNodeSpec {
            node_id: "heavy_agent".to_string(),
            display_name: "Heavy Agent".to_string(),
            node_type: GraphNodeType::AgentNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Agent {
                provider_profile_id: "mock-default".to_string(),
                prompt_template: "work [MOCK_TOKENS:200]".to_string(),
                allowed_tools: vec![],
                output_schema: None,
                max_tokens: Some(512),
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/budget.json", &budget_graph);

    let mb = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "Budget Exceeded Terminal".to_string(),
                goal: String::new(),
                retry_budget: 3,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("mb");
    env.app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: mb.mission_id.clone(),
                seq_no: Some(1),
                title: "Exceed budget".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 3,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/budget.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("tb");
    let rb = env
        .app
        .start_mission(&env.ctx, &mb.mission_id)
        .expect("start budget mission");
    assert_eq!(rb.mission.status, MissionStatus::Failed);
    assert_eq!(rb.attempts.len(), 1);
    assert_eq!(
        rb.evaluations[0].verdict,
        EvaluationVerdict::TerminalFailure
    );
    assert_eq!(rb.evaluations[0].reason_code, "BudgetExceeded");

    // 2. Cooperative pause + resume + idempotent cancellation propagating to active GraphRun
    env.write_graph(
        ".gantry/graphs/gate.json",
        &gate_then_echo_graph("m04-gate-cancel"),
    );
    let mc = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "Pause Cancel Test".to_string(),
                goal: String::new(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("mc");
    env.app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: mc.mission_id.clone(),
                seq_no: Some(1),
                title: "Wait gate".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("tc");

    let mut idemp_ctx = env.ctx.clone();
    idemp_ctx.idempotency_key = Some("m04_start_idem_1".to_string());
    let mc_s1 = env
        .app
        .start_mission(&idemp_ctx, &mc.mission_id)
        .expect("start mc");
    let mc_s2 = env
        .app
        .start_mission(&idemp_ctx, &mc.mission_id)
        .expect("idempotent replay");
    assert_eq!(mc_s1.attempts.len(), mc_s2.attempts.len());
    assert_eq!(mc_s1.mission.status, MissionStatus::Blocked);

    let paused_mc = env
        .app
        .pause_mission(&env.ctx, &mc.mission_id)
        .expect("pause blocked mission");
    assert_eq!(paused_mc.status, MissionStatus::Paused);

    // Concurrent lock prevents duplicate coordinator start
    let m_lock = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "Lock Conflict".to_string(),
                goal: String::new(),
                retry_budget: 0,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m_lock");
    let now = gantry_domain::UtcTimestamp::now().to_rfc3339_utc();
    env.storage
        .acquire_execution_lock(
            &format!("mission:{}", m_lock.mission_id),
            Some(&env.project_id),
            "other-coordinator",
            120,
            &now,
        )
        .expect("lock acquired");
    assert!(matches!(
        env.app.start_mission(&env.ctx, &m_lock.mission_id),
        Err(AppError::Conflict { ref kind, .. }) if kind == "LOCK_CONFLICT"
    ));

    // Cancel propagates to WaitingApproval GraphRun cleanly and is idempotent
    let cancelled1 = env
        .app
        .cancel_mission(&env.ctx, &mc.mission_id)
        .expect("cancel 1");
    assert_eq!(cancelled1.mission.status, MissionStatus::Cancelled);
    assert_eq!(cancelled1.graph_runs[0].status, GraphRunStatus::Cancelled);
    let cancelled2 = env
        .app
        .cancel_mission(&env.ctx, &mc.mission_id)
        .expect("cancel idempotent");
    assert_eq!(cancelled2.mission.status, MissionStatus::Cancelled);

    // Unavailable project root rejects create_mission cleanly
    let gone_dir = TempDir::new().expect("gone dir");
    fs::create_dir_all(gone_dir.path().join(".gantry")).expect("mkdir");
    fs::write(
        gone_dir.path().join(".gantry/harness.toml"),
        "schema_version = 1\nid = \"gone-h\"\nname = \"Gone\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
    )
    .expect("manifest");
    let gone_proj = env
        .app
        .register_project(
            &env.ctx,
            RegisterProjectRequest {
                name: "Disappearing Project".to_string(),
                root_path: gone_dir.path().to_str().expect("utf8").to_string(),
                adapter_profile: "rust-sqlite".to_string(),
                description: "root deletion test".to_string(),
            },
        )
        .expect("reg gone");
    let gone_path = gone_dir.path().to_path_buf();
    drop(gone_dir);
    if gone_path.exists() {
        fs::remove_dir_all(&gone_path).expect("remove gone dir");
    }
    assert!(matches!(
        env.app.create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: gone_proj.project_id,
                snapshot_id: None,
                title: "Blocked Missing Root".to_string(),
                goal: String::new(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        ),
        Err(AppError::PolicyViolation { ref rule, .. }) if rule == "PROJECT_ROOT_UNAVAILABLE"
    ));

    // SQLite idx_task_attempts_single_active prevents a second active attempt for the same task_id
    let m_idx = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "Single Active Index Test".to_string(),
                goal: String::new(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("m_idx");
    let t_idx = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_idx.mission_id.clone(),
                seq_no: Some(1),
                title: "Single Active Task".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: None,
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("t_idx");
    let r1 = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&echo_graph("idx-1", "1")).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("r1");
    let r2 = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&echo_graph("idx-2", "2")).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("r2");
    let ts_idx = gantry_domain::UtcTimestamp::now().to_rfc3339_utc();
    env.storage
        .insert_task_attempt(&gantry_app::NewTaskAttemptRow {
            attempt_id: TaskAttemptId::new(),
            mission_id: m_idx.mission_id.clone(),
            task_id: t_idx.task_id.clone(),
            attempt_no: 1,
            run_id: r1.run.run_id,
            status: "Running".to_string(),
            now_utc: ts_idx.clone(),
        })
        .expect("first active attempt ok");
    let dup_res = env
        .storage
        .insert_task_attempt(&gantry_app::NewTaskAttemptRow {
            attempt_id: TaskAttemptId::new(),
            mission_id: m_idx.mission_id,
            task_id: t_idx.task_id,
            attempt_no: 2,
            run_id: r2.run.run_id,
            status: "Queued".to_string(),
            now_utc: ts_idx,
        });
    assert!(
        dup_res.is_err(),
        "idx_task_attempts_single_active must reject second active attempt"
    );

    // 3. Real Mission 03 v3 -> v4 upgrade test preserving existing v3 data
    let up_db_dir = TempDir::new().expect("up db dir");
    let up_proj_dir = TempDir::new().expect("up proj dir");
    fs::create_dir_all(up_proj_dir.path().join(".gantry/graphs")).expect("mkdir");
    fs::write(
        up_proj_dir.path().join(".gantry/harness.toml"),
        "schema_version = 1\nid = \"v3-h\"\nname = \"V3\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
    )
    .expect("manifest");
    let up_db_path = up_db_dir.path().join("upgrade_v3_v4.db");
    let v3_storage = Arc::new(
        SqliteStorage::open_and_migrate_up_to(DatabaseConfig::for_path(up_db_path.clone()), 3)
            .expect("open v3"),
    );
    assert_eq!(
        v3_storage
            .get_storage_status()
            .expect("v3 status")
            .applied_migrations
            .len(),
        3
    );

    let v3_app = PlatformApp::with_runtime(
        v3_storage,
        Arc::new(LocalFilesystemAdapter::new()),
        Arc::new(BuiltinToolExecutor::new()),
        Arc::new(MockAgentProvider::new()),
    );
    v3_app
        .seed_builtin_catalog(
            &BuiltinToolExecutor::builtin_tool_definitions(),
            &MockAgentProvider::default_provider_profiles(),
        )
        .expect("seed v3");
    let v3_ctx = RequestContext::for_cli("v3-up");
    let v3_proj = v3_app
        .register_project(
            &v3_ctx,
            RegisterProjectRequest {
                name: "V3 Existing".to_string(),
                root_path: up_proj_dir.path().to_str().unwrap().to_string(),
                adapter_profile: "rust-sqlite".to_string(),
                description: "pre-v4".to_string(),
            },
        )
        .expect("reg v3");
    let v3_scan = v3_app
        .scan_project_harness(&v3_ctx, &v3_proj.project_id)
        .expect("scan v3");
    let v3_chg = v3_app
        .create_harness_change_request(
            &v3_ctx,
            CreateChangeRequestInput {
                project_id: v3_proj.project_id.clone(),
                prompt_or_summary: "Preserve me".to_string(),
                requested_approval_mode: Some(ApprovalMode::ExplicitGate),
                origin: ChangeOrigin::DirectEdit,
            },
        )
        .expect("chg v3");
    let v3_run = v3_app
        .start_graph_run(
            &v3_ctx,
            StartGraphRunInput {
                project_id: v3_proj.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&echo_graph("v3-g", "ok")).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("run v3");

    // Reopen with v4
    let v4_storage = Arc::new(
        SqliteStorage::open_and_migrate(DatabaseConfig::for_path(up_db_path)).expect("upgrade v4"),
    );
    let st4 = v4_storage.get_storage_status().expect("st4");
    assert_eq!(st4.applied_migrations.len(), 5);
    assert_eq!(st4.applied_migrations[3].version, 4);
    assert_eq!(st4.applied_migrations[4].version, 5);
    assert!(st4.quick_check_ok);

    let v4_app = PlatformApp::with_runtime(
        v4_storage,
        Arc::new(LocalFilesystemAdapter::new()),
        Arc::new(BuiltinToolExecutor::new()),
        Arc::new(MockAgentProvider::new()),
    );
    assert_eq!(
        v4_app
            .get_project(&v3_ctx, &v3_proj.project_id)
            .expect("preserved proj")
            .name,
        "V3 Existing"
    );
    assert_eq!(
        v4_app
            .get_harness_change_request(&v3_ctx, &v3_chg.change_id)
            .expect("preserved change")
            .summary
            .change_id,
        v3_chg.change_id
    );
    assert_eq!(
        v4_app
            .get_graph_run(&v3_ctx, &v3_run.run.run_id)
            .expect("preserved graph run")
            .checkpoints
            .len(),
        v3_run.checkpoints.len()
    );

    // Run a Mission on upgraded v4 DB
    fs::write(
        up_proj_dir.path().join(".gantry/graphs/v4.json"),
        serde_json::to_string_pretty(&echo_graph("v4-task", "after-upgrade")).unwrap(),
    )
    .expect("write v4 graph");
    let m_v4 = v4_app
        .create_mission(
            &v3_ctx,
            CreateMissionInput {
                project_id: v3_proj.project_id.clone(),
                snapshot_id: Some(v3_scan.snapshot_id.expect("v3 snapshot_id")),
                title: "Post-Upgrade Mission".to_string(),
                goal: "Run on v4".to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("mission v4");
    v4_app
        .create_task(
            &v3_ctx,
            CreateTaskInput {
                mission_id: m_v4.mission_id.clone(),
                seq_no: Some(1),
                title: "Echo v4".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/v4.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("task v4");
    let m_done = v4_app
        .start_mission(&v3_ctx, &m_v4.mission_id)
        .expect("run mission v4");
    assert_eq!(m_done.mission.status, MissionStatus::Completed);
}

struct OnceLoopFaultHook {
    target: LoopFaultPoint,
    fired: AtomicBool,
}

impl OnceLoopFaultHook {
    fn new(target: LoopFaultPoint) -> Self {
        Self {
            target,
            fired: AtomicBool::new(false),
        }
    }
}

impl LoopFaultHook for OnceLoopFaultHook {
    fn check(&self, point: LoopFaultPoint) -> AppResult<()> {
        if point == self.target && !self.fired.swap(true, Ordering::SeqCst) {
            return Err(AppError::Filesystem {
                operation: format!("injected_loop_crash_{point:?}"),
                message: "simulated crash between GraphRun completion and insert_task_attempt"
                    .to_string(),
            });
        }
        Ok(())
    }
}

#[test]
fn mission_04_addendum_01_orphan_graph_run_crash_window_fails_closed() {
    let env = TestEnv::new();
    let write_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-f0401-orphan".to_string(),
        name: "F04-01 Crash After Side Effect".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![non_idemp_write_node(
            "write_once",
            RetryPolicy::default(),
            None,
        )],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/f0401_orphan.json", &write_graph);

    let m = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "F04-01 Orphan Crash Recovery".to_string(),
                goal: "Detect orphan GraphRun without manual insert_task_attempt".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m");
    let t = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m.mission_id.clone(),
                seq_no: Some(1),
                title: "Write then crash before task_attempts insert".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/f0401_orphan.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("create t");

    let writes_before = env.tool_exec.workspace_write_count();
    let hook = OnceLoopFaultHook::new(LoopFaultPoint::AfterGraphRunBeforeInsertTaskAttempt);
    let crash_err = env
        .app
        .start_mission_with_fault_hook(&env.ctx, &m.mission_id, &hook);
    assert!(
        crash_err.is_err(),
        "injected crash after GraphRun before insert_task_attempt must return error"
    );

    // Side effect occurred exactly once; GraphRun exists with task association; 0 TaskAttempt rows.
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);
    let runs_proj = env
        .app
        .list_graph_runs(&env.ctx, Some(&env.project_id))
        .expect("list runs");
    let orphan_runs: Vec<_> = runs_proj
        .iter()
        .filter(|r| r.task_id.as_ref() == Some(&t.task_id))
        .collect();
    assert_eq!(orphan_runs.len(), 1);
    let orphan_run_id = orphan_runs[0].run_id.clone();

    let attempts = env
        .app
        .list_task_attempts(&env.ctx, &t.task_id)
        .expect("list attempts");
    assert!(
        attempts.is_empty(),
        "orphan condition must exist organically without TaskAttempt rows"
    );

    // Recovery inspection MUST report NeedsIntervention (never SafeToResumeLoop) with full IDs.
    let insp = env
        .app
        .inspect_mission_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect recovery");
    let cand = insp
        .candidates
        .iter()
        .find(|c| c.mission_id == m.mission_id)
        .expect("recovery candidate present");
    assert_eq!(cand.classification, "NeedsIntervention");
    assert_eq!(cand.active_task_id.as_ref(), Some(&t.task_id));
    assert_eq!(cand.active_run_id.as_ref(), Some(&orphan_run_id));
    assert!(cand.reason.contains(m.mission_id.as_str()));
    assert!(cand.reason.contains(t.task_id.as_str()));
    assert!(cand.reason.contains(orphan_run_id.as_str()));

    // Inspecting RetrySafety on the orphan task also fails closed as RequiresIntervention.
    let rs_insp = env
        .app
        .inspect_retry_safety(&env.ctx, &t.task_id)
        .expect("inspect retry safety");
    assert_eq!(
        rs_insp.assessment.decision,
        RetrySafetyDecision::RequiresIntervention
    );
    assert_eq!(rs_insp.latest_run_id.as_ref(), Some(&orphan_run_id));

    // Repeated recover_mission calls stay Blocked and NEVER create a 2nd GraphRun, TaskAttempt, or side effect.
    let rec1 = env
        .app
        .recover_mission(&env.ctx, &m.mission_id)
        .expect("recover 1 blocks cleanly");
    assert_eq!(rec1.mission.status, MissionStatus::Blocked);
    assert_eq!(rec1.tasks[0].status, TaskStatus::Blocked);
    assert!(rec1.attempts.is_empty());
    assert_eq!(rec1.graph_runs.len(), 1);
    assert_eq!(rec1.graph_runs[0].run_id, orphan_run_id);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    let rec2 = env
        .app
        .recover_mission(&env.ctx, &m.mission_id)
        .expect("recover 2 stays blocked cleanly");
    assert_eq!(rec2.mission.status, MissionStatus::Blocked);
    assert!(rec2.attempts.is_empty());
    assert_eq!(rec2.graph_runs.len(), 1);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    // Resume / retry MUST also remain blocked without duplicate execution.
    assert!(matches!(
        env.app.resume_mission(&env.ctx, &m.mission_id),
        Err(AppError::Conflict { ref kind, .. }) if kind == "NEEDS_INTERVENTION"
    ));
    assert!(matches!(
        env.app.request_task_retry(
            &env.ctx,
            RequestTaskRetryInput {
                task_id: t.task_id.clone(),
                rationale: "attempt bypass".to_string(),
            },
        ),
        Err(AppError::PolicyViolation { ref rule, .. }) if rule == "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED"
    ));
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    // Original GraphRun evidence (journal + tool invocations) remains intact.
    let orphan_detail = env
        .app
        .get_graph_run(&env.ctx, &orphan_run_id)
        .expect("original graph run intact");
    assert!(!orphan_detail.journal.is_empty());
    assert_eq!(orphan_detail.tool_invocations.len(), 1);
}

#[test]
fn mission_04_addendum_01_mission_and_task_create_idempotency() {
    let env = TestEnv::new();
    env.write_graph(
        ".gantry/graphs/f0402_echo.json",
        &echo_graph("f0402-echo", "ok"),
    );

    // 1. Mission create with idempotency_key: create -> same-payload replay -> conflict -> no-key
    let mut m_ctx = env.ctx.clone();
    m_ctx.idempotency_key = Some("f0402_mission_create_k1".to_string());
    let m1 = env
        .app
        .create_mission(
            &m_ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: None,
                title: "  Idempotent Mission  ".to_string(),
                goal: "Verify create_mission idempotency".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("first create_mission");

    // Same key + logically identical payload (even after new scan when snapshot_id was omitted).
    let _ = env
        .app
        .scan_project_harness(&env.ctx, &env.project_id)
        .expect("scan again");
    let m1_replay = env
        .app
        .create_mission(
            &m_ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: None,
                title: "Idempotent Mission".to_string(),
                goal: "Verify create_mission idempotency".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("replay create_mission");
    assert_eq!(m1_replay.mission_id, m1.mission_id);
    assert_eq!(
        env.app
            .list_missions(&env.ctx, Some(&env.project_id))
            .expect("list")
            .len(),
        1
    );

    // Same key + modified logical payload -> IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST conflict.
    let m1_conflict = env.app.create_mission(
        &m_ctx,
        CreateMissionInput {
            project_id: env.project_id.clone(),
            snapshot_id: None,
            title: "Different Mission Title".to_string(),
            goal: "Verify create_mission idempotency".to_string(),
            retry_budget: 2,
            default_validator_id: "harness_bundle".to_string(),
            plan_origin: PlanOrigin::Manual,
            execution_policy: MissionExecutionPolicy::default(),
        },
    );
    assert!(matches!(
        m1_conflict,
        Err(AppError::Conflict { ref kind, .. })
            if kind == "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"
    ));
    assert_eq!(
        env.app
            .list_missions(&env.ctx, Some(&env.project_id))
            .expect("list still 1")
            .len(),
        1
    );

    // Missing idempotency_key -> normal creation produces a distinct second Mission.
    let m2 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: None,
                title: "Idempotent Mission".to_string(),
                goal: "Verify create_mission idempotency".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create_mission without key");
    assert_ne!(m2.mission_id, m1.mission_id);
    assert_eq!(
        env.app
            .list_missions(&env.ctx, Some(&env.project_id))
            .expect("list now 2")
            .len(),
        2
    );

    // 2. Task create with idempotency_key: create -> same-key/canonical-equiv replay -> conflict -> no-key
    let mut t_ctx = env.ctx.clone();
    t_ctx.idempotency_key = Some("f0402_task_create_k1".to_string());
    let t1 = env
        .app
        .create_task(
            &t_ctx,
            CreateTaskInput {
                mission_id: m1.mission_id.clone(),
                seq_no: None,
                title: "  Idempotent Task  ".to_string(),
                acceptance_criteria: "Echo ok".to_string(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({ "b": 2, "a": 1 }),
                graph_relative_path: Some(".gantry/graphs/f0402_echo.json".to_string()),
                graph_inputs: json!({ "y": "two", "x": "one" }),
                granted_permissions: vec![],
            },
        )
        .expect("first create_task");
    assert_eq!(t1.seq_no, 1);

    // Logically identical JSON payload with reordered object keys must replay cleanly.
    let t1_replay = env
        .app
        .create_task(
            &t_ctx,
            CreateTaskInput {
                mission_id: m1.mission_id.clone(),
                seq_no: None,
                title: "Idempotent Task".to_string(),
                acceptance_criteria: "Echo ok".to_string(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({ "a": 1, "b": 2 }),
                graph_relative_path: Some(".gantry/graphs/f0402_echo.json".to_string()),
                graph_inputs: json!({ "x": "one", "y": "two" }),
                granted_permissions: vec![],
            },
        )
        .expect("replay create_task");
    assert_eq!(t1_replay.task_id, t1.task_id);
    assert_eq!(
        env.app
            .list_tasks(&env.ctx, &m1.mission_id)
            .expect("list tasks")
            .len(),
        1
    );

    // Same key + modified task field -> conflict!
    let t1_conflict = env.app.create_task(
        &t_ctx,
        CreateTaskInput {
            mission_id: m1.mission_id.clone(),
            seq_no: None,
            title: "Idempotent Task".to_string(),
            acceptance_criteria: "Changed criteria".to_string(),
            max_attempts: 2,
            validator_id: None,
            validation_payload: json!({ "a": 1, "b": 2 }),
            graph_relative_path: Some(".gantry/graphs/f0402_echo.json".to_string()),
            graph_inputs: json!({ "x": "one", "y": "two" }),
            granted_permissions: vec![],
        },
    );
    assert!(matches!(
        t1_conflict,
        Err(AppError::Conflict { ref kind, .. })
            if kind == "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"
    ));
    assert_eq!(
        env.app
            .list_tasks(&env.ctx, &m1.mission_id)
            .expect("tasks still 1")
            .len(),
        1
    );

    // Missing idempotency_key -> creates distinct second Task with seq_no = 2.
    let t2 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m1.mission_id.clone(),
                seq_no: None,
                title: "Second Task".to_string(),
                acceptance_criteria: "Echo ok".to_string(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/f0402_echo.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create_task without key");
    assert_ne!(t2.task_id, t1.task_id);
    assert_eq!(t2.seq_no, 2);
    assert_eq!(
        env.app
            .list_tasks(&env.ctx, &m1.mission_id)
            .expect("tasks now 2")
            .len(),
        2
    );
}

#[test]
fn mission_04_addendum_01_paused_mission_retry_lifecycle_and_safety_gates() {
    let env = TestEnv::new();

    // 1. Positive Paused -> Retrying -> Executing -> Completed via public APIs:
    // fail_times = 32 runs across DEFAULT_MAX_ADVANCE_STEPS (32), leaving Mission Executing & Task Retrying.
    let flaky_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-f0403-flaky".to_string(),
        name: "Paused Retryable Flaky".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "flaky_idemp".to_string(),
            display_name: "Flaky ReadOnly".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.flaky".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("fail_times".to_string(), json!(32)),
                    ("scope_key".to_string(), json!("f0403_paused_retry")),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/f0403_flaky.json", &flaky_graph);

    let m_ok = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "F04-03 Paused Safe Retry".to_string(),
                goal: "Pause retryable mission then invoke request_task_retry".to_string(),
                retry_budget: 34,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_ok");
    let t_ok = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_ok.mission_id.clone(),
                seq_no: Some(1),
                title: "Retryable after pause".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 34,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/f0403_flaky.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t_ok");

    let partial = env
        .app
        .start_mission(&env.ctx, &m_ok.mission_id)
        .expect("start partial 32 steps");
    assert_eq!(partial.mission.status, MissionStatus::Executing);
    assert_eq!(partial.tasks[0].status, TaskStatus::Retrying);
    assert_eq!(partial.attempts.len(), 32);

    let paused = env
        .app
        .pause_mission(&env.ctx, &m_ok.mission_id)
        .expect("pause retryable mission");
    assert_eq!(paused.status, MissionStatus::Paused);

    let completed = env
        .app
        .request_task_retry(
            &env.ctx,
            RequestTaskRetryInput {
                task_id: t_ok.task_id.clone(),
                rationale: "Operator authorizes retry of clean transient failure".to_string(),
            },
        )
        .expect("Paused -> Retrying -> Executing -> Completed");
    assert_eq!(completed.mission.status, MissionStatus::Completed);
    assert_eq!(completed.tasks[0].status, TaskStatus::Completed);
    assert_eq!(completed.attempts.len(), 33);

    // 2. Negative gate: Paused Mission with RequiresIntervention MUST STILL be denied!
    let unsafe_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-f0403-unsafe".to_string(),
        name: "Unsafe Write Then Fail".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![
            non_idemp_write_node("write_first", RetryPolicy::default(), None),
            GraphNodeSpec {
                node_id: "fail_later".to_string(),
                display_name: "Fail Later".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.mock.flaky".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::new(),
                    static_args: BTreeMap::from([
                        ("fail_times".to_string(), json!(5)),
                        ("scope_key".to_string(), json!("f0403_unsafe_after_write")),
                    ]),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
        ],
        edges: vec![GraphEdgeSpec {
            edge_id: "e1".to_string(),
            from_node: "write_first".to_string(),
            from_port: "out".to_string(),
            to_node: "fail_later".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        }],
    };
    env.write_graph(".gantry/graphs/f0403_unsafe.json", &unsafe_graph);

    let writes_before_unsafe = env.tool_exec.workspace_write_count();
    let m_bad = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "F04-03 Paused Unsafe Denied".to_string(),
                goal: String::new(),
                retry_budget: 3,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_bad");
    let t_bad = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_bad.mission_id.clone(),
                seq_no: Some(1),
                title: "Write then fail".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 3,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/f0403_unsafe.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("create t_bad");
    let blocked_bad = env
        .app
        .start_mission(&env.ctx, &m_bad.mission_id)
        .expect("start m_bad");
    assert_eq!(blocked_bad.mission.status, MissionStatus::Blocked);
    assert_eq!(
        env.tool_exec.workspace_write_count(),
        writes_before_unsafe + 1
    );

    let paused_bad = env
        .app
        .pause_mission(&env.ctx, &m_bad.mission_id)
        .expect("pause m_bad");
    assert_eq!(paused_bad.status, MissionStatus::Paused);

    let denied = env.app.request_task_retry(
        &env.ctx,
        RequestTaskRetryInput {
            task_id: t_bad.task_id,
            rationale: "try unsafe retry while paused".to_string(),
        },
    );
    assert!(matches!(
        denied,
        Err(AppError::PolicyViolation { ref rule, .. }) if rule == "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED"
    ));
    assert_eq!(
        env.app
            .get_mission(&env.ctx, &m_bad.mission_id)
            .expect("reload m_bad")
            .mission
            .status,
        MissionStatus::Paused
    );
    assert_eq!(
        env.tool_exec.workspace_write_count(),
        writes_before_unsafe + 1
    );
}

#[test]
fn mission_04_addendum_02_rs01_retry_budget_no_double_charge_and_safety_gates() {
    let env = TestEnv::new();

    let flaky_32 = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs01-flaky-32".to_string(),
        name: "RS01 Flaky 32".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "flaky_idemp".to_string(),
            display_name: "Flaky 32".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.flaky".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("fail_times".to_string(), json!(32)),
                    ("scope_key".to_string(), json!("rs01_boundary_zero")),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs01_flaky_32.json", &flaky_32);

    // 1. Boundary budget = 0 remaining after RetryableFailure already incremented retries_used (32/32).
    let m_zero = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-01 Zero Remaining Boundary".to_string(),
                goal: "Do not double-charge already-accounted RetryableFailure".to_string(),
                retry_budget: 32,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_zero");
    let t_zero = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_zero.mission_id.clone(),
                seq_no: Some(1),
                title: "Flaky 32 exact budget".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 33,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs01_flaky_32.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t_zero");

    let partial = env
        .app
        .start_mission(&env.ctx, &m_zero.mission_id)
        .expect("start partial 32 attempts");
    assert_eq!(partial.mission.status, MissionStatus::Executing);
    assert_eq!(partial.mission.retries_used, 32);
    assert_eq!(partial.tasks[0].status, TaskStatus::Retrying);
    assert_eq!(partial.attempts.len(), 32);

    let paused = env
        .app
        .pause_mission(&env.ctx, &m_zero.mission_id)
        .expect("pause at retry boundary");
    assert_eq!(paused.status, MissionStatus::Paused);
    assert_eq!(paused.retries_used, 32);

    let mut retry_ctx = env.ctx.clone();
    retry_ctx.idempotency_key = Some("rs01_retry_zero_rem".to_string());
    let completed_zero = env
        .app
        .request_task_retry(
            &retry_ctx,
            RequestTaskRetryInput {
                task_id: t_zero.task_id.clone(),
                rationale: "Resume already-charged safe retry at budget boundary".to_string(),
            },
        )
        .expect("request_task_retry MUST succeed without double charging");
    assert_eq!(completed_zero.mission.status, MissionStatus::Completed);
    assert_eq!(completed_zero.tasks[0].status, TaskStatus::Completed);
    assert_eq!(completed_zero.attempts.len(), 33);
    assert_eq!(completed_zero.graph_runs.len(), 33);
    assert_eq!(
        completed_zero.mission.retries_used, 32,
        "already-charged retry must yield retries_used delta == 0"
    );

    // Same-key replay and no-key duplicate must not double-execute or alter budget.
    let replayed = env
        .app
        .request_task_retry(
            &retry_ctx,
            RequestTaskRetryInput {
                task_id: t_zero.task_id.clone(),
                rationale: "Resume already-charged safe retry at budget boundary".to_string(),
            },
        )
        .expect("idempotent replay returns cached Completed detail");
    assert_eq!(replayed.mission.retries_used, 32);
    assert_eq!(replayed.attempts.len(), 33);
    assert_eq!(replayed.graph_runs.len(), 33);
    assert!(matches!(
        env.app.request_task_retry(
            &env.ctx,
            RequestTaskRetryInput {
                task_id: t_zero.task_id.clone(),
                rationale: "Duplicate after completion".to_string(),
            },
        ),
        Err(AppError::Conflict { ref kind, .. }) if kind == "TASK_OR_MISSION_TERMINAL"
    ));

    // 2. Boundary budget = 1 remaining + new retry approval consumes exact +1 (32 -> 33).
    let flaky_33 = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs01-flaky-33".to_string(),
        name: "RS01 Flaky 33".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "flaky_idemp".to_string(),
            display_name: "Flaky 33".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.flaky".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("fail_times".to_string(), json!(33)),
                    ("scope_key".to_string(), json!("rs01_boundary_one")),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs01_flaky_33.json", &flaky_33);

    let m_one = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-01 Last-1 Boundary & +1 Accounting".to_string(),
                goal: "0 delta on already-charged resume, +1 on subsequent new retry".to_string(),
                retry_budget: 33,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_one");
    let t_one = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_one.mission_id.clone(),
                seq_no: Some(1),
                title: "Flaky 33 with exact 33 retry_budget".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 34,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs01_flaky_33.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t_one");

    let p_one = env
        .app
        .start_mission(&env.ctx, &m_one.mission_id)
        .expect("start partial 32");
    assert_eq!(p_one.mission.retries_used, 32);
    assert_eq!(p_one.tasks[0].status, TaskStatus::Retrying);

    let paused_one = env
        .app
        .pause_mission(&env.ctx, &m_one.mission_id)
        .expect("pause m_one");
    assert_eq!(paused_one.status, MissionStatus::Paused);

    let insp_one = env
        .app
        .inspect_retry_safety(&env.ctx, &t_one.task_id)
        .expect("inspect remaining=1");
    assert_eq!(insp_one.remaining_mission_retry_budget, 1);
    assert_eq!(insp_one.remaining_task_attempts, 2);

    // Attempt 33 uses pre-charged slot (+0), fails cleanly, then approves NEW retry 34 (+1 -> 33).
    let comp_one = env
        .app
        .request_task_retry(
            &env.ctx,
            RequestTaskRetryInput {
                task_id: t_one.task_id.clone(),
                rationale: "Resume retry 33 and allow new retry 34".to_string(),
            },
        )
        .expect("complete m_one at attempt 34");
    assert_eq!(comp_one.mission.status, MissionStatus::Completed);
    assert_eq!(comp_one.attempts.len(), 34);
    assert_eq!(comp_one.graph_runs.len(), 34);
    assert_eq!(comp_one.mission.retries_used, 33);

    // 3. Exhausted mission budget cannot exceed retry_budget:
    // retry_budget=32, fail_times=33 => Attempt 33 resumes (+0), fails, Attempt 34 denied cleanly.
    let flaky_over = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs01-flaky-over".to_string(),
        name: "RS01 Flaky Over".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "flaky_idemp".to_string(),
            display_name: "Flaky Over".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.flaky".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("fail_times".to_string(), json!(33)),
                    ("scope_key".to_string(), json!("rs01_over_budget")),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs01_flaky_over.json", &flaky_over);

    let m_over = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-01 Exhausted After Resumed Retry".to_string(),
                goal: "Attempt 33 runs cleanly then Attempt 34 is rejected at budget=32"
                    .to_string(),
                retry_budget: 32,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_over");
    let t_over = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_over.mission_id.clone(),
                seq_no: Some(1),
                title: "Flaky 33 with budget 32".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 34,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs01_flaky_over.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t_over");
    let _ = env
        .app
        .start_mission(&env.ctx, &m_over.mission_id)
        .expect("start partial 32");
    let _ = env
        .app
        .pause_mission(&env.ctx, &m_over.mission_id)
        .expect("pause m_over");
    let halted_over = env
        .app
        .request_task_retry(
            &env.ctx,
            RequestTaskRetryInput {
                task_id: t_over.task_id.clone(),
                rationale: "Run already-charged attempt 33".to_string(),
            },
        )
        .expect("attempt 33 executes then fails at budget 32");
    assert_eq!(halted_over.mission.status, MissionStatus::Failed);
    assert_eq!(halted_over.attempts.len(), 33);
    assert_eq!(halted_over.mission.retries_used, 32);

    // 4. Safety gate regression: NotRetryable (WaitingApproval) & RequiresIntervention remain blocked.
    env.write_graph(
        ".gantry/graphs/rs01_gate.json",
        &gate_then_echo_graph("rs01-gate"),
    );
    let m_gate = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-01 WaitingApproval Gate".to_string(),
                goal: "NotRetryable gate blocks request_task_retry".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_gate");
    let t_gate = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_gate.mission_id.clone(),
                seq_no: Some(1),
                title: "Wait for approval".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs01_gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t_gate");
    let waiting = env
        .app
        .start_mission(&env.ctx, &m_gate.mission_id)
        .expect("start m_gate");
    assert_eq!(waiting.mission.status, MissionStatus::Blocked);
    let _ = env
        .app
        .pause_mission(&env.ctx, &m_gate.mission_id)
        .expect("pause waiting mission");
    let gate_denied = env.app.request_task_retry(
        &env.ctx,
        RequestTaskRetryInput {
            task_id: t_gate.task_id.clone(),
            rationale: "Bypass approval gate via retry".to_string(),
        },
    );
    assert!(matches!(
        gate_denied,
        Err(AppError::PolicyViolation { ref rule, .. }) if rule == "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED"
    ));
    let gate_after = env
        .app
        .get_mission(&env.ctx, &m_gate.mission_id)
        .expect("reload gate");
    assert_eq!(gate_after.mission.retries_used, 0);
    assert_eq!(gate_after.attempts.len(), 1);

    // RequiresIntervention (non-idempotent write followed by failure) also denied cleanly with 0 side effects.
    let unsafe_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs01-unsafe".to_string(),
        name: "RS01 Unsafe Write Then Fail".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![
            non_idemp_write_node("write_first", RetryPolicy::default(), None),
            GraphNodeSpec {
                node_id: "fail_later".to_string(),
                display_name: "Fail Later".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.mock.flaky".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::new(),
                    static_args: BTreeMap::from([
                        ("fail_times".to_string(), json!(5)),
                        ("scope_key".to_string(), json!("rs01_unsafe_after_write")),
                    ]),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
        ],
        edges: vec![GraphEdgeSpec {
            edge_id: "e1".to_string(),
            from_node: "write_first".to_string(),
            from_port: "out".to_string(),
            to_node: "fail_later".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        }],
    };
    env.write_graph(".gantry/graphs/rs01_unsafe.json", &unsafe_graph);
    let writes_before = env.tool_exec.workspace_write_count();
    let m_int = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-01 RequiresIntervention Gate".to_string(),
                goal: "RequiresIntervention gate blocks request_task_retry".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_int");
    let t_int = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_int.mission_id.clone(),
                seq_no: Some(1),
                title: "Write then fail".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs01_unsafe.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("create t_int");
    let _ = env
        .app
        .start_mission(&env.ctx, &m_int.mission_id)
        .expect("start m_int");
    let _ = env
        .app
        .pause_mission(&env.ctx, &m_int.mission_id)
        .expect("pause m_int");
    let int_denied = env.app.request_task_retry(
        &env.ctx,
        RequestTaskRetryInput {
            task_id: t_int.task_id.clone(),
            rationale: "Try unsafe retry".to_string(),
        },
    );
    assert!(matches!(
        int_denied,
        Err(AppError::PolicyViolation { ref rule, .. }) if rule == "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED"
    ));
    let int_after = env
        .app
        .get_mission(&env.ctx, &m_int.mission_id)
        .expect("reload int");
    assert_eq!(int_after.mission.retries_used, 0);
    assert_eq!(int_after.attempts.len(), 1);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);
}

#[test]
fn mission_04_addendum_02_rs02_cancel_propagates_to_orphan_graph_runs() {
    let env = TestEnv::new();
    env.write_graph(
        ".gantry/graphs/rs02_gate.json",
        &gate_then_echo_graph("rs02-gate"),
    );

    let write_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs02-write".to_string(),
        name: "RS02 Write Once".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![non_idemp_write_node(
            "write_once",
            RetryPolicy::default(),
            None,
        )],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs02_write.json", &write_graph);

    // 1. Non-terminal orphan GraphRun (WaitingApproval): cancel_mission MUST propagate cancellation.
    let m1 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-02 Non-Terminal Orphan Cancel".to_string(),
                goal: "Propagate cancel to orphan WaitingApproval GraphRun".to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m1");
    let t1 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m1.mission_id.clone(),
                seq_no: Some(1),
                title: "Gate orphan".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs02_gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t1");
    let hook1 = OnceLoopFaultHook::new(LoopFaultPoint::AfterGraphRunBeforeInsertTaskAttempt);
    assert!(env
        .app
        .start_mission_with_fault_hook(&env.ctx, &m1.mission_id, &hook1)
        .is_err());

    let detail_pre = env
        .app
        .get_mission(&env.ctx, &m1.mission_id)
        .expect("pre-cancel detail");
    assert!(detail_pre.attempts.is_empty());
    assert_eq!(detail_pre.graph_runs.len(), 1);
    let orphan1_id = detail_pre.graph_runs[0].run_id.clone();
    assert_eq!(
        detail_pre.graph_runs[0].status,
        GraphRunStatus::WaitingApproval
    );

    let cancelled_m1 = env
        .app
        .cancel_mission(&env.ctx, &m1.mission_id)
        .expect("cancel propagates to non-terminal orphan");
    assert_eq!(cancelled_m1.mission.status, MissionStatus::Cancelled);
    assert_eq!(cancelled_m1.tasks[0].status, TaskStatus::Cancelled);
    assert!(
        cancelled_m1.attempts.is_empty(),
        "must not fabricate TaskAttempt rows"
    );
    assert_eq!(cancelled_m1.graph_runs.len(), 1);
    assert_eq!(cancelled_m1.graph_runs[0].run_id, orphan1_id);
    assert_eq!(cancelled_m1.graph_runs[0].status, GraphRunStatus::Cancelled);

    let orphan1_detail = env
        .app
        .get_graph_run(&env.ctx, &orphan1_id)
        .expect("orphan1 evidence preserved");
    assert_eq!(orphan1_detail.approvals.len(), 1);
    assert!(!orphan1_detail.checkpoints.is_empty());
    assert!(orphan1_detail
        .journal
        .iter()
        .any(|j| j.entry_type == "RunCancelled"));

    // Terminal Cancelled Mission is excluded from recovery candidates while RetrySafety keeps surfacing orphan.
    let rec_after_m1 = env
        .app
        .inspect_mission_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect recovery");
    assert!(!rec_after_m1
        .candidates
        .iter()
        .any(|c| c.mission_id == m1.mission_id));
    let rs_after_m1 = env
        .app
        .inspect_retry_safety(&env.ctx, &t1.task_id)
        .expect("retry safety after cancel");
    assert_eq!(
        rs_after_m1.assessment.reason_code,
        "INTERVENTION_ORPHAN_GRAPH_RUN"
    );

    // 2. Uncertainty / failure during orphan cancel: live lease & injected failure prevent Cancelled.
    let m2 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-02 Uncertain Cancel Fails Closed".to_string(),
                goal: "Fail closed when orphan cancel cannot be confirmed".to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m2");
    let _t2 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m2.mission_id.clone(),
                seq_no: Some(1),
                title: "Leased orphan".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs02_gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t2");
    let hook2 = OnceLoopFaultHook::new(LoopFaultPoint::AfterGraphRunBeforeInsertTaskAttempt);
    assert!(env
        .app
        .start_mission_with_fault_hook(&env.ctx, &m2.mission_id, &hook2)
        .is_err());
    let orphan2_id = env
        .app
        .get_mission(&env.ctx, &m2.mission_id)
        .expect("m2 detail")
        .graph_runs[0]
        .run_id
        .clone();

    let lease_key = format!("run:{orphan2_id}");
    let now_str = UtcTimestamp::now().to_rfc3339_utc();
    env.storage
        .acquire_execution_lock(
            &lease_key,
            Some(&env.project_id),
            "live-worker",
            120,
            &now_str,
        )
        .expect("acquire live orphan run lock");
    let err_lease = env.app.cancel_mission(&env.ctx, &m2.mission_id);
    assert!(matches!(
        err_lease,
        Err(AppError::Conflict { ref kind, .. }) if kind == "ORPHAN_GRAPH_CANCEL_INCOMPLETE"
    ));
    let m2_blocked = env
        .app
        .get_mission(&env.ctx, &m2.mission_id)
        .expect("m2 blocked");
    assert_eq!(m2_blocked.mission.status, MissionStatus::Blocked);
    assert!(m2_blocked.attempts.is_empty());
    assert_eq!(
        m2_blocked.graph_runs[0].status,
        GraphRunStatus::WaitingApproval
    );

    env.storage
        .release_execution_lock(&lease_key, "live-worker")
        .expect("release lease");

    // Injected failure during cancel_graph_run propagation also leaves Mission Blocked (NOT Cancelled).
    let fail_cancel_hook = OnceLoopFaultHook::new(LoopFaultPoint::FailOrphanGraphRunCancel);
    let err_injected =
        env.app
            .cancel_mission_with_fault_hook(&env.ctx, &m2.mission_id, &fail_cancel_hook);
    assert!(matches!(
        err_injected,
        Err(AppError::Conflict { ref kind, .. }) if kind == "ORPHAN_GRAPH_CANCEL_INCOMPLETE"
    ));
    let m2_still_blocked = env
        .app
        .get_mission(&env.ctx, &m2.mission_id)
        .expect("m2 still blocked");
    assert_eq!(m2_still_blocked.mission.status, MissionStatus::Blocked);
    assert_eq!(
        m2_still_blocked.graph_runs[0].status,
        GraphRunStatus::WaitingApproval
    );

    // Once clear, cancel_mission succeeds cleanly.
    let m2_cancelled = env
        .app
        .cancel_mission(&env.ctx, &m2.mission_id)
        .expect("m2 cancels once lock released");
    assert_eq!(m2_cancelled.mission.status, MissionStatus::Cancelled);
    assert_eq!(m2_cancelled.graph_runs[0].status, GraphRunStatus::Cancelled);

    // 3. Already-terminal orphan (Succeeded write) + evidence preservation + repeated cancel idempotency.
    let writes_before = env.tool_exec.workspace_write_count();
    let m3 = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-02 Terminal Orphan Evidence Preserved".to_string(),
                goal: "Do not re-cancel Succeeded orphan or duplicate effects".to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m3");
    let _t3 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m3.mission_id.clone(),
                seq_no: Some(1),
                title: "Write then crash before task_attempts insert".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs02_write.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("create t3");
    let hook3 = OnceLoopFaultHook::new(LoopFaultPoint::AfterGraphRunBeforeInsertTaskAttempt);
    assert!(env
        .app
        .start_mission_with_fault_hook(&env.ctx, &m3.mission_id, &hook3)
        .is_err());
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    let orphan3_id = env
        .app
        .get_mission(&env.ctx, &m3.mission_id)
        .expect("m3 pre-cancel")
        .graph_runs[0]
        .run_id
        .clone();
    let ev_pre = env
        .app
        .get_graph_run(&env.ctx, &orphan3_id)
        .expect("orphan3 pre");
    assert_eq!(ev_pre.run.status, GraphRunStatus::Succeeded);
    let journal_len_pre = ev_pre.journal.len();
    let cp_len_pre = ev_pre.checkpoints.len();
    let inv_len_pre = ev_pre.tool_invocations.len();

    let m3_c1 = env
        .app
        .cancel_mission(&env.ctx, &m3.mission_id)
        .expect("cancel with terminal orphan");
    let m3_c2 = env
        .app
        .cancel_mission(&env.ctx, &m3.mission_id)
        .expect("repeat cancel idempotently");
    assert_eq!(m3_c1.mission.status, MissionStatus::Cancelled);
    assert_eq!(m3_c2.mission.status, MissionStatus::Cancelled);
    assert!(m3_c2.attempts.is_empty());
    assert_eq!(m3_c2.graph_runs.len(), 1);
    assert_eq!(m3_c2.graph_runs[0].status, GraphRunStatus::Succeeded);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    let ev_post = env
        .app
        .get_graph_run(&env.ctx, &orphan3_id)
        .expect("orphan3 post");
    assert_eq!(ev_post.journal.len(), journal_len_pre);
    assert_eq!(ev_post.checkpoints.len(), cp_len_pre);
    assert_eq!(ev_post.tool_invocations.len(), inv_len_pre);
}

#[test]
fn mission_04_addendum_02_rs03_requested_mission_orphan_recovery_ordering() {
    let env = TestEnv::new();
    env.write_graph(
        ".gantry/graphs/rs03_echo.json",
        &echo_graph("rs03-echo", "normal"),
    );
    let write_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs03-write".to_string(),
        name: "RS03 Orphan Write".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![non_idemp_write_node(
            "write_once",
            RetryPolicy::default(),
            None,
        )],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs03_write.json", &write_graph);

    // 1. Requested Mission + orphan GraphRun created via public start_graph_run API (0 TaskAttempt rows).
    let m_req_orphan = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-03 Requested With Orphan".to_string(),
                goal: "Detect orphan even while Mission stays Requested".to_string(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_req_orphan");
    let t_req_orphan = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_req_orphan.mission_id.clone(),
                seq_no: Some(1),
                title: "Requested task with pre-existing task_id GraphRun".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_write.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("create t_req_orphan");

    let writes_before = env.tool_exec.workspace_write_count();
    let orphan_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: Some(t_req_orphan.task_id.clone()),
                relative_path: Some(".gantry/graphs/rs03_write.json".to_string()),
                raw_json: None,
                inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("start external graph run linked to task_id");
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);
    assert!(env
        .app
        .list_task_attempts(&env.ctx, &t_req_orphan.task_id)
        .expect("list attempts")
        .is_empty());

    // inspect_mission_recovery MUST check orphan BEFORE skipping Requested Missions.
    let rec = env
        .app
        .inspect_mission_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect recovery");
    let cand = rec
        .candidates
        .iter()
        .find(|c| c.mission_id == m_req_orphan.mission_id)
        .expect("Requested+orphan candidate MUST be reported");
    assert_eq!(cand.status, MissionStatus::Requested);
    assert_eq!(cand.classification, "NeedsIntervention");
    assert_eq!(cand.active_task_id.as_ref(), Some(&t_req_orphan.task_id));
    assert_eq!(cand.active_run_id.as_ref(), Some(&orphan_run.run.run_id));
    assert!(cand.reason.contains(m_req_orphan.mission_id.as_str()));
    assert!(cand.reason.contains(t_req_orphan.task_id.as_str()));
    assert!(cand.reason.contains(orphan_run.run.run_id.as_str()));

    // start_mission & recover_mission MUST reject Requested+orphan fail-closed without creating new runs or effects.
    assert!(matches!(
        env.app.start_mission(&env.ctx, &m_req_orphan.mission_id),
        Err(AppError::Conflict { ref kind, .. }) if kind == "NEEDS_INTERVENTION"
    ));
    assert!(matches!(
        env.app.recover_mission(&env.ctx, &m_req_orphan.mission_id),
        Err(AppError::Conflict { ref kind, .. }) if kind == "NEEDS_INTERVENTION"
    ));
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);
    let m_req_detail = env
        .app
        .get_mission(&env.ctx, &m_req_orphan.mission_id)
        .expect("detail intact");
    assert_eq!(m_req_detail.mission.status, MissionStatus::Requested);
    assert!(m_req_detail.attempts.is_empty());
    assert_eq!(m_req_detail.graph_runs.len(), 1);
    let ev_check = env
        .app
        .get_graph_run(&env.ctx, &orphan_run.run.run_id)
        .expect("evidence intact");
    assert_eq!(ev_check.journal.len(), orphan_run.journal.len());
    assert_eq!(ev_check.checkpoints.len(), orphan_run.checkpoints.len());
    assert_eq!(ev_check.tool_invocations.len(), 1);

    // 2. Requested + No Orphan: excluded from inspect_mission_recovery and runs cleanly when started.
    let m_clean = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS-03 Clean Requested".to_string(),
                goal: "Normal Requested behavior preserved".to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m_clean");
    let _t_clean = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m_clean.mission_id.clone(),
                seq_no: Some(1),
                title: "Echo clean".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_echo.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t_clean");

    let rec_clean = env
        .app
        .inspect_mission_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect recovery clean");
    assert!(!rec_clean
        .candidates
        .iter()
        .any(|c| c.mission_id == m_clean.mission_id));

    let completed_clean = env
        .app
        .start_mission(&env.ctx, &m_clean.mission_id)
        .expect("clean mission completes");
    assert_eq!(completed_clean.mission.status, MissionStatus::Completed);

    // 3. Terminal states (Completed, Cancelled with orphan) NEVER become resumable or appear in recovery.
    let cancelled_orphan = env
        .app
        .cancel_mission(&env.ctx, &m_req_orphan.mission_id)
        .expect("cancel Requested mission with terminal orphan");
    assert_eq!(cancelled_orphan.mission.status, MissionStatus::Cancelled);

    let rec_terminal = env
        .app
        .inspect_mission_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect terminal");
    assert!(!rec_terminal
        .candidates
        .iter()
        .any(|c| c.mission_id == m_clean.mission_id || c.mission_id == m_req_orphan.mission_id));
    assert!(env
        .app
        .start_mission(&env.ctx, &m_clean.mission_id)
        .is_err());
    assert!(env
        .app
        .start_mission(&env.ctx, &m_req_orphan.mission_id)
        .is_err());
}

#[test]
fn mission_04_addendum_03_rs02_t1_external_run_lock_prevents_cancel_before_any_side_effect() {
    let env = TestEnv::new();
    env.write_graph(
        ".gantry/graphs/rs03_t1_gate.json",
        &gate_then_echo_graph("rs03-t1-gate"),
    );

    let m = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS02-03-T1 External Lock Prevents Any Side Effect".to_string(),
                goal: "Fail closed before cancelling active attempt or orphan".to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m");
    let t1 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m.mission_id.clone(),
                seq_no: Some(1),
                title: "Active WaitingApproval task".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_t1_gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t1");
    let t2 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m.mission_id.clone(),
                seq_no: Some(2),
                title: "Pending task with nonterminal orphan".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_t1_gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t2");

    // Start Mission -> t1 executes to WaitingApproval (1 active TaskAttempt, run_1).
    let blocked = env
        .app
        .start_mission(&env.ctx, &m.mission_id)
        .expect("start m -> t1 WaitingApproval");
    assert_eq!(blocked.mission.status, MissionStatus::Blocked);
    assert_eq!(blocked.attempts.len(), 1);
    let run_1 = blocked.attempts[0].run_id.clone();

    // Start public GraphRun on t2 -> creates nonterminal WaitingApproval orphan run_2 (0 TaskAttempts on t2).
    let orphan_detail_pre = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: Some(t2.task_id.clone()),
                relative_path: Some(".gantry/graphs/rs03_t1_gate.json".to_string()),
                raw_json: None,
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("start external run_2 on t2");
    let run_2 = orphan_detail_pre.run.run_id.clone();
    assert_eq!(
        orphan_detail_pre.run.status,
        GraphRunStatus::WaitingApproval
    );
    assert!(env
        .app
        .list_task_attempts(&env.ctx, &t2.task_id)
        .expect("t2 attempts")
        .is_empty());

    let run_1_j_pre = env
        .app
        .get_graph_run(&env.ctx, &run_1)
        .expect("run_1 pre")
        .journal
        .len();
    let run_2_j_pre = orphan_detail_pre.journal.len();

    // Acquire run_2 lock via competing owner.
    let run_2_key = format!("run:{run_2}");
    let now_str = UtcTimestamp::now().to_rfc3339_utc();
    env.storage
        .acquire_execution_lock(
            &run_2_key,
            Some(&env.project_id),
            "competing-t1-worker",
            120,
            &now_str,
        )
        .expect("acquire competing run_2 lock");

    let cancel_err = env.app.cancel_mission(&env.ctx, &m.mission_id);
    assert!(matches!(
        cancel_err,
        Err(AppError::Conflict { ref kind, .. }) if kind == "ORPHAN_GRAPH_CANCEL_INCOMPLETE"
    ));

    // Assert NO partial cancellation happened anywhere!
    let run_1_post = env.app.get_graph_run(&env.ctx, &run_1).expect("run_1 post");
    let run_2_post = env.app.get_graph_run(&env.ctx, &run_2).expect("run_2 post");
    assert_eq!(run_1_post.run.status, GraphRunStatus::WaitingApproval);
    assert_eq!(run_2_post.run.status, GraphRunStatus::WaitingApproval);
    assert_eq!(run_1_post.journal.len(), run_1_j_pre);
    assert_eq!(run_2_post.journal.len(), run_2_j_pre);

    let t1_atts = env
        .app
        .list_task_attempts(&env.ctx, &t1.task_id)
        .expect("t1 atts");
    assert_eq!(t1_atts.len(), 1);
    assert_eq!(t1_atts[0].status, "WaitingApproval");
    assert!(t1_atts[0].is_active);
    assert!(env
        .app
        .list_task_attempts(&env.ctx, &t2.task_id)
        .expect("t2 still 0 atts")
        .is_empty());

    let m_after_fail = env
        .app
        .get_mission(&env.ctx, &m.mission_id)
        .expect("reload mission after fail");
    assert_ne!(m_after_fail.mission.status, MissionStatus::Cancelled);
    assert_ne!(m_after_fail.tasks[0].status, TaskStatus::Cancelled);
    assert_ne!(m_after_fail.tasks[1].status, TaskStatus::Cancelled);

    // Release competing lock and retry cancel_mission -> succeeds cleanly.
    env.storage
        .release_execution_lock(&run_2_key, "competing-t1-worker")
        .expect("release run_2 lock");
    let cancelled = env
        .app
        .cancel_mission(&env.ctx, &m.mission_id)
        .expect("cancel succeeds after lock release");
    assert_eq!(cancelled.mission.status, MissionStatus::Cancelled);
    assert_eq!(cancelled.tasks[0].status, TaskStatus::Cancelled);
    assert_eq!(cancelled.tasks[1].status, TaskStatus::Cancelled);
    assert_eq!(
        env.app
            .get_graph_run(&env.ctx, &run_1)
            .expect("run_1 cancelled")
            .run
            .status,
        GraphRunStatus::Cancelled
    );
    assert_eq!(
        env.app
            .get_graph_run(&env.ctx, &run_2)
            .expect("run_2 cancelled")
            .run
            .status,
        GraphRunStatus::Cancelled
    );
    let t1_atts_final = env
        .app
        .list_task_attempts(&env.ctx, &t1.task_id)
        .expect("t1 final atts");
    assert_eq!(t1_atts_final[0].status, "Cancelled");
    assert!(!t1_atts_final[0].is_active);
    assert!(env
        .app
        .list_task_attempts(&env.ctx, &t2.task_id)
        .expect("t2 still 0 atts final")
        .is_empty());
}

#[test]
fn mission_04_addendum_03_rs02_t2_lock_ordering_and_all_or_nothing_pre_acquisition() {
    let env = TestEnv::new();
    env.write_graph(
        ".gantry/graphs/rs03_t2_gate.json",
        &gate_then_echo_graph("rs03-t2-gate"),
    );

    let m = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS02-03-T2 Sorted Pre-Acquisition & All-or-Nothing Release".to_string(),
                goal: "Acquire ascending run locks and release earlier lock on conflict"
                    .to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m");
    let t1 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m.mission_id.clone(),
                seq_no: Some(1),
                title: "Orphan A".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_t2_gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t1");
    let t2 = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m.mission_id.clone(),
                seq_no: Some(2),
                title: "Orphan B".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_t2_gate.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create t2");

    let run_a = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: Some(t1.task_id.clone()),
                relative_path: Some(".gantry/graphs/rs03_t2_gate.json".to_string()),
                raw_json: None,
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("start run_a")
        .run
        .run_id;
    let run_b = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: Some(t2.task_id.clone()),
                relative_path: Some(".gantry/graphs/rs03_t2_gate.json".to_string()),
                raw_json: None,
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("start run_b")
        .run
        .run_id;

    let (earlier_run_id, later_run_id) = if run_a.as_str() <= run_b.as_str() {
        (run_a, run_b)
    } else {
        (run_b, run_a)
    };
    let earlier_key = format!("run:{earlier_run_id}");
    let later_key = format!("run:{later_run_id}");

    // Hold ONLY the lexically LATER target lock so cancel_mission acquires earlier_run_id first,
    // then encounters LOCK_CONFLICT on later_run_id and must deterministically release earlier_run_id.
    let now_str = UtcTimestamp::now().to_rfc3339_utc();
    env.storage
        .acquire_execution_lock(
            &later_key,
            Some(&env.project_id),
            "competing-t2-later",
            120,
            &now_str,
        )
        .expect("hold later lock");

    let cancel_res = env.app.cancel_mission(&env.ctx, &m.mission_id);
    match cancel_res {
        Err(AppError::Conflict {
            ref kind,
            ref message,
        }) => {
            assert_eq!(kind, "ORPHAN_GRAPH_CANCEL_INCOMPLETE");
            assert!(
                message.contains(later_run_id.as_str()),
                "expected conflict on lexically later run {later_run_id}, got: {message}"
            );
        }
        other => panic!("expected Conflict(ORPHAN_GRAPH_CANCEL_INCOMPLETE), got {other:?}"),
    }

    // Earlier guard MUST have been released cleanly; later lock MUST remain intact.
    assert!(
        env.storage
            .get_execution_lock_info(&earlier_key)
            .expect("query earlier lock")
            .is_none(),
        "earlier lock guard must be released after conflict on later target"
    );
    let later_info = env
        .storage
        .get_execution_lock_info(&later_key)
        .expect("query later lock")
        .expect("later lock still present");
    assert_eq!(later_info.owner_id, "competing-t2-later");

    // Verify earlier lock can be immediately acquired externally (zero leak).
    env.storage
        .acquire_execution_lock(
            &earlier_key,
            Some(&env.project_id),
            "probe-no-leak",
            10,
            &now_str,
        )
        .expect("earlier lock free to acquire");
    env.storage
        .release_execution_lock(&earlier_key, "probe-no-leak")
        .expect("release probe");

    // Neither GraphRun nor Mission/Task was partially cancelled.
    assert_eq!(
        env.app
            .get_graph_run(&env.ctx, &earlier_run_id)
            .expect("earlier intact")
            .run
            .status,
        GraphRunStatus::WaitingApproval
    );
    assert_eq!(
        env.app
            .get_graph_run(&env.ctx, &later_run_id)
            .expect("later intact")
            .run
            .status,
        GraphRunStatus::WaitingApproval
    );
    let m_intact = env
        .app
        .get_mission(&env.ctx, &m.mission_id)
        .expect("m intact");
    assert_eq!(m_intact.mission.status, MissionStatus::Requested);
    assert_eq!(m_intact.tasks[0].status, TaskStatus::Pending);
    assert_eq!(m_intact.tasks[1].status, TaskStatus::Pending);

    // Release later lock and verify clean cancellation succeeds.
    env.storage
        .release_execution_lock(&later_key, "competing-t2-later")
        .expect("release later lock");
    let cancelled = env
        .app
        .cancel_mission(&env.ctx, &m.mission_id)
        .expect("cancel succeeds after later lock released");
    assert_eq!(cancelled.mission.status, MissionStatus::Cancelled);
    assert_eq!(cancelled.graph_runs.len(), 2);
    assert!(cancelled
        .graph_runs
        .iter()
        .all(|r| r.status == GraphRunStatus::Cancelled));
}

#[test]
fn mission_04_addendum_03_rs02_t3_competing_resume_and_recover_blocked_while_cancel_owns_lock() {
    let env = TestEnv::new();
    let gate_then_write = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs03-t3-gate-write".to_string(),
        name: "RS03 T3 Gate Then Write".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![
            GraphNodeSpec {
                node_id: "gate".to_string(),
                display_name: "Approval Gate".to_string(),
                node_type: GraphNodeType::ApprovalGateNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::ApprovalGate {
                    approval_mode: ApprovalMode::ExplicitGate,
                    scope_summary: "Approve before non-idempotent write".to_string(),
                    ttl_minutes: Some(30),
                },
            },
            non_idemp_write_node("write_after_gate", RetryPolicy::default(), None),
        ],
        edges: vec![GraphEdgeSpec {
            edge_id: "e1".to_string(),
            from_node: "gate".to_string(),
            from_port: "out".to_string(),
            to_node: "write_after_gate".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        }],
    };
    env.write_graph(".gantry/graphs/rs03_t3_gate_write.json", &gate_then_write);

    let m = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS02-03-T3 Competing Resume/Recover Race Blocked".to_string(),
                goal: "Hold run lock across cancel so competing resume/recover cannot drive run"
                    .to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m");
    let t = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m.mission_id.clone(),
                seq_no: Some(1),
                title: "Gate then non-idempotent write".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_t3_gate_write.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("create t");

    let writes_before = env.tool_exec.workspace_write_count();
    let orphan = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: Some(t.task_id.clone()),
                relative_path: Some(".gantry/graphs/rs03_t3_gate_write.json".to_string()),
                raw_json: None,
                inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("start gate orphan");
    assert_eq!(orphan.run.status, GraphRunStatus::WaitingApproval);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before);

    // Grant approval so a competing resume_graph_run would execute write_after_gate if unlocked!
    let apr = &orphan.approvals[0];
    env.app
        .grant_approval(
            &env.ctx,
            GrantApprovalCommand {
                approval_id: apr.approval_id.clone(),
                expected_bound_hash: apr.bound_hash.clone(),
                approval_mode: ApprovalMode::ExplicitGate,
                rationale: "Authorized before competing cancel race".to_string(),
            },
        )
        .expect("grant approval");

    struct RaceVerifyHook<'a> {
        app: &'a PlatformApp,
        storage: &'a SqliteStorage,
        tool_exec: &'a BuiltinToolExecutor,
        run_id: gantry_domain::GraphRunId,
        writes_before: u32,
        fired: AtomicBool,
    }

    impl LoopFaultHook for RaceVerifyHook<'_> {
        fn check(&self, point: LoopFaultPoint) -> AppResult<()> {
            if point == LoopFaultPoint::AfterCancelLocksAcquiredBeforeCancel
                && !self.fired.swap(true, Ordering::SeqCst)
            {
                let lock_key = format!("run:{}", self.run_id);
                let held_info = self
                    .storage
                    .get_execution_lock_info(&lock_key)?
                    .expect("cancel must already hold run lock at this hook");
                assert!(
                    held_info.owner_id.starts_with("loop:cancel:"),
                    "unexpected owner: {}",
                    held_info.owner_id
                );

                // Competing caller on another thread tries BOTH recover_graph_run and resume_graph_run.
                let (rec_res, res_res) = std::thread::scope(|s| {
                    let h = s.spawn(|| {
                        let comp_ctx = RequestContext::for_cli("competing-racer");
                        let rec = self.app.recover_graph_run(
                            &comp_ctx,
                            &self.run_id,
                            vec!["workspace:write".to_string()],
                        );
                        let res = self.app.resume_graph_run(
                            &comp_ctx,
                            ResumeGraphRunInput {
                                run_id: self.run_id.clone(),
                                granted_permissions: vec!["workspace:write".to_string()],
                                intervention_resolution: None,
                            },
                        );
                        (rec, res)
                    });
                    h.join().expect("join competing thread")
                });

                assert!(
                    matches!(rec_res, Err(AppError::Conflict { ref kind, .. }) if kind == "LOCK_CONFLICT"),
                    "competing recover_graph_run MUST fail with LOCK_CONFLICT, got {rec_res:?}"
                );
                assert!(
                    matches!(res_res, Err(AppError::Conflict { ref kind, .. }) if kind == "LOCK_CONFLICT"),
                    "competing resume_graph_run MUST fail with LOCK_CONFLICT, got {res_res:?}"
                );
                assert_eq!(
                    self.tool_exec.workspace_write_count(),
                    self.writes_before,
                    "competing caller must execute ZERO side effects while cancel holds run lock"
                );
            }
            Ok(())
        }
    }

    let hook = RaceVerifyHook {
        app: &env.app,
        storage: &env.storage,
        tool_exec: &env.tool_exec,
        run_id: orphan.run.run_id.clone(),
        writes_before,
        fired: AtomicBool::new(false),
    };

    let cancelled = env
        .app
        .cancel_mission_with_fault_hook(&env.ctx, &m.mission_id, &hook)
        .expect("cancel mission proceeds cleanly after blocking competitors");
    assert!(hook.fired.load(Ordering::SeqCst));
    assert_eq!(cancelled.mission.status, MissionStatus::Cancelled);
    assert_eq!(cancelled.tasks[0].status, TaskStatus::Cancelled);
    assert!(cancelled.attempts.is_empty());
    assert_eq!(cancelled.graph_runs.len(), 1);
    assert_eq!(cancelled.graph_runs[0].status, GraphRunStatus::Cancelled);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before);

    // Run lock MUST be released after cancellation completes.
    assert!(env
        .storage
        .get_execution_lock_info(&format!("run:{}", orphan.run.run_id))
        .expect("query released run lock")
        .is_none());

    // Post-cancel resume returns terminal Cancelled with zero side effects.
    let post = env
        .app
        .resume_graph_run(
            &env.ctx,
            ResumeGraphRunInput {
                run_id: orphan.run.run_id,
                granted_permissions: vec!["workspace:write".to_string()],
                intervention_resolution: None,
            },
        )
        .expect("terminal Cancelled idempotent");
    assert_eq!(post.run.status, GraphRunStatus::Cancelled);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before);
}

#[test]
fn mission_04_addendum_03_rs02_t4_terminal_runs_and_repeated_cancel_remain_stable() {
    let env = TestEnv::new();
    let write_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m04-rs03-t4-write".to_string(),
        name: "RS03 T4 Terminal Write".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![non_idemp_write_node(
            "write_once",
            RetryPolicy::default(),
            None,
        )],
        edges: vec![],
    };
    env.write_graph(".gantry/graphs/rs03_t4_write.json", &write_graph);

    let m = env
        .app
        .create_mission(
            &env.ctx,
            CreateMissionInput {
                project_id: env.project_id.clone(),
                snapshot_id: Some(env.snapshot_id.clone()),
                title: "RS02-03-T4 Terminal Run & Repeated Cancel Stability".to_string(),
                goal: "Preserve already-terminal orphan hashes and cancel idempotently".to_string(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".to_string(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create m");
    let t = env
        .app
        .create_task(
            &env.ctx,
            CreateTaskInput {
                mission_id: m.mission_id.clone(),
                seq_no: Some(1),
                title: "Already-terminal orphan".to_string(),
                acceptance_criteria: String::new(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: Some(".gantry/graphs/rs03_t4_write.json".to_string()),
                graph_inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("create t");

    let writes_before = env.tool_exec.workspace_write_count();
    let term_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: Some(t.task_id.clone()),
                relative_path: Some(".gantry/graphs/rs03_t4_write.json".to_string()),
                raw_json: None,
                inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("start terminal write orphan");
    assert_eq!(term_run.run.status, GraphRunStatus::Succeeded);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    let pre_journal_hashes: Vec<(i64, String, String)> = term_run
        .journal
        .iter()
        .map(|j| (j.journal_seq, j.entry_type.clone(), j.entry_hash.clone()))
        .collect();
    let pre_cp_digests: Vec<(String, String)> = term_run
        .checkpoints
        .iter()
        .map(|c| (c.checkpoint_id.to_string(), c.state_digest.clone()))
        .collect();
    let pre_inv_ids: Vec<String> = term_run
        .tool_invocations
        .iter()
        .map(|i| i.invocation_id.to_string())
        .collect();

    // Cancel with idempotency key A, replay with key A, repeat with key B, repeat without key.
    let mut ctx_a = env.ctx.clone();
    ctx_a.idempotency_key = Some("rs02_t4_cancel_k_a".to_string());
    let mut ctx_b = env.ctx.clone();
    ctx_b.idempotency_key = Some("rs02_t4_cancel_k_b".to_string());

    let c1 = env
        .app
        .cancel_mission(&ctx_a, &m.mission_id)
        .expect("cancel k_a");
    let c_replay = env
        .app
        .cancel_mission(&ctx_a, &m.mission_id)
        .expect("replay k_a");
    let c2 = env
        .app
        .cancel_mission(&ctx_b, &m.mission_id)
        .expect("repeat k_b");
    let c3 = env
        .app
        .cancel_mission(&env.ctx, &m.mission_id)
        .expect("repeat no key");

    for res in [&c1, &c_replay, &c2, &c3] {
        assert_eq!(res.mission.status, MissionStatus::Cancelled);
        assert_eq!(res.tasks[0].status, TaskStatus::Cancelled);
        assert!(res.attempts.is_empty());
        assert_eq!(res.graph_runs.len(), 1);
        assert_eq!(res.graph_runs[0].status, GraphRunStatus::Succeeded);
    }
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    let post_run = env
        .app
        .get_graph_run(&env.ctx, &term_run.run.run_id)
        .expect("reload terminal run");
    assert_eq!(post_run.run.status, GraphRunStatus::Succeeded);
    let post_journal_hashes: Vec<(i64, String, String)> = post_run
        .journal
        .iter()
        .map(|j| (j.journal_seq, j.entry_type.clone(), j.entry_hash.clone()))
        .collect();
    let post_cp_digests: Vec<(String, String)> = post_run
        .checkpoints
        .iter()
        .map(|c| (c.checkpoint_id.to_string(), c.state_digest.clone()))
        .collect();
    let post_inv_ids: Vec<String> = post_run
        .tool_invocations
        .iter()
        .map(|i| i.invocation_id.to_string())
        .collect();
    assert_eq!(post_journal_hashes, pre_journal_hashes);
    assert_eq!(post_cp_digests, pre_cp_digests);
    assert_eq!(post_inv_ids, pre_inv_ids);
}
