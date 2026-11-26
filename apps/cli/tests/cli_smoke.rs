use std::fs;
use std::process::Command;

use gantry_app::{
    ApplyStatusSummary, ApprovalRequestRecord, ChangePlanDiff, ChangeRequestDetail,
    ChangeRequestSummary, GraphRunDetail, GraphValidationResult, HarnessScanResult,
    HarnessValidationResult, LoopEvaluationRecord, LoopStatusSummary, MissionDetail,
    MissionPlanValidationResult, MissionSummary, PlatformInfo, ProjectRecord,
    ProviderProfileRecord, ProviderValidationResult, RetrySafetyInspection, StorageStatus,
    TaskAttemptRecord, TaskRecord, ToolRecord,
};
use tempfile::TempDir;

#[test]
fn cli_version_platform_info_and_storage_status_work_with_temp_db() {
    let bin = env!("CARGO_BIN_EXE_gantry");
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("cli_smoke.db");

    // 1. gantry --version
    let ver = Command::new(bin)
        .arg("--version")
        .output()
        .expect("run gantry --version");
    assert!(
        ver.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ver.stderr)
    );
    let ver_out = String::from_utf8_lossy(&ver.stdout);
    assert!(
        ver_out.contains("gantry"),
        "unexpected version output: {ver_out}"
    );

    // 2. gantry --db <path> platform info --json
    let info_out = Command::new(bin)
        .args([
            "--db",
            db_path.to_str().expect("utf8 path"),
            "platform",
            "info",
            "--json",
        ])
        .output()
        .expect("run gantry platform info");
    assert!(
        info_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&info_out.stderr)
    );
    let info: PlatformInfo =
        serde_json::from_slice(&info_out.stdout).expect("parse PlatformInfo JSON");
    assert_eq!(info.product_name, "Gantry Engineering Platform");
    assert_eq!(info.package_prefix, "gantry-");
    assert_eq!(info.canonical_table_count, 20);

    // 3. gantry --db <path> storage status --json
    let status_out = Command::new(bin)
        .args([
            "--db",
            db_path.to_str().expect("utf8 path"),
            "storage",
            "status",
            "--json",
        ])
        .output()
        .expect("run gantry storage status");
    assert!(
        status_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status: StorageStatus =
        serde_json::from_slice(&status_out.stdout).expect("parse StorageStatus JSON");
    assert_eq!(status.journal_mode, "wal");
    assert!(status.foreign_keys_enabled);
    assert!(status.quick_check_ok);
    assert_eq!(status.canonical_tables_present, 20);
    assert!(status.missing_tables.is_empty());
    assert_eq!(status.applied_migrations.len(), 4);
}

#[test]
fn cli_end_to_end_project_harness_change_approval_apply_and_rollback() {
    let bin = env!("CARGO_BIN_EXE_gantry");
    let db_dir = TempDir::new().expect("db dir");
    let proj_dir = TempDir::new().expect("proj dir");
    let db_str = db_dir
        .path()
        .join("e2e.db")
        .to_str()
        .expect("utf8")
        .to_string();
    let proj_str = proj_dir.path().to_str().expect("utf8").to_string();

    fs::create_dir_all(proj_dir.path().join(".gantry/docs")).expect("mkdir");
    fs::write(
        proj_dir.path().join(".gantry/harness.toml"),
        "schema_version = 1\nid = \"cli-h\"\nname = \"CLI Harness\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
    )
    .expect("write manifest");

    let run_cli = |args: &[&str]| -> Vec<u8> {
        let mut full = vec!["--db", &db_str, "--json"];
        full.extend_from_slice(args);
        let out = Command::new(bin).args(&full).output().expect("exec cli");
        assert!(
            out.status.success(),
            "cmd {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    let proj: ProjectRecord = serde_json::from_slice(&run_cli(&[
        "project",
        "register",
        &proj_str,
        "--adapter",
        "rust-sqlite",
    ]))
    .expect("parse project");

    let scan: HarnessScanResult =
        serde_json::from_slice(&run_cli(&["project", "scan", proj.project_id.as_str()]))
            .expect("parse scan");
    assert_eq!(scan.artifact_count, 1);

    let chg: ChangeRequestSummary = serde_json::from_slice(&run_cli(&[
        "change",
        "create",
        proj.project_id.as_str(),
        "--prompt",
        "Add architecture doc",
    ]))
    .expect("parse change");

    let planned: ChangeRequestDetail = serde_json::from_slice(&run_cli(&[
        "change",
        "plan",
        chg.change_id.as_str(),
        "--path",
        ".gantry/docs/arch.md",
        "--op",
        "create",
        "--content",
        "# Arch\n",
        "--rationale",
        "Add doc",
    ]))
    .expect("parse plan");
    let plan_hash = planned.summary.plan_hash.expect("plan hash");

    let diff: ChangePlanDiff =
        serde_json::from_slice(&run_cli(&["change", "diff", chg.change_id.as_str()]))
            .expect("parse diff");
    assert_eq!(diff.files.len(), 1);

    let val: HarnessValidationResult =
        serde_json::from_slice(&run_cli(&["change", "validate", chg.change_id.as_str()]))
            .expect("parse val");
    assert_eq!(val.status, gantry_domain::ValidationStatus::Pass);

    let detail: ChangeRequestDetail =
        serde_json::from_slice(&run_cli(&["change", "show", chg.change_id.as_str()]))
            .expect("parse show");
    let apr_id = detail.approvals[0].approval_id.as_str().to_string();

    let apr: ApprovalRequestRecord = serde_json::from_slice(&run_cli(&[
        "approval",
        "grant",
        &apr_id,
        "--bound-hash",
        &plan_hash,
        "--rationale",
        "Looks good",
    ]))
    .expect("parse approval");
    assert_eq!(apr.status, gantry_domain::ApprovalRequestStatus::Approved);

    let applied: ApplyStatusSummary =
        serde_json::from_slice(&run_cli(&["change", "apply", chg.change_id.as_str()]))
            .expect("parse apply");
    assert_eq!(applied.status, gantry_domain::ChangeRequestStatus::Applied);
    assert!(proj_dir.path().join(".gantry/docs/arch.md").exists());

    let rb: ChangeRequestDetail = serde_json::from_slice(&run_cli(&[
        "change",
        "rollback",
        chg.change_id.as_str(),
        "--rationale",
        "Undo",
    ]))
    .expect("parse rollback");
    assert_eq!(rb.summary.origin, gantry_domain::ChangeOrigin::Rollback);
}

#[test]
fn cli_mission_03_graph_tool_and_provider_end_to_end_smoke() {
    let bin = env!("CARGO_BIN_EXE_gantry");
    let db_dir = TempDir::new().expect("db dir");
    let proj_dir = TempDir::new().expect("proj dir");
    let db_str = db_dir
        .path()
        .join("m03_cli.db")
        .to_str()
        .expect("utf8")
        .to_string();
    let proj_str = proj_dir.path().to_str().expect("utf8").to_string();

    fs::create_dir_all(proj_dir.path().join(".gantry/graphs")).expect("mkdir");
    fs::write(
        proj_dir.path().join(".gantry/harness.toml"),
        "schema_version = 1\nid = \"cli-m03\"\nname = \"CLI M03\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
    )
    .expect("write manifest");

    let graph_json = r#"{
  "schema_version": 1,
  "graph_id": "cli-smoke-graph",
  "name": "CLI Smoke Graph",
  "version": "1.0.0",
  "description": "Echo + Validator + ApprovalGate",
  "inputs": [{"name": "message", "value_type": "String", "required": true}],
  "outputs": [],
  "nodes": [
    {
      "node_id": "echo",
      "display_name": "Echo",
      "node_type": "ToolNode",
      "config": {
        "kind": "Tool",
        "tool_id": "gantry.echo",
        "tool_version": "1.0.0",
        "input_mapping": {"message": "$.inputs.message"}
      }
    },
    {
      "node_id": "gate",
      "display_name": "Gate",
      "node_type": "ApprovalGateNode",
      "config": {
        "kind": "ApprovalGate",
        "approval_mode": "ExplicitGate",
        "scope_summary": "Approve CLI continuation"
      }
    },
    {
      "node_id": "validate",
      "display_name": "Validate",
      "node_type": "ValidatorNode",
      "config": {
        "kind": "Validator",
        "validator_id": "schema_check",
        "include_harness_files": false
      }
    }
  ],
  "edges": [
    {"edge_id": "e1", "from_node": "echo", "from_port": "out", "to_node": "gate", "to_port": "in", "kind": {"kind": "Control"}},
    {"edge_id": "e2", "from_node": "gate", "from_port": "out", "to_node": "validate", "to_port": "in", "kind": {"kind": "Control"}}
  ]
}"#;
    fs::write(
        proj_dir.path().join(".gantry/graphs/smoke.json"),
        graph_json,
    )
    .expect("write graph");

    let run_cli = |args: &[&str]| -> Vec<u8> {
        let mut full = vec!["--db", &db_str, "--json"];
        full.extend_from_slice(args);
        let out = Command::new(bin).args(&full).output().expect("exec cli");
        assert!(
            out.status.success(),
            "cmd {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    let proj: ProjectRecord = serde_json::from_slice(&run_cli(&[
        "project",
        "register",
        &proj_str,
        "--adapter",
        "rust-sqlite",
    ]))
    .expect("register");

    // Tool & Provider CLI inspection
    let tools: Vec<ToolRecord> =
        serde_json::from_slice(&run_cli(&["tool", "list"])).expect("tool list");
    assert!(tools.iter().any(|t| t.tool_id == "gantry.echo"));

    let providers: Vec<ProviderProfileRecord> =
        serde_json::from_slice(&run_cli(&["provider", "list"])).expect("provider list");
    assert!(providers.iter().any(|p| p.profile_id == "mock-default"));

    let pval: ProviderValidationResult =
        serde_json::from_slice(&run_cli(&["provider", "validate", "mock-default"]))
            .expect("provider validate");
    assert!(pval.valid);

    // Graph validate -> run (pauses at gate) -> grant -> resume -> trace
    let gval: GraphValidationResult = serde_json::from_slice(&run_cli(&[
        "graph",
        "validate",
        proj.project_id.as_str(),
        "--path",
        ".gantry/graphs/smoke.json",
    ]))
    .expect("graph validate");
    assert_eq!(gval.status, gantry_domain::ValidationStatus::Pass);

    let paused: GraphRunDetail = serde_json::from_slice(&run_cli(&[
        "graph",
        "run",
        proj.project_id.as_str(),
        "--path",
        ".gantry/graphs/smoke.json",
        "--inputs",
        r#"{"message":"hi-cli"}"#,
    ]))
    .expect("graph run");
    assert_eq!(
        paused.run.status,
        gantry_domain::GraphRunStatus::WaitingApproval
    );
    let apr = &paused.approvals[0];

    let _granted: ApprovalRequestRecord = serde_json::from_slice(&run_cli(&[
        "approval",
        "grant",
        apr.approval_id.as_str(),
        "--bound-hash",
        &apr.bound_hash,
        "--rationale",
        "CLI approved",
    ]))
    .expect("grant approval");

    let resumed: GraphRunDetail =
        serde_json::from_slice(&run_cli(&["graph", "resume", paused.run.run_id.as_str()]))
            .expect("resume run");
    assert_eq!(resumed.run.status, gantry_domain::GraphRunStatus::Succeeded);

    let trace: GraphRunDetail =
        serde_json::from_slice(&run_cli(&["graph", "trace", paused.run.run_id.as_str()]))
            .expect("trace");
    assert_eq!(trace.node_executions.len(), 3);
    assert_eq!(trace.tool_invocations.len(), 1);
}

#[test]
fn cli_mission_04_engineering_loop_end_to_end_smoke() {
    let bin = env!("CARGO_BIN_EXE_gantry");
    let db_dir = TempDir::new().expect("db dir");
    let proj_dir = TempDir::new().expect("proj dir");
    let db_str = db_dir
        .path()
        .join("m04_cli.db")
        .to_str()
        .expect("utf8")
        .to_string();
    let proj_str = proj_dir.path().to_str().expect("utf8").to_string();

    fs::create_dir_all(proj_dir.path().join(".gantry/graphs")).expect("mkdir");
    fs::write(
        proj_dir.path().join(".gantry/harness.toml"),
        "schema_version = 1\nid = \"cli-m04\"\nname = \"CLI M04\"\nversion = \"1.0.0\"\nadapter_profile = \"rust-sqlite\"\n",
    )
    .expect("write manifest");

    let graph_json = r#"{
  "schema_version": 1,
  "graph_id": "cli-m04-task-graph",
  "name": "CLI M04 Task Graph",
  "version": "1.0.0",
  "description": "Echo for Loop task",
  "inputs": [],
  "outputs": [],
  "nodes": [
    {
      "node_id": "echo",
      "display_name": "Echo",
      "node_type": "ToolNode",
      "config": {
        "kind": "Tool",
        "tool_id": "gantry.echo",
        "tool_version": "1.0.0",
        "static_args": {"message": "hello-loop"}
      }
    }
  ],
  "edges": []
}"#;
    fs::write(proj_dir.path().join(".gantry/graphs/task.json"), graph_json)
        .expect("write task graph");

    let run_cli = |args: &[&str]| -> Vec<u8> {
        let mut full = vec!["--db", &db_str, "--json"];
        full.extend_from_slice(args);
        let out = Command::new(bin).args(&full).output().expect("exec cli");
        assert!(
            out.status.success(),
            "cmd {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };

    let proj: ProjectRecord = serde_json::from_slice(&run_cli(&[
        "project",
        "register",
        &proj_str,
        "--adapter",
        "rust-sqlite",
    ]))
    .expect("register");
    let _scan: HarnessScanResult =
        serde_json::from_slice(&run_cli(&["project", "scan", proj.project_id.as_str()]))
            .expect("scan");

    let mission: MissionSummary = serde_json::from_slice(&run_cli(&[
        "mission",
        "create",
        proj.project_id.as_str(),
        "--title",
        "CLI Loop Mission",
        "--goal",
        "Verify CLI orchestration",
        "--retry-budget",
        "1",
    ]))
    .expect("mission create");

    let task: TaskRecord = serde_json::from_slice(&run_cli(&[
        "task",
        "create",
        mission.mission_id.as_str(),
        "--title",
        "Task 1",
    ]))
    .expect("task create");
    let _bound: TaskRecord = serde_json::from_slice(&run_cli(&[
        "task",
        "bind-graph",
        task.task_id.as_str(),
        "--expected-version",
        &task.version.to_string(),
        "--graph",
        ".gantry/graphs/task.json",
    ]))
    .expect("task bind-graph");

    let plan_val: MissionPlanValidationResult = serde_json::from_slice(&run_cli(&[
        "mission",
        "validate",
        mission.mission_id.as_str(),
    ]))
    .expect("mission validate");
    assert_eq!(plan_val.status, gantry_domain::ValidationStatus::Pass);

    let detail: MissionDetail = serde_json::from_slice(&run_cli(&[
        "--idempotency-key",
        "cli_m04_start",
        "mission",
        "start",
        mission.mission_id.as_str(),
    ]))
    .expect("mission start");
    assert_eq!(
        detail.mission.status,
        gantry_domain::MissionStatus::Completed
    );

    let _loop_st: LoopStatusSummary =
        serde_json::from_slice(&run_cli(&["loop", "status", mission.mission_id.as_str()]))
            .expect("loop status");
    let evals: Vec<LoopEvaluationRecord> = serde_json::from_slice(&run_cli(&[
        "loop",
        "evaluations",
        mission.mission_id.as_str(),
    ]))
    .expect("loop evaluations");
    assert_eq!(evals.len(), 1);
    let attempts: Vec<TaskAttemptRecord> =
        serde_json::from_slice(&run_cli(&["task", "attempts", task.task_id.as_str()]))
            .expect("task attempts");
    assert_eq!(attempts.len(), 1);
    let rs: RetrySafetyInspection =
        serde_json::from_slice(&run_cli(&["loop", "retry-safety", task.task_id.as_str()]))
            .expect("retry safety");
    assert_eq!(rs.task_id, task.task_id);
}
