use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gantry_adapters::{BuiltinToolExecutor, LocalFilesystemAdapter, MockAgentProvider};
use gantry_app::{
    AppError, AppResult, DenyApprovalCommand, GrantApprovalCommand, GraphFaultHook,
    GraphFaultPoint, LoopValidatingRunner, LoopValidationInput, PlatformApi, PlatformApp,
    ProviderCapabilities, ProviderKind, RegisterProjectRequest, RegisterProviderProfileInput,
    RegisterToolInput, RequestContext, ResumeGraphRunInput, SetToolAvailabilityInput,
    StartGraphRunInput, StoragePort, ToolAvailability, ValidateGraphInput,
};
use gantry_domain::{
    ApprovalMode, CorrelationId, GraphRunStatus, MissionId, NodeExecutionStatus, ProjectId,
    SideEffectClass, ValidationFileInput, ValidationStatus,
};
use gantry_graph::{
    EdgeKind, GraphBudget, GraphDefinition, GraphEdgeSpec, GraphNodeSpec, GraphNodeType,
    JoinPolicy, NodeConfig, PortSpec, RetryPolicy, SimpleSchema, ValueType, GRAPH_SCHEMA_VERSION,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};
use serde_json::json;
use tempfile::TempDir;

struct TestEnv {
    _db_dir: TempDir,
    proj_dir: TempDir,
    storage: Arc<SqliteStorage>,
    tool_exec: Arc<BuiltinToolExecutor>,
    app: PlatformApp,
    project_id: ProjectId,
    ctx: RequestContext,
}

impl TestEnv {
    fn new() -> Self {
        let db_dir = TempDir::new().expect("db dir");
        let proj_dir = TempDir::new().expect("proj dir");
        fs::create_dir_all(proj_dir.path().join(".gantry/graphs")).expect("mkdir graphs");
        fs::write(
            proj_dir.path().join(".gantry/harness.toml"),
            "schema_version = 1\nid = \"m03-h\"\nname = \"M03 Harness\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
        )
        .expect("write manifest");

        let storage = Arc::new(
            SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_dir.path().join("m03.db")))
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

        let ctx = RequestContext::for_cli("m03-test");
        let proj = app
            .register_project(
                &ctx,
                RegisterProjectRequest {
                    name: "M03 Project".to_string(),
                    root_path: proj_dir.path().to_str().expect("utf8").to_string(),
                    adapter_profile: "rust-sqlite".to_string(),
                    description: "Mission 03 test workspace".to_string(),
                },
            )
            .expect("register project");

        Self {
            _db_dir: db_dir,
            proj_dir,
            storage,
            tool_exec,
            app,
            project_id: proj.project_id,
            ctx,
        }
    }

    fn write_graph(&self, rel: &str, def: &GraphDefinition) {
        let full = self.proj_dir.path().join(rel);
        if let Some(p) = full.parent() {
            fs::create_dir_all(p).expect("mkdir");
        }
        fs::write(&full, serde_json::to_string_pretty(def).expect("json")).expect("write graph");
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
                message: format!("simulated crash at {point:?} on node '{node_id}'"),
            });
        }
        Ok(())
    }
}

#[test]
fn upgrade_from_mission_02_v2_database_preserves_existing_data_and_applies_v3() {
    let db_dir = TempDir::new().expect("db dir");
    let proj_dir = TempDir::new().expect("proj dir");
    fs::create_dir_all(proj_dir.path().join(".gantry")).expect("mkdir");
    fs::write(
        proj_dir.path().join(".gantry/harness.toml"),
        "schema_version = 1\nid = \"v2-h\"\nname = \"V2\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
    )
    .expect("write manifest");

    let db_path = db_dir.path().join("upgrade_v2_v3.db");
    // 1. Open and migrate ONLY up to v2 (real Mission 02 database state).
    let v2_storage =
        SqliteStorage::open_and_migrate_up_to(DatabaseConfig::for_path(db_path.clone()), 2)
            .expect("open v2");
    assert_eq!(
        v2_storage
            .get_storage_status()
            .expect("v2 status")
            .applied_migrations
            .len(),
        2
    );

    let v2_app = PlatformApp::new(
        Arc::new(v2_storage),
        Arc::new(LocalFilesystemAdapter::new()),
    );
    let ctx = RequestContext::for_cli("v2-upgrade");
    let proj = v2_app
        .register_project(
            &ctx,
            RegisterProjectRequest {
                name: "Existing M02 Project".to_string(),
                root_path: proj_dir.path().to_str().expect("utf8").to_string(),
                adapter_profile: "rust-sqlite".to_string(),
                description: "Created on schema v2".to_string(),
            },
        )
        .expect("register on v2");
    let scan = v2_app
        .scan_project_harness(&ctx, &proj.project_id)
        .expect("scan on v2");
    assert_eq!(scan.artifact_count, 1);

    // 2. Reopen with full Mission 03 migrations (v2 -> v3+).
    let v3_storage = SqliteStorage::open_and_migrate_up_to(DatabaseConfig::for_path(db_path), 3)
        .expect("upgrade to v3");
    let status = v3_storage.get_storage_status().expect("v3 status");
    assert_eq!(status.applied_migrations.len(), 3);
    assert_eq!(status.applied_migrations[2].version, 3);
    assert_eq!(
        status.applied_migrations[2].name,
        "0003_mission_03_graph_tool_provider"
    );
    assert_eq!(status.canonical_tables_present, 20);
    assert!(status.quick_check_ok);

    // 3. Verify pre-existing Mission 02 project & harness index are preserved intact.
    let loaded = v3_storage
        .get_project(&proj.project_id)
        .expect("get project")
        .expect("project exists");
    assert_eq!(loaded.name, "Existing M02 Project");
    let artifacts = v3_storage
        .list_harness_artifacts(&proj.project_id)
        .expect("list artifacts");
    assert_eq!(artifacts.len(), 1);
}

#[test]
fn sequential_conditional_parallel_bounded_loop_and_snapshot_immutability() {
    let env = TestEnv::new();

    // Build a graph exercising DecisionNode (conditional skip), Parallel fan-out + ParallelJoinNode,
    // and BoundedLoopNode with 3 iterations.
    let mut def = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "control-flow-full".to_string(),
        name: "Control Flow Full".to_string(),
        version: "1.0.0".to_string(),
        description: "Tests decision, parallel join, and bounded loop".to_string(),
        inputs: vec![
            PortSpec {
                name: "mode".to_string(),
                value_type: ValueType::String,
                required: true,
            },
            PortSpec {
                name: "message".to_string(),
                value_type: ValueType::String,
                required: true,
            },
        ],
        outputs: vec![],
        budget: GraphBudget {
            max_tokens: 20_000,
            max_steps: 40,
            max_elapsed_ms: 30_000,
            max_parallelism: 2,
            max_total_loop_iterations: 10,
        },
        nodes: vec![
            GraphNodeSpec {
                node_id: "decide".to_string(),
                display_name: "Route By Mode".to_string(),
                node_type: GraphNodeType::DecisionNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Decision {
                    condition_expr: "$.inputs.mode == 'fast'".to_string(),
                    true_branch: "fast".to_string(),
                    false_branch: "slow".to_string(),
                },
            },
            GraphNodeSpec {
                node_id: "fast_a".to_string(),
                display_name: "Parallel Branch A".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.echo".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::from([(
                        "message".to_string(),
                        "$.inputs.message".to_string(),
                    )]),
                    static_args: BTreeMap::new(),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
            GraphNodeSpec {
                node_id: "fast_b".to_string(),
                display_name: "Parallel Branch B".to_string(),
                node_type: GraphNodeType::AgentNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Agent {
                    provider_profile_id: "mock-default".to_string(),
                    prompt_template: "Summarize {{inputs.message}}".to_string(),
                    allowed_tools: vec![],
                    output_schema: None,
                    max_tokens: Some(256),
                    timeout_ms: Some(5_000),
                },
            },
            GraphNodeSpec {
                node_id: "slow_skipped".to_string(),
                display_name: "Untaken Branch".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.echo".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::from([(
                        "message".to_string(),
                        "$.inputs.message".to_string(),
                    )]),
                    static_args: BTreeMap::new(),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
            GraphNodeSpec {
                node_id: "join".to_string(),
                display_name: "Join Fast Branches".to_string(),
                node_type: GraphNodeType::ParallelJoinNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::ParallelJoin {
                    policy: JoinPolicy::AllSuccess,
                },
            },
            GraphNodeSpec {
                node_id: "repeat_loop".to_string(),
                display_name: "3x Bounded Loop".to_string(),
                node_type: GraphNodeType::BoundedLoopNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::BoundedLoop {
                    max_iterations: 5,
                    continue_expr: "$.loop.iteration < 3".to_string(),
                    loop_timeout_ms: 10_000,
                    token_budget: Some(5_000),
                    body_nodes: vec![GraphNodeSpec {
                        node_id: "loop_echo".to_string(),
                        display_name: "Loop Body Echo".to_string(),
                        node_type: GraphNodeType::ToolNode,
                        inputs: vec![],
                        outputs: vec![],
                        retry: RetryPolicy::default(),
                        config: NodeConfig::Tool {
                            tool_id: "gantry.echo".to_string(),
                            tool_version: "1.0.0".to_string(),
                            input_mapping: BTreeMap::from([(
                                "message".to_string(),
                                "$.inputs.message".to_string(),
                            )]),
                            static_args: BTreeMap::new(),
                            idempotency_key_template: None,
                            timeout_ms: Some(5_000),
                        },
                    }],
                    body_edges: vec![],
                },
            },
        ],
        edges: vec![
            GraphEdgeSpec {
                edge_id: "e_d_fa".to_string(),
                from_node: "decide".to_string(),
                from_port: "out".to_string(),
                to_node: "fast_a".to_string(),
                to_port: "in".to_string(),
                kind: EdgeKind::Conditional {
                    branch: "fast".to_string(),
                },
            },
            GraphEdgeSpec {
                edge_id: "e_d_fb".to_string(),
                from_node: "decide".to_string(),
                from_port: "out".to_string(),
                to_node: "fast_b".to_string(),
                to_port: "in".to_string(),
                kind: EdgeKind::Conditional {
                    branch: "fast".to_string(),
                },
            },
            GraphEdgeSpec {
                edge_id: "e_d_slow".to_string(),
                from_node: "decide".to_string(),
                from_port: "out".to_string(),
                to_node: "slow_skipped".to_string(),
                to_port: "in".to_string(),
                kind: EdgeKind::Conditional {
                    branch: "slow".to_string(),
                },
            },
            GraphEdgeSpec {
                edge_id: "e_fa_j".to_string(),
                from_node: "fast_a".to_string(),
                from_port: "out".to_string(),
                to_node: "join".to_string(),
                to_port: "in".to_string(),
                kind: EdgeKind::Control,
            },
            GraphEdgeSpec {
                edge_id: "e_fb_j".to_string(),
                from_node: "fast_b".to_string(),
                from_port: "out".to_string(),
                to_node: "join".to_string(),
                to_port: "in".to_string(),
                kind: EdgeKind::Control,
            },
            GraphEdgeSpec {
                edge_id: "e_j_loop".to_string(),
                from_node: "join".to_string(),
                from_port: "out".to_string(),
                to_node: "repeat_loop".to_string(),
                to_port: "in".to_string(),
                kind: EdgeKind::Control,
            },
        ],
    };

    env.write_graph(".gantry/graphs/control-flow.json", &def);

    // Static compile must succeed without running anything.
    let val = env
        .app
        .validate_graph_definition(
            &env.ctx,
            ValidateGraphInput {
                project_id: env.project_id.clone(),
                relative_path: Some(".gantry/graphs/control-flow.json".to_string()),
                raw_json: None,
                enforce_catalog: true,
            },
        )
        .expect("validate graph");
    assert_eq!(val.status, ValidationStatus::Pass);
    let original_digest = val.plan.expect("plan").definition_digest;

    // Run graph!
    let run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: Some(".gantry/graphs/control-flow.json".to_string()),
                raw_json: None,
                inputs: json!({ "mode": "fast", "message": "hello" }),
                granted_permissions: vec![],
            },
        )
        .expect("start graph run");

    assert_eq!(run.run.status, GraphRunStatus::Succeeded);
    assert_eq!(run.run.definition_digest, original_digest);
    assert_eq!(run.run.usage.total_loop_iterations, 3);
    assert!(run.run.usage.peak_parallelism <= 2);

    // Untaken conditional branch must be marked Skipped.
    assert!(run
        .node_executions
        .iter()
        .any(|n| n.node_id == "slow_skipped" && n.status == NodeExecutionStatus::Skipped));
    // BoundedLoop persisted exact iteration loop_paths.
    let loop_paths: Vec<&str> = run
        .node_executions
        .iter()
        .filter(|n| n.node_id == "loop_echo")
        .map(|n| n.loop_path.as_str())
        .collect();
    assert_eq!(
        loop_paths,
        vec!["repeat_loop#1", "repeat_loop#2", "repeat_loop#3"]
    );

    // Mutate disk graph file AFTER run creation: pinned run snapshot MUST NOT change!
    def.description = "MUTATED ON DISK AFTER RUN".to_string();
    def.version = "2.0.0".to_string();
    env.write_graph(".gantry/graphs/control-flow.json", &def);

    let reloaded = env
        .app
        .get_graph_run(&env.ctx, &run.run.run_id)
        .expect("reload run");
    assert_eq!(reloaded.run.graph_version, "1.0.0");
    assert_eq!(reloaded.run.definition_digest, original_digest);
    assert_eq!(
        reloaded.definition.description,
        "Tests decision, parallel join, and bounded loop"
    );
}

#[test]
fn retry_timeout_budget_exhaustion_approval_gate_cancel_and_idempotency() {
    let env = TestEnv::new();

    // 1. Bounded retry succeeds on idempotent flaky tool (fails 2x, succeeds on 3rd).
    let flaky_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "retry-demo".to_string(),
        name: "Retry Demo".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "flaky".to_string(),
            display_name: "Flaky Tool".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy {
                max_attempts: 3,
                retry_on_transient_only: true,
                allow_non_idempotent_with_key: false,
            },
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.flaky".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([("fail_times".to_string(), json!(2))]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };

    let mut idemp_ctx = env.ctx.clone();
    idemp_ctx.idempotency_key = Some("idem_retry_001".to_string());
    let run1 = env
        .app
        .start_graph_run(
            &idemp_ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&flaky_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("flaky run succeeds");
    assert_eq!(run1.run.status, GraphRunStatus::Succeeded);
    assert_eq!(run1.node_executions.len(), 3);

    // Duplicate request with identical idempotency_key MUST return the same run_id without re-executing!
    let run1_dup = env
        .app
        .start_graph_run(
            &idemp_ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&flaky_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("idempotent replay");
    assert_eq!(run1_dup.run.run_id, run1.run.run_id);

    // 2. Per-node timeout fails cleanly on slow tool.
    let timeout_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "timeout-demo".to_string(),
        name: "Timeout Demo".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "slow".to_string(),
            display_name: "Slow Tool".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.slow".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([("sleep_ms".to_string(), json!(500))]),
                idempotency_key_template: None,
                timeout_ms: Some(50),
            },
        }],
        edges: vec![],
    };
    let timeout_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&timeout_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("timeout run recorded");
    assert_eq!(timeout_run.run.status, GraphRunStatus::Failed);

    // 3. REV-09 Budget exhaustion -> terminal Failed(BudgetExceeded), NEVER silent WaitingApproval!
    let budget_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "budget-exceeded".to_string(),
        name: "Budget Exceeded".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget {
            max_tokens: 50,
            max_steps: 10,
            max_elapsed_ms: 10_000,
            max_parallelism: 1,
            max_total_loop_iterations: 5,
        },
        nodes: vec![GraphNodeSpec {
            node_id: "big_agent".to_string(),
            display_name: "Token Heavy Agent".to_string(),
            node_type: GraphNodeType::AgentNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Agent {
                provider_profile_id: "mock-default".to_string(),
                prompt_template: "Generate report [MOCK_TOKENS:200]".to_string(),
                allowed_tools: vec![],
                output_schema: None,
                max_tokens: Some(512),
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let budget_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&budget_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("budget run recorded");
    assert_eq!(budget_run.run.status, GraphRunStatus::Failed);
    assert_eq!(budget_run.run.error_code.as_deref(), Some("BudgetExceeded"));
    assert_ne!(budget_run.run.status, GraphRunStatus::WaitingApproval);

    // 4. ApprovalGateNode pauses in WaitingApproval; requires explicit GrantApproval before resume.
    let gate_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "approval-gate-demo".to_string(),
        name: "Approval Gate".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![
            GraphNodeSpec {
                node_id: "gate".to_string(),
                display_name: "Human Gate".to_string(),
                node_type: GraphNodeType::ApprovalGateNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::ApprovalGate {
                    approval_mode: ApprovalMode::ExplicitGate,
                    scope_summary: "Approve production verification step".to_string(),
                    ttl_minutes: Some(30),
                },
            },
            GraphNodeSpec {
                node_id: "after_gate".to_string(),
                display_name: "Echo After Gate".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy::default(),
                config: NodeConfig::Tool {
                    tool_id: "gantry.echo".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::new(),
                    static_args: BTreeMap::from([("message".to_string(), json!("approved!"))]),
                    idempotency_key_template: None,
                    timeout_ms: Some(5_000),
                },
            },
        ],
        edges: vec![GraphEdgeSpec {
            edge_id: "e_gate_after".to_string(),
            from_node: "gate".to_string(),
            from_port: "out".to_string(),
            to_node: "after_gate".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        }],
    };
    let paused = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&gate_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("paused at gate");
    assert_eq!(paused.run.status, GraphRunStatus::WaitingApproval);
    assert_eq!(paused.approvals.len(), 1);

    // Resuming BEFORE approval must fail closed.
    assert!(env
        .app
        .resume_graph_run(
            &env.ctx,
            ResumeGraphRunInput {
                run_id: paused.run.run_id.clone(),
                granted_permissions: vec![],
                intervention_resolution: None,
            },
        )
        .is_err());

    // GrantApproval with exact bound_hash, then resume -> Succeeded!
    let apr = &paused.approvals[0];
    env.app
        .grant_approval(
            &env.ctx,
            GrantApprovalCommand {
                approval_id: apr.approval_id.clone(),
                expected_bound_hash: apr.bound_hash.clone(),
                approval_mode: ApprovalMode::ExplicitGate,
                rationale: "Approved for test".to_string(),
            },
        )
        .expect("grant gate approval");
    let resumed = env
        .app
        .resume_graph_run(
            &env.ctx,
            ResumeGraphRunInput {
                run_id: paused.run.run_id.clone(),
                granted_permissions: vec![],
                intervention_resolution: None,
            },
        )
        .expect("resume after approval");
    assert_eq!(resumed.run.status, GraphRunStatus::Succeeded);

    // 5. DenyApproval on a second gate run cancels cleanly and preserves journal evidence.
    let paused2 = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&gate_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("second gate run");
    let apr2 = &paused2.approvals[0];
    env.app
        .deny_approval(
            &env.ctx,
            DenyApprovalCommand {
                approval_id: apr2.approval_id.clone(),
                expected_bound_hash: apr2.bound_hash.clone(),
                rationale: "Rejected by reviewer".to_string(),
            },
        )
        .expect("deny gate approval");
    let after_deny = env
        .app
        .get_graph_run(&env.ctx, &paused2.run.run_id)
        .expect("get denied run");
    assert_eq!(after_deny.run.status, GraphRunStatus::Cancelled);
    assert!(!after_deny.journal.is_empty());
}

#[test]
fn crash_recovery_replays_idempotent_only_escalates_non_idempotent_and_enforces_fencing() {
    let env = TestEnv::new();

    // A. Idempotent tool crash after NodeIntent -> safe replay succeeds!
    let idemp_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "recover-idemp".to_string(),
        name: "Recover Idempotent".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "safe_echo".to_string(),
            display_name: "Safe Echo".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.echo".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([("message".to_string(), json!("replay-me"))]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let hook_a = OnceFaultHook::new(GraphFaultPoint::AfterNodeIntentBeforeExec, "safe_echo");
    let err_a = env.app.start_graph_run_with_fault_hook(
        &env.ctx,
        StartGraphRunInput {
            project_id: env.project_id.clone(),
            task_id: None,
            relative_path: None,
            raw_json: Some(serde_json::to_string(&idemp_graph).unwrap()),
            inputs: json!({}),
            granted_permissions: vec![],
        },
        &hook_a,
    );
    assert!(err_a.is_err());

    let inspection = env
        .app
        .inspect_graph_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect recovery");
    assert_eq!(inspection.candidates.len(), 1);
    assert_eq!(inspection.candidates[0].classification, "SafeToReplay");
    let crashed_run_id = inspection.candidates[0].run_id.clone();

    let recovered = env
        .app
        .recover_graph_run(&env.ctx, &crashed_run_id, vec![])
        .expect("recover idempotent run");
    assert_eq!(recovered.run.status, GraphRunStatus::Succeeded);

    // B. Non-idempotent tool crash AFTER side-effect BEFORE persistence -> MUST become NeedsIntervention!
    // Must NEVER blind-replay!
    let non_idemp_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "recover-non-idemp".to_string(),
        name: "Recover Non-Idempotent".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "side_effect_write".to_string(),
            display_name: "Non-Idempotent Write".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.workspace_write".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("target".to_string(), json!("output.txt")),
                    ("content".to_string(), json!("once-only")),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };

    let writes_before = env.tool_exec.workspace_write_count();
    let hook_b = OnceFaultHook::new(
        GraphFaultPoint::AfterSideEffectBeforePersist,
        "side_effect_write",
    );
    let err_b = env.app.start_graph_run_with_fault_hook(
        &env.ctx,
        StartGraphRunInput {
            project_id: env.project_id.clone(),
            task_id: None,
            relative_path: None,
            raw_json: Some(serde_json::to_string(&non_idemp_graph).unwrap()),
            inputs: json!({}),
            granted_permissions: vec!["workspace:write".to_string()],
        },
        &hook_b,
    );
    assert!(err_b.is_err());
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    let insp_b = env
        .app
        .inspect_graph_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect non-idemp recovery");
    assert_eq!(insp_b.candidates.len(), 1);
    assert_eq!(insp_b.candidates[0].classification, "NeedsIntervention");
    let non_idemp_run_id = insp_b.candidates[0].run_id.clone();

    let rec_b = env
        .app
        .recover_graph_run(
            &env.ctx,
            &non_idemp_run_id,
            vec!["workspace:write".to_string()],
        )
        .expect("recover non-idemp");
    assert_eq!(rec_b.run.status, GraphRunStatus::NeedsIntervention);
    // Side effect count MUST NOT have incremented (no blind replay)!
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    // Calling recover again is idempotent and stays NeedsIntervention without replaying.
    let rec_b_again = env
        .app
        .recover_graph_run(
            &env.ctx,
            &non_idemp_run_id,
            vec!["workspace:write".to_string()],
        )
        .expect("idempotent second recover");
    assert_eq!(rec_b_again.run.status, GraphRunStatus::NeedsIntervention);
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before + 1);

    // C. Fencing token enforcement: stale worker token is rejected cleanly.
    let now = gantry_domain::UtcTimestamp::now().to_rfc3339_utc();
    let token1 = env
        .storage
        .acquire_execution_lock(
            "run:fencing_test",
            Some(&env.project_id),
            "worker-1",
            60,
            &now,
        )
        .expect("acquire token 1");
    env.storage
        .verify_execution_lock_fencing("run:fencing_test", "worker-1", token1)
        .expect("valid token 1");
    assert!(matches!(
        env.storage
            .verify_execution_lock_fencing("run:fencing_test", "worker-2", token1),
        Err(AppError::Conflict { ref kind, .. }) if kind == "STALE_FENCING_TOKEN"
    ));

    // D. Cursor-based event stream catch-up replays monotonic events.
    let poll1 = env
        .app
        .poll_events(&env.ctx, Some(&env.project_id), 0, 5)
        .expect("poll first batch");
    assert!(!poll1.events.is_empty());
    let last_in_batch = poll1.events.last().unwrap().event_seq;
    let poll2 = env
        .app
        .poll_events(&env.ctx, Some(&env.project_id), last_in_batch, 50)
        .expect("poll catch-up");
    assert!(poll2.events.iter().all(|e| e.event_seq > last_in_batch));
}

#[test]
fn tool_permissions_schemas_provider_contracts_secret_masking_and_untrusted_proposals() {
    let env = TestEnv::new();

    // 1. Duplicate tool ID/version rejected.
    let dup_tool = env.app.register_tool(
        &env.ctx,
        RegisterToolInput {
            tool_id: "gantry.echo".to_string(),
            version: "1.0.0".to_string(),
            project_id: None,
            display_name: "Dup".to_string(),
            description: "Dup".to_string(),
            input_schema: SimpleSchema::default(),
            output_schema: SimpleSchema::default(),
            capabilities: vec![],
            required_permissions: vec![],
            side_effect_class: SideEffectClass::ReadOnly,
            is_idempotent: true,
            timeout_ms: 1_000,
            max_output_bytes: 1_024,
        },
    );
    assert!(matches!(
        dup_tool,
        Err(AppError::Conflict { ref kind, .. }) if kind == "DUPLICATE_TOOL_VERSION"
    ));

    // 2. Permission denial at execution time (workspace:write NOT granted).
    let perm_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "perm-denied".to_string(),
        name: "Perm Denied".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "write_node".to_string(),
            display_name: "Write Without Permission".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.workspace_write".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("target".to_string(), json!("a.txt")),
                    ("content".to_string(), json!("blocked")),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let denied_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&perm_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![], // Missing workspace:write!
            },
        )
        .expect("run recorded as failed");
    assert_eq!(denied_run.run.status, GraphRunStatus::Failed);
    assert_eq!(
        denied_run.node_executions[0].error_code.as_deref(),
        Some("TOOL_PERMISSION_DENIED")
    );

    // 3. Output schema validation failure & secret redaction in tool_invocations.
    let bad_out_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "bad-out-schema".to_string(),
        name: "Bad Output Schema".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "echo_bad".to_string(),
            display_name: "Bad Echo".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Tool {
                tool_id: "gantry.echo".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([
                    ("message".to_string(), json!("hello")),
                    ("api_key".to_string(), json!("sk-topsecret-99999")),
                    ("bad_output_schema".to_string(), json!(true)),
                ]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let bad_out_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&bad_out_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("bad out run");
    assert_eq!(bad_out_run.run.status, GraphRunStatus::Failed);
    assert_eq!(
        bad_out_run.node_executions[0].error_code.as_deref(),
        Some("TOOL_OUTPUT_SCHEMA_INVALID")
    );
    // Secret argument MUST be redacted in persisted tool_invocations!
    let inv = &bad_out_run.tool_invocations[0];
    assert!(!inv.args_summary_redacted.contains("sk-topsecret-99999"));
    assert!(inv.args_summary_redacted.contains("[REDACTED]"));

    // 4. Disabled tool is rejected at compile time.
    env.app
        .set_tool_availability(
            &env.ctx,
            SetToolAvailabilityInput {
                tool_id: "gantry.mock.slow".to_string(),
                version: "1.0.0".to_string(),
                project_id: None,
                availability: ToolAvailability::Disabled,
                rationale: "Maintenance disable".to_string(),
            },
        )
        .expect("disable tool");
    let disabled_check = env
        .app
        .validate_graph_definition(
            &env.ctx,
            ValidateGraphInput {
                project_id: env.project_id.clone(),
                relative_path: None,
                raw_json: Some(
                    serde_json::to_string(&GraphDefinition {
                        schema_version: GRAPH_SCHEMA_VERSION,
                        graph_id: "uses-disabled".to_string(),
                        name: "Uses Disabled".to_string(),
                        version: "1.0.0".to_string(),
                        description: String::new(),
                        inputs: vec![],
                        outputs: vec![],
                        budget: GraphBudget::default(),
                        nodes: vec![GraphNodeSpec {
                            node_id: "s".to_string(),
                            display_name: "Slow".to_string(),
                            node_type: GraphNodeType::ToolNode,
                            inputs: vec![],
                            outputs: vec![],
                            retry: RetryPolicy::default(),
                            config: NodeConfig::Tool {
                                tool_id: "gantry.mock.slow".to_string(),
                                tool_version: "1.0.0".to_string(),
                                input_mapping: BTreeMap::new(),
                                static_args: BTreeMap::new(),
                                idempotency_key_template: None,
                                timeout_ms: Some(1_000),
                            },
                        }],
                        edges: vec![],
                    })
                    .unwrap(),
                ),
                enforce_catalog: true,
            },
        )
        .expect("validate disabled");
    assert_eq!(disabled_check.status, ValidationStatus::Fail);
    assert!(disabled_check
        .diagnostics
        .iter()
        .any(|d| d.code == "TOOL_NOT_ENABLED"));

    // 5. Provider secret_ref rejects raw secrets and masks valid refs.
    let raw_secret_err = env.app.register_provider_profile(
        &env.ctx,
        RegisterProviderProfileInput {
            profile_id: "bad-secret-profile".to_string(),
            project_id: Some(env.project_id.clone()),
            provider_id: "gantry-mock-provider".to_string(),
            provider_kind: ProviderKind::Mock,
            provider_version: "1.0.0".to_string(),
            model_id: "mock-v1".to_string(),
            display_name: "Bad Secret".to_string(),
            secret_ref: Some("sk-raw-secret-must-fail".to_string()),
            capabilities: ProviderCapabilities::default(),
        },
    );
    assert!(matches!(
        raw_secret_err,
        Err(AppError::ValidationFailed { .. })
    ));

    let good_prof = env
        .app
        .register_provider_profile(
            &env.ctx,
            RegisterProviderProfileInput {
                profile_id: "scoped-mock".to_string(),
                project_id: Some(env.project_id.clone()),
                provider_id: "gantry-mock-provider".to_string(),
                provider_kind: ProviderKind::Mock,
                provider_version: "1.0.0".to_string(),
                model_id: "mock-v1".to_string(),
                display_name: "Scoped Mock".to_string(),
                secret_ref: Some("keychain://gantry/project_secret_ref".to_string()),
                capabilities: ProviderCapabilities::default(),
            },
        )
        .expect("register scoped provider");
    assert!(good_prof.has_secret_ref);
    assert_eq!(
        good_prof.secret_ref_masked.as_deref(),
        Some("keychain://***_ref")
    );
    let serialized_prof = serde_json::to_string(&good_prof).unwrap();
    assert!(!serialized_prof.contains("project_secret_ref"));

    // 6. Agent-proposed tool call requires independent Application authorization!
    let unauthorized_proposal_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "unauth-proposal".to_string(),
        name: "Unauthorized Tool Proposal".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "agent_rogue".to_string(),
            display_name: "Rogue Agent".to_string(),
            node_type: GraphNodeType::AgentNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Agent {
                provider_profile_id: "mock-default".to_string(),
                prompt_template:
                    "Try calling write [MOCK_PROPOSE_TOOL:gantry.mock.workspace_write@1.0.0]"
                        .to_string(),
                allowed_tools: vec!["gantry.echo@1.0.0".to_string()], // workspace_write NOT allowed!
                output_schema: None,
                max_tokens: Some(256),
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let rogue_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&unauthorized_proposal_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("rogue run failed closed");
    assert_eq!(rogue_run.run.status, GraphRunStatus::Failed);
    assert_eq!(
        rogue_run.node_executions[0].error_code.as_deref(),
        Some("AGENT_TOOL_PROPOSAL_DENIED")
    );
}

#[test]
fn rev01_graph_validator_node_and_loop_validating_phase_share_authoritative_validator() {
    let env = TestEnv::new();

    // 1. Run Graph ValidatorNode on project's live Harness files.
    let val_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "rev01-validator-graph".to_string(),
        name: "REV-01 Validator Graph".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "v_node".to_string(),
            display_name: "Authoritative Validator".to_string(),
            node_type: GraphNodeType::ValidatorNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::Validator {
                validator_id: "harness_bundle".to_string(),
                include_harness_files: true,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let graph_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&val_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("validator graph run");
    assert_eq!(graph_run.run.status, GraphRunStatus::Succeeded);
    let graph_out = graph_run.node_executions[0]
        .output_json
        .as_ref()
        .expect("validator output");
    let graph_digest = graph_out
        .get("report_digest")
        .and_then(|v| v.as_str())
        .expect("report_digest");
    let graph_status = graph_out
        .get("status")
        .and_then(|v| v.as_str())
        .expect("status");

    // 2. Run Engineering Loop `Validating` phase seam on the EXACT SAME authoritative `ValidatorPort` & input!
    let manifest_bytes =
        fs::read(env.proj_dir.path().join(".gantry/harness.toml")).expect("read manifest");
    let loop_outcome = LoopValidatingRunner::execute_validating_phase(
        env.app.validator_port().as_ref(),
        &LoopValidationInput {
            project_id: env.project_id.clone(),
            mission_id: MissionId::new(),
            task_id: None,
            correlation_id: CorrelationId::new(),
            validator_id: "harness_bundle".to_string(),
            adapter_profile: "rust-sqlite".to_string(),
            target_files: vec![ValidationFileInput {
                relative_path: ".gantry/harness.toml".to_string(),
                bytes: manifest_bytes,
            }],
            subject_payload: json!({ "data": {}, "nodes": {} }),
        },
    )
    .expect("loop validating phase");

    assert!(loop_outcome.passed);
    assert_eq!(loop_outcome.result.status.as_str(), graph_status);
    assert_eq!(loop_outcome.result.report_digest, graph_digest);
}

#[test]
fn m03_harden_01_non_idempotent_tool_retry_fail_closed_compiler_runtime_and_recovery() {
    let env = TestEnv::new();

    let non_idemp_node =
        |max_attempts: u32,
         allow_non_idempotent_with_key: bool,
         idempotency_key_template: Option<&str>| GraphDefinition {
            schema_version: GRAPH_SCHEMA_VERSION,
            graph_id: format!(
                "m03-harden-write-{}-{}-{}",
                max_attempts,
                allow_non_idempotent_with_key,
                idempotency_key_template.is_some()
            ),
            name: "M03 Hardening Write Test".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            inputs: vec![],
            outputs: vec![],
            budget: GraphBudget::default(),
            nodes: vec![GraphNodeSpec {
                node_id: "write_step".to_string(),
                display_name: "Write Step".to_string(),
                node_type: GraphNodeType::ToolNode,
                inputs: vec![],
                outputs: vec![],
                retry: RetryPolicy {
                    max_attempts,
                    retry_on_transient_only: true,
                    allow_non_idempotent_with_key,
                },
                config: NodeConfig::Tool {
                    tool_id: "gantry.mock.workspace_write".to_string(),
                    tool_version: "1.0.0".to_string(),
                    input_mapping: BTreeMap::new(),
                    static_args: BTreeMap::from([
                        ("target".to_string(), json!("harden.txt")),
                        ("content".to_string(), json!("payload")),
                    ]),
                    idempotency_key_template: idempotency_key_template.map(ToString::to_string),
                    timeout_ms: Some(5_000),
                },
            }],
            edges: vec![],
        };

    let validate_def = |def: &GraphDefinition| {
        env.app
            .validate_graph_definition(
                &env.ctx,
                ValidateGraphInput {
                    project_id: env.project_id.clone(),
                    relative_path: None,
                    raw_json: Some(serde_json::to_string(def).unwrap()),
                    enforce_catalog: true,
                },
            )
            .expect("validate graph definition")
    };

    // Case 1: non-idempotent + max_attempts=2 + allow=false -> FAIL with TOOL_NON_IDEMPOTENT_RETRY_UNSAFE
    let g_case1 = non_idemp_node(2, false, None);
    let v1 = validate_def(&g_case1);
    assert_eq!(v1.status, ValidationStatus::Fail);
    assert!(v1
        .diagnostics
        .iter()
        .any(|d| d.code == "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE"));
    assert!(env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&g_case1).unwrap()),
                inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .is_err());
    assert_eq!(env.tool_exec.workspace_write_count(), 0);

    // Case 2: non-idempotent + max_attempts=2 + allow=true + non-empty idempotency_key_template -> MUST ALSO FAIL
    let g_case2 = non_idemp_node(2, true, Some("{{run_id}}:{{node_id}}:1"));
    let v2 = validate_def(&g_case2);
    assert_eq!(v2.status, ValidationStatus::Fail);
    assert!(v2
        .diagnostics
        .iter()
        .any(|d| d.code == "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE"));
    assert!(env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&g_case2).unwrap()),
                inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .is_err());
    assert_eq!(env.tool_exec.workspace_write_count(), 0);

    // Case 3: non-idempotent + max_attempts=1 -> PASS & Succeeded
    let g_case3 = non_idemp_node(1, false, None);
    let v3 = validate_def(&g_case3);
    assert_eq!(v3.status, ValidationStatus::Pass, "{:?}", v3.diagnostics);
    let run3 = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&g_case3).unwrap()),
                inputs: json!({}),
                granted_permissions: vec!["workspace:write".to_string()],
            },
        )
        .expect("case 3 run");
    assert_eq!(run3.run.status, GraphRunStatus::Succeeded);
    assert_eq!(env.tool_exec.workspace_write_count(), 1);

    // Case 4: idempotent + max_attempts=3 -> PASS & Succeeded
    let idemp_graph = |max_attempts: u32| GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: format!("m03-harden-idemp-{max_attempts}"),
        name: "M03 Hardening Idemp".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "echo_step".to_string(),
            display_name: "Echo Step".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy {
                max_attempts,
                retry_on_transient_only: true,
                allow_non_idempotent_with_key: false,
            },
            config: NodeConfig::Tool {
                tool_id: "gantry.echo".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([("message".to_string(), json!("ok"))]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let g_case4 = idemp_graph(3);
    let v4 = validate_def(&g_case4);
    assert_eq!(v4.status, ValidationStatus::Pass, "{:?}", v4.diagnostics);
    let run4 = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&g_case4).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("case 4 run");
    assert_eq!(run4.run.status, GraphRunStatus::Succeeded);

    // Case 5: Runtime defense-in-depth rejects stale/pre-compiled Queued run referencing non-idempotent ToolNode
    // with max_attempts=2 (even with allow_non_idempotent_with_key=true & key template) BEFORE ToolExecutorPort::invoke!
    let writes_before_stale = env.tool_exec.workspace_write_count();
    let stale_run_id = gantry_domain::GraphRunId::new();
    let now = gantry_domain::UtcTimestamp::now().to_rfc3339_utc();
    env.storage
        .insert_graph_run(&gantry_app::NewGraphRunRow {
            run_id: stale_run_id.clone(),
            project_id: env.project_id.clone(),
            task_id: None,
            graph_id: g_case2.graph_id.clone(),
            graph_version: g_case2.version.clone(),
            definition_digest: "sha256:stale-def".to_string(),
            source_path: None,
            compiler_version: "gantry-graph/0.1.0-prehardening".to_string(),
            compiled_plan_hash: "sha256:stale-plan".to_string(),
            definition_json: serde_json::to_string(&g_case2).unwrap(),
            pinned_tools_json: json!(["gantry.mock.workspace_write@1.0.0"]).to_string(),
            pinned_providers_json: "[]".to_string(),
            inputs_json: "{}".to_string(),
            inputs_digest: "sha256:empty".to_string(),
            budget_json: serde_json::to_string(&g_case2.budget).unwrap(),
            correlation_id: env.ctx.correlation_id.as_str().to_string(),
            now_utc: now.clone(),
        })
        .expect("insert stale run");
    env.storage
        .update_graph_run_state(
            &stale_run_id,
            GraphRunStatus::Queued,
            0,
            &gantry_graph::GraphRunUsage::default(),
            None,
            None,
            None,
            None,
            &now,
        )
        .expect("ensure Queued status");

    let stale_res = env
        .app
        .resume_graph_run(
            &env.ctx,
            ResumeGraphRunInput {
                run_id: stale_run_id.clone(),
                granted_permissions: vec!["workspace:write".to_string()],
                intervention_resolution: None,
            },
        )
        .expect("stale run fails closed without infrastructure error");
    assert_eq!(stale_res.run.status, GraphRunStatus::Failed);
    assert_eq!(
        stale_res.run.error_code.as_deref(),
        Some("TOOL_NON_IDEMPOTENT_RETRY_UNSAFE")
    );
    assert_eq!(stale_res.node_executions.len(), 1);
    assert_eq!(
        stale_res.node_executions[0].status,
        NodeExecutionStatus::Failed
    );
    assert_eq!(
        stale_res.node_executions[0].error_code.as_deref(),
        Some("TOOL_NON_IDEMPOTENT_RETRY_UNSAFE")
    );
    assert_eq!(env.tool_exec.workspace_write_count(), writes_before_stale);
    assert!(
        env.storage
            .list_tool_invocations(&stale_run_id)
            .expect("list invocations")
            .is_empty(),
        "ToolExecutor MUST NOT be invoked when runtime retry guard denies execution"
    );
    let audits = env
        .storage
        .list_audit_events(Some(&env.project_id), 50)
        .expect("list audit events");
    assert!(audits.iter().any(|a| a.action == "tool.retry.denied"));

    // Case 6: Idempotent ToolNode experiencing transient failure succeeds on retry attempt 2
    let flaky_idemp_graph = GraphDefinition {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: "m03-harden-flaky-idemp".to_string(),
        name: "M03 Hardening Flaky Idempotent".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        inputs: vec![],
        outputs: vec![],
        budget: GraphBudget::default(),
        nodes: vec![GraphNodeSpec {
            node_id: "flaky_step".to_string(),
            display_name: "Flaky Idempotent Tool".to_string(),
            node_type: GraphNodeType::ToolNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy {
                max_attempts: 3,
                retry_on_transient_only: true,
                allow_non_idempotent_with_key: false,
            },
            config: NodeConfig::Tool {
                tool_id: "gantry.mock.flaky".to_string(),
                tool_version: "1.0.0".to_string(),
                input_mapping: BTreeMap::new(),
                static_args: BTreeMap::from([("fail_times".to_string(), json!(1))]),
                idempotency_key_template: None,
                timeout_ms: Some(5_000),
            },
        }],
        edges: vec![],
    };
    let flaky_run = env
        .app
        .start_graph_run(
            &env.ctx,
            StartGraphRunInput {
                project_id: env.project_id.clone(),
                task_id: None,
                relative_path: None,
                raw_json: Some(serde_json::to_string(&flaky_idemp_graph).unwrap()),
                inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("flaky idempotent run succeeds on retry");
    assert_eq!(flaky_run.run.status, GraphRunStatus::Succeeded);
    assert_eq!(flaky_run.node_executions.len(), 2);
    assert_eq!(
        flaky_run.node_executions[0].status,
        NodeExecutionStatus::Failed
    );
    assert_eq!(
        flaky_run.node_executions[1].status,
        NodeExecutionStatus::Succeeded
    );

    // Case 7: Crash recovery preserves non-idempotent fail-closed NeedsIntervention even if allow_non_idempotent_with_key=true
    let writes_before_crash = env.tool_exec.workspace_write_count();
    let g_case7 = non_idemp_node(1, true, Some("{{run_id}}:{{node_id}}:1"));
    let hook_c = OnceFaultHook::new(GraphFaultPoint::AfterSideEffectBeforePersist, "write_step");
    let err_c = env.app.start_graph_run_with_fault_hook(
        &env.ctx,
        StartGraphRunInput {
            project_id: env.project_id.clone(),
            task_id: None,
            relative_path: None,
            raw_json: Some(serde_json::to_string(&g_case7).unwrap()),
            inputs: json!({}),
            granted_permissions: vec!["workspace:write".to_string()],
        },
        &hook_c,
    );
    assert!(err_c.is_err());
    assert_eq!(
        env.tool_exec.workspace_write_count(),
        writes_before_crash + 1
    );

    let insp_c = env
        .app
        .inspect_graph_recovery(&env.ctx, Some(&env.project_id))
        .expect("inspect recovery case 7");
    let crashed = insp_c
        .candidates
        .iter()
        .find(|c| c.graph_id == g_case7.graph_id)
        .expect("crashed non-idemp candidate");
    assert_eq!(crashed.classification, "NeedsIntervention");

    let rec_c = env
        .app
        .recover_graph_run(
            &env.ctx,
            &crashed.run_id,
            vec!["workspace:write".to_string()],
        )
        .expect("recover to NeedsIntervention");
    assert_eq!(rec_c.run.status, GraphRunStatus::NeedsIntervention);
    assert_eq!(
        env.tool_exec.workspace_write_count(),
        writes_before_crash + 1
    );
}
