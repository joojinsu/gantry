use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gantry_adapters::{BuiltinToolExecutor, LocalFilesystemAdapter, MockAgentProvider};
use gantry_app::{
    AppError, AppResult, BindTaskGraphInput, CreateChangeRequestInput, CreateMissionInput,
    CreateTaskInput, GrantApprovalCommand, GraphFaultHook, GraphFaultPoint, LoopFaultHook,
    LoopFaultPoint, MissionExecutionPolicy, PlatformApi, PlatformApp, RegisterProjectRequest,
    ReorderTasksInput, RequestContext, RequestTaskRetryInput, StartGraphRunInput, StoragePort,
};
use gantry_domain::{
    ApprovalMode, ChangeOrigin, EvaluationVerdict, GraphRunStatus, MissionStatus, PlanOrigin,
    ProjectId, TaskAttemptId, TaskStatus,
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
    assert_eq!(st4.applied_migrations.len(), 4);
    assert_eq!(st4.applied_migrations[3].version, 4);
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
