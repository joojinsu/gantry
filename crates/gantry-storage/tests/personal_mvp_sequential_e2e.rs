use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use gantry_adapters::{
    BuiltinToolExecutor, LocalFilesystemAdapter, LocalGitAdapter, LocalProcessExecutor,
    MockAgentProvider,
};
use gantry_app::{
    AppError, ApproveSourceOperationInput, CreateMissionInput, CreateTaskInput,
    ExecuteApprovedGitCommitInput, GitStageFilesInput, MissionExecutionPolicy, PlatformApi,
    PlatformApp, RegisterProjectRequest, RequestContext, RequestGitCommitApprovalInput,
    RequestTaskRetryInput, RunProcessRequest, StartAsyncJobInput, StoragePort,
    UpdateProjectExecutionConfigInput,
};
use gantry_domain::{
    ApprovalRequestStatus, HarnessOnboardingAction, MissionStatus, PlanOrigin, ProjectId,
    SequentialTaskRunStatus, SourceApprovalKind, TaskStatus, ValidationStatus,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};
use serde_json::json;
use tempfile::TempDir;

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn build_mvp_app(db_path: &Path) -> (Arc<SqliteStorage>, PlatformApp) {
    let storage =
        Arc::new(SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path)).expect("db"));
    let app = PlatformApp::with_runtime(
        Arc::clone(&storage) as Arc<dyn StoragePort>,
        Arc::new(LocalFilesystemAdapter::new()),
        Arc::new(BuiltinToolExecutor::new()),
        Arc::new(MockAgentProvider::new()),
    )
    .with_mvp_adapters(
        Arc::new(LocalProcessExecutor::new()),
        Arc::new(LocalGitAdapter::new()),
    );
    app.seed_builtin_catalog(
        &BuiltinToolExecutor::builtin_tool_definitions(),
        &MockAgentProvider::default_provider_profiles(),
    )
    .expect("seed");
    (storage, app)
}

#[test]
fn onboarding_new_and_existing_harness_plus_pre_onboarding_mission_block() {
    let dir = TempDir::new().expect("temp");
    let db_path = dir.path().join("mvp_onboard.db");
    let (_storage, app) = build_mvp_app(&db_path);
    let ctx = RequestContext::for_cli("cli-test");

    // 1. Brand-new ordinary Git repo with NO `.gantry/` directory
    let fresh_repo = dir.path().join("fresh_repo");
    fs::create_dir_all(&fresh_repo).expect("mkdir fresh");
    run_git(&fresh_repo, &["init"]);
    run_git(&fresh_repo, &["config", "user.email", "u@example.com"]);
    run_git(&fresh_repo, &["config", "user.name", "User"]);
    fs::write(fresh_repo.join("README.md"), "# Fresh\n").expect("write");
    run_git(&fresh_repo, &["add", "README.md"]);
    run_git(&fresh_repo, &["commit", "-m", "init"]);

    let proj = app
        .register_project(
            &ctx,
            RegisterProjectRequest {
                name: "Fresh Repo".into(),
                root_path: fresh_repo.to_str().unwrap().into(),
                adapter_profile: "generic".into(),
                description: "No pre-existing harness".into(),
            },
        )
        .expect("register plain repo");

    // Cannot create Mission before onboarding creates authoritative baseline snapshot
    let pre_err = app
        .create_mission(
            &ctx,
            CreateMissionInput {
                project_id: proj.project_id.clone(),
                snapshot_id: None,
                title: "Too Early".into(),
                goal: "Should require onboarding".into(),
                retry_budget: 1,
                default_validator_id: "harness_bundle".into(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect_err("mission before onboarding must fail");
    assert!(
        matches!(
            pre_err,
            AppError::PolicyViolation { ref rule, .. } if rule == "PROJECT_NOT_ONBOARDED"
        ) && pre_err.to_string().contains("HARNESS_ONBOARDING_REQUIRED"),
        "unexpected pre-onboarding error: {pre_err:?}"
    );

    // Onboard creates `.gantry/*`, scans & validates, creates snapshot
    let report = app
        .onboard_project_harness(&ctx, &proj.project_id)
        .expect("onboard fresh repo");
    assert_eq!(report.action, HarnessOnboardingAction::InitializedNew);
    assert!(fresh_repo.join(".gantry/harness.toml").exists());
    assert!(report.baseline_snapshot_id.is_some());
    assert!(report.git_repo.is_git_repo);
    assert_ne!(report.validation.status, ValidationStatus::Fail);

    // 2. Existing `.gantry/` repository is adopted NON-DESTRUCTIVELY
    let existing_repo = dir.path().join("existing_repo");
    fs::create_dir_all(existing_repo.join(".gantry")).expect("mkdir existing");
    let custom_manifest = "schema_version = 1\nid = \"custom-keep\"\nname = \"Custom Keep\"\nversion = \"2.3.4\"\nadapter_profile = \"rust-sqlite\"\n";
    fs::write(existing_repo.join(".gantry/harness.toml"), custom_manifest).expect("write manifest");

    let proj2 = app
        .register_project(
            &ctx,
            RegisterProjectRequest {
                name: "Existing Repo".into(),
                root_path: existing_repo.to_str().unwrap().into(),
                adapter_profile: "rust-sqlite".into(),
                description: "".into(),
            },
        )
        .expect("register existing repo");
    let adopt_rep = app
        .onboard_project_harness(&ctx, &proj2.project_id)
        .expect("adopt existing harness");
    assert_eq!(adopt_rep.action, HarnessOnboardingAction::AdoptedExisting);
    assert!(adopt_rep.created_files.is_empty());
    assert_eq!(
        fs::read_to_string(existing_repo.join(".gantry/harness.toml")).unwrap(),
        custom_manifest
    );
    assert!(adopt_rep.baseline_snapshot_id.is_some());
}

#[test]
fn graph_free_sequential_loop_approvals_agent_test_git_commit_drift_and_recovery() {
    let dir = TempDir::new().expect("temp");
    let db_path = dir.path().join("mvp_seq_e2e.db");
    let (storage, app) = build_mvp_app(&db_path);
    let cli_ctx = RequestContext::for_cli("cli-op");
    let gui_ctx = RequestContext::for_gui("gui-op");
    let sys_ctx = RequestContext::for_system_recovery("auto-agent");

    let repo = dir.path().join("seq_repo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    run_git(&repo, &["init"]);
    run_git(&repo, &["config", "user.email", "dev@example.com"]);
    run_git(&repo, &["config", "user.name", "Dev"]);
    fs::write(repo.join("src/app.txt"), "v0\n").expect("write app");
    run_git(&repo, &["add", "src/app.txt"]);
    run_git(&repo, &["commit", "-m", "initial commit"]);

    let proj = app
        .register_project(
            &cli_ctx,
            RegisterProjectRequest {
                name: "Sequential Repo".into(),
                root_path: repo.to_str().unwrap().into(),
                adapter_profile: "generic".into(),
                description: "E2E sequential".into(),
            },
        )
        .expect("register");
    let sel = app
        .select_active_project(&cli_ctx, &proj.project_id)
        .expect("select active");
    assert!(sel.is_active_selected);
    assert!(!sel.push_enabled);

    let onboard = app
        .onboard_project_harness(&cli_ctx, &proj.project_id)
        .expect("onboard");
    assert!(onboard.baseline_snapshot_id.is_some());

    // Configure real Agent CLI & real Test runner (using OS shell directly via executable + args)
    let (shell_exe, agent_args, test_args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/C".to_string(),
                "echo task_applied>> src\\app.txt & exit 0".to_string(),
            ],
            vec![
                "/C".to_string(),
                "findstr task_applied src\\app.txt >nul".to_string(),
            ],
        )
    } else {
        (
            "sh".to_string(),
            vec![
                "-c".to_string(),
                "echo task_applied >> src/app.txt".to_string(),
            ],
            vec![
                "-c".to_string(),
                "grep -q task_applied src/app.txt".to_string(),
            ],
        )
    };
    app.update_project_execution_config(
        &cli_ctx,
        UpdateProjectExecutionConfigInput {
            project_id: proj.project_id.clone(),
            agent_executable: Some(shell_exe.clone()),
            agent_args: Some(agent_args),
            agent_timeout_secs: Some(30),
            test_executable: Some(shell_exe),
            test_args: Some(test_args),
            test_timeout_secs: Some(30),
            allow_self_approval: Some(false),
        },
    )
    .expect("update exec config");

    // Push is explicitly disabled
    let push_err = app
        .start_async_job(
            &cli_ctx,
            StartAsyncJobInput {
                project_id: Some(proj.project_id.clone()),
                mission_id: None,
                task_id: None,
                operation: "git_push".to_string(),
                params_json: json!({}),
            },
        )
        .expect_err("push must be disabled");
    assert!(matches!(
        push_err,
        AppError::PolicyViolation { ref rule, .. } if rule == "GIT_PUSH_DISABLED"
    ));

    // Create Mission WITHOUT Graph binding & WITHOUT passing snapshot_id manually
    let mission = app
        .create_mission(
            &cli_ctx,
            CreateMissionInput {
                project_id: proj.project_id.clone(),
                snapshot_id: None,
                title: "Two Task Sequential Mission".into(),
                goal: "Run two sequential tasks without GraphRun".into(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".into(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create mission");

    let task1 = app
        .create_task(
            &cli_ctx,
            CreateTaskInput {
                mission_id: mission.mission_id.clone(),
                seq_no: Some(1),
                title: "Seq Task 1".into(),
                acceptance_criteria: "appends line and test passes".into(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: None,
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("task 1");
    let task2 = app
        .create_task(
            &cli_ctx,
            CreateTaskInput {
                mission_id: mission.mission_id.clone(),
                seq_no: Some(2),
                title: "Seq Task 2".into(),
                acceptance_criteria: "runs after task 1".into(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: None,
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("task 2");
    assert_eq!(task1.graph_path, None);
    assert_eq!(task2.graph_path, None);

    let plan_val = app
        .validate_mission_plan(&cli_ctx, &mission.mission_id)
        .expect("validate Graph-free plan");
    assert_eq!(plan_val.status, ValidationStatus::Pass);

    // Start Mission -> stops at Task 1 WaitingApproval without creating any GraphRun!
    let d1 = app
        .start_mission(&cli_ctx, &mission.mission_id)
        .expect("start sequential mission");
    assert_eq!(d1.mission.status, MissionStatus::Blocked);
    assert!(
        d1.graph_runs.is_empty(),
        "Graph-free loop must not create GraphRun"
    );

    let approvals = app
        .list_source_approvals(&cli_ctx, Some(&proj.project_id), Some(&mission.mission_id))
        .expect("list approvals");
    assert_eq!(approvals.len(), 1);
    let sap1 = &approvals[0];
    assert_eq!(sap1.approval_kind, SourceApprovalKind::TaskExecution);
    assert_eq!(sap1.status, ApprovalRequestStatus::Pending);

    // Anti-self-approval / automated approval rejected
    let auto_err = app
        .approve_source_operation(
            &sys_ctx,
            ApproveSourceOperationInput {
                approval_id: sap1.approval_id.clone(),
                expected_digest: sap1.diff_or_op_digest.clone(),
                rationale: "auto".into(),
            },
        )
        .expect_err("system actor must not approve");
    assert!(matches!(
        auto_err,
        AppError::PolicyViolation { ref rule, .. } if rule == "SELF_OR_SYSTEM_APPROVAL_FORBIDDEN"
    ));

    // Digest mismatch rejected
    let mismatch_err = app
        .approve_source_operation(
            &gui_ctx,
            ApproveSourceOperationInput {
                approval_id: sap1.approval_id.clone(),
                expected_digest: "sha256:wrong".into(),
                rationale: "bad hash".into(),
            },
        )
        .expect_err("wrong digest must fail");
    assert!(matches!(mismatch_err, AppError::Conflict { .. }));

    // Approve Task 1 & Resume Mission -> executes Task 1 Agent + Harness + Test, then blocks awaiting Task 2 approval
    app.approve_source_operation(
        &gui_ctx,
        ApproveSourceOperationInput {
            approval_id: sap1.approval_id.clone(),
            expected_digest: sap1.diff_or_op_digest.clone(),
            rationale: "Human approved task 1".into(),
        },
    )
    .expect("approve task 1");

    let d2 = app
        .resume_mission(&cli_ctx, &mission.mission_id)
        .expect("resume mission after task 1 approval");
    assert_eq!(d2.mission.status, MissionStatus::Blocked);
    let t1_done = d2
        .tasks
        .iter()
        .find(|t| t.task_id == task1.task_id)
        .unwrap();
    assert_eq!(t1_done.status, TaskStatus::Completed);
    assert!(d2.graph_runs.is_empty());

    // Approve Task 2 & Resume -> Mission completes!
    let approvals2 = app
        .list_source_approvals(&cli_ctx, Some(&proj.project_id), Some(&mission.mission_id))
        .expect("list approvals 2");
    let sap2 = approvals2
        .iter()
        .find(|a| a.task_id.as_ref() == Some(&task2.task_id))
        .expect("task 2 approval");
    app.approve_source_operation(
        &gui_ctx,
        ApproveSourceOperationInput {
            approval_id: sap2.approval_id.clone(),
            expected_digest: sap2.diff_or_op_digest.clone(),
            rationale: "Human approved task 2".into(),
        },
    )
    .expect("approve task 2");

    let d3 = app
        .resume_mission(&cli_ctx, &mission.mission_id)
        .expect("resume mission to completion");
    assert_eq!(d3.mission.status, MissionStatus::Completed);
    assert!(d3.tasks.iter().all(|t| t.status == TaskStatus::Completed));

    let procs = app
        .list_process_executions(
            &cli_ctx,
            Some(&proj.project_id),
            Some(&mission.mission_id),
            None,
        )
        .expect("list process executions");
    assert_eq!(procs.len(), 4); // 2 tasks * (Agent + Test)

    // Stage explicitly & test commit approval drift invalidation
    let (gstatus, _gdiff) = app
        .git_stage_files(
            &cli_ctx,
            GitStageFilesInput {
                project_id: proj.project_id.clone(),
                files: vec!["src/app.txt".into()],
            },
        )
        .expect("stage src/app.txt");
    assert!(gstatus
        .entries
        .iter()
        .any(|e| e.path == "src/app.txt" && e.staged));

    let commit_ap = app
        .request_git_commit_approval(
            &cli_ctx,
            RequestGitCommitApprovalInput {
                project_id: proj.project_id.clone(),
                mission_id: Some(mission.mission_id.clone()),
                task_id: Some(task2.task_id.clone()),
                exec_id: None,
                selected_files: vec!["src/app.txt".into()],
                commit_message: "feat: sequential changes".into(),
            },
        )
        .expect("request commit approval");
    app.approve_source_operation(
        &gui_ctx,
        ApproveSourceOperationInput {
            approval_id: commit_ap.approval_id.clone(),
            expected_digest: commit_ap.diff_or_op_digest.clone(),
            rationale: "Diff reviewed".into(),
        },
    )
    .expect("approve commit");

    // Mutate file & restage -> staged diff digest drifts -> commit MUST fail closed!
    fs::write(repo.join("src/app.txt"), "v0\ntask_applied\ndrift_edit\n").expect("drift edit");
    let _ = app
        .git_stage_files(
            &cli_ctx,
            GitStageFilesInput {
                project_id: proj.project_id.clone(),
                files: vec!["src/app.txt".into()],
            },
        )
        .expect("restage drifted");
    let drift_err = app
        .execute_approved_git_commit(
            &cli_ctx,
            ExecuteApprovedGitCommitInput {
                project_id: proj.project_id.clone(),
                approval_id: commit_ap.approval_id.clone(),
                commit_message: "feat: sequential changes".into(),
            },
        )
        .expect_err("drifted staged diff must invalidate commit approval");
    assert!(matches!(
        drift_err,
        AppError::Conflict { ref kind, .. } if kind == "STAGED_DIFF_DRIFT_DETECTED"
    ));

    // Re-request fresh commit approval over current staged diff & execute commit
    let commit_ap2 = app
        .request_git_commit_approval(
            &cli_ctx,
            RequestGitCommitApprovalInput {
                project_id: proj.project_id.clone(),
                mission_id: Some(mission.mission_id.clone()),
                task_id: Some(task2.task_id.clone()),
                exec_id: None,
                selected_files: vec!["src/app.txt".into()],
                commit_message: "feat: sequential changes".into(),
            },
        )
        .expect("fresh commit approval");
    app.approve_source_operation(
        &gui_ctx,
        ApproveSourceOperationInput {
            approval_id: commit_ap2.approval_id.clone(),
            expected_digest: commit_ap2.diff_or_op_digest.clone(),
            rationale: "Fresh diff approved".into(),
        },
    )
    .expect("approve fresh commit");
    let commit_rec = app
        .execute_approved_git_commit(
            &cli_ctx,
            ExecuteApprovedGitCommitInput {
                project_id: proj.project_id.clone(),
                approval_id: commit_ap2.approval_id,
                commit_message: "feat: sequential changes".into(),
            },
        )
        .expect("execute approved local commit");
    assert!(!commit_rec.commit_sha.is_empty());
    assert_eq!(
        app.list_git_commits(&cli_ctx, &proj.project_id)
            .unwrap()
            .len(),
        1
    );

    // Retry & Cancel flow on a failing sequential task
    let (fail_exe, fail_agent) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec!["/C".to_string(), "exit 3".to_string()],
        )
    } else {
        (
            "sh".to_string(),
            vec!["-c".to_string(), "exit 3".to_string()],
        )
    };
    app.update_project_execution_config(
        &cli_ctx,
        UpdateProjectExecutionConfigInput {
            project_id: proj.project_id.clone(),
            agent_executable: Some(fail_exe),
            agent_args: Some(fail_agent),
            agent_timeout_secs: Some(30),
            test_executable: None,
            test_args: None,
            test_timeout_secs: None,
            allow_self_approval: None,
        },
    )
    .expect("set failing agent");

    let m_fail = app
        .create_mission(
            &cli_ctx,
            CreateMissionInput {
                project_id: proj.project_id.clone(),
                snapshot_id: None,
                title: "Retryable Seq Mission".into(),
                goal: "Test retry safety and cancel".into(),
                retry_budget: 2,
                default_validator_id: "harness_bundle".into(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create fail mission");
    let t_fail = app
        .create_task(
            &cli_ctx,
            CreateTaskInput {
                mission_id: m_fail.mission_id.clone(),
                seq_no: Some(1),
                title: "Failing Task".into(),
                acceptance_criteria: "fails cleanly".into(),
                max_attempts: 2,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: None,
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .expect("create fail task");
    let _ = app
        .start_mission(&cli_ctx, &m_fail.mission_id)
        .expect("start fail mission");
    let ap_fail = app
        .list_source_approvals(&cli_ctx, Some(&proj.project_id), Some(&m_fail.mission_id))
        .unwrap();
    app.approve_source_operation(
        &gui_ctx,
        ApproveSourceOperationInput {
            approval_id: ap_fail[0].approval_id.clone(),
            expected_digest: ap_fail[0].diff_or_op_digest.clone(),
            rationale: "approve failing attempt".into(),
        },
    )
    .unwrap();
    let d_failed = app
        .resume_mission(&cli_ctx, &m_fail.mission_id)
        .expect("resume failing mission");
    assert_eq!(d_failed.mission.status, MissionStatus::Blocked);

    let rs = app
        .inspect_retry_safety(&cli_ctx, &t_fail.task_id)
        .expect("inspect retry safety");
    assert_eq!(
        rs.assessment.decision,
        gantry_loop::RetrySafetyDecision::SafeToRetry
    );
    let retried = app
        .request_task_retry(
            &cli_ctx,
            RequestTaskRetryInput {
                task_id: t_fail.task_id.clone(),
                rationale: "Retry sequential task".into(),
            },
        )
        .expect("retry sequential task");
    assert_eq!(retried.mission.status, MissionStatus::Blocked);

    let cancelled = app
        .cancel_mission(&cli_ctx, &m_fail.mission_id)
        .expect("cancel sequential mission");
    assert_eq!(cancelled.mission.status, MissionStatus::Cancelled);

    // Startup recovery marks inflight rows Interrupted while keeping completed history intact
    let now_ts = gantry_domain::UtcTimestamp::now().to_rfc3339_utc();
    let inflight_seq = gantry_domain::SequentialExecId::new();
    storage
        .insert_sequential_task_run(&gantry_app::NewSequentialTaskRunRow {
            exec_id: inflight_seq.clone(),
            mission_id: m_fail.mission_id.clone(),
            task_id: t_fail.task_id.clone(),
            project_id: proj.project_id.clone(),
            attempt_no: 99,
            status: SequentialTaskRunStatus::RunningAgent,
            base_git_head: "HEAD".into(),
            approval_id: None,
            started_at: now_ts.clone(),
        })
        .expect("insert inflight seq");
    let recovered_count = storage
        .mark_inflight_mvp_rows_interrupted(&now_ts)
        .expect("mark interrupted");
    assert!(recovered_count >= 1);
    let rec_seq = storage
        .get_sequential_task_run(&inflight_seq)
        .unwrap()
        .unwrap();
    assert_eq!(rec_seq.status, SequentialTaskRunStatus::NeedsIntervention);

    // Completed mission & commit history untouched
    assert_eq!(
        app.get_mission(&cli_ctx, &mission.mission_id)
            .unwrap()
            .mission
            .status,
        MissionStatus::Completed
    );
    let _ = ProjectId::parse(proj.project_id.as_str()).unwrap();
    let _ = RunProcessRequest {
        project_id: proj.project_id.clone(),
        mission_id: None,
        task_id: None,
        exec_id: None,
        job_id: None,
        approval_id: None,
        prompt_or_extra_args: vec![],
    };

    // Single-agent lock rejects concurrent second Agent execution with AGENT_ALREADY_ACTIVE
    let (sleep_exe, sleep_args) = if cfg!(windows) {
        (
            "powershell".to_string(),
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Start-Sleep -Seconds 2".to_string(),
            ],
        )
    } else {
        ("sleep".to_string(), vec!["2".to_string()])
    };
    app.update_project_execution_config(
        &cli_ctx,
        UpdateProjectExecutionConfigInput {
            project_id: proj.project_id.clone(),
            agent_executable: Some(sleep_exe),
            agent_args: Some(sleep_args),
            agent_timeout_secs: Some(15),
            test_executable: None,
            test_args: None,
            test_timeout_secs: None,
            allow_self_approval: None,
        },
    )
    .expect("set sleeping agent");

    let app_arc = Arc::new(app);
    let m_conc = app_arc
        .create_mission(
            &cli_ctx,
            CreateMissionInput {
                project_id: proj.project_id.clone(),
                snapshot_id: None,
                title: "Conc Check".into(),
                goal: "Single agent lock".into(),
                retry_budget: 0,
                default_validator_id: "harness_bundle".into(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .unwrap();
    let _ = app_arc
        .create_task(
            &cli_ctx,
            CreateTaskInput {
                mission_id: m_conc.mission_id.clone(),
                seq_no: Some(1),
                title: "Slow Agent".into(),
                acceptance_criteria: "".into(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: json!({}),
                graph_relative_path: None,
                graph_inputs: json!({}),
                granted_permissions: vec![],
            },
        )
        .unwrap();
    let _ = app_arc.start_mission(&cli_ctx, &m_conc.mission_id).unwrap();
    let sap_slow = app_arc
        .list_source_approvals(&cli_ctx, Some(&proj.project_id), Some(&m_conc.mission_id))
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    app_arc
        .approve_source_operation(
            &gui_ctx,
            ApproveSourceOperationInput {
                approval_id: sap_slow.approval_id.clone(),
                expected_digest: sap_slow.diff_or_op_digest.clone(),
                rationale: "ok".into(),
            },
        )
        .unwrap();

    let bg_app = Arc::clone(&app_arc);
    let bg_pid = proj.project_id.clone();
    let bg_ap_id = sap_slow.approval_id.clone();
    let bg_ctx = cli_ctx.clone();
    let handle = std::thread::spawn(move || {
        let _ = bg_app.run_agent_process(
            &bg_ctx,
            RunProcessRequest {
                project_id: bg_pid,
                mission_id: None,
                task_id: None,
                exec_id: None,
                job_id: None,
                approval_id: Some(bg_ap_id),
                prompt_or_extra_args: vec![],
            },
        );
    });
    std::thread::sleep(std::time::Duration::from_millis(350));
    let conc_err = app_arc
        .run_agent_process(
            &cli_ctx,
            RunProcessRequest {
                project_id: proj.project_id,
                mission_id: None,
                task_id: None,
                exec_id: None,
                job_id: None,
                approval_id: Some(sap_slow.approval_id),
                prompt_or_extra_args: vec![],
            },
        )
        .expect_err("second concurrent agent must fail with AGENT_ALREADY_ACTIVE");
    assert!(matches!(
        conc_err,
        AppError::Conflict { ref kind, .. } if kind == "AGENT_ALREADY_ACTIVE"
    ));
    let _ = handle.join();
}
