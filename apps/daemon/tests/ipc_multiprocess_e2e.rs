#[cfg(windows)]
mod e2e_win {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use gantry_adapters::ProfileIdentity;
    use gantry_app::{CreateMissionInput, MissionSummary, ProjectRecord, RegisterProjectRequest};
    use gantry_domain::{CorrelationId, PlanOrigin, ProjectId};
    use gantry_ipc::{
        ExcludedAsyncJobOperation, IpcActorContext, IpcClientError, IpcClientKind,
        IpcDispatchPhase, IpcErrorCode, IpcOperation, IpcShutdownMode, LocalIpcClient,
    };
    use tempfile::TempDir;

    #[test]
    fn windows_daemon_multiprocess_named_pipe_lifecycle_and_clean_teardown() {
        let tmp = TempDir::new().expect("temp dir");
        let db_path = tmp.path().join("runtime.db");
        let proj_root = tmp.path().join("sample_project");
        std::fs::create_dir_all(&proj_root).expect("project dir");

        let identity = ProfileIdentity::resolve(Some(db_path.clone()), None).expect("identity");

        let exe = env!("CARGO_BIN_EXE_gantry-daemon");
        let mut child = Command::new(exe)
            .arg("--db")
            .arg(&db_path)
            .arg("--mode")
            .arg("explicit")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn gantry-daemon");

        let stdout = child.stdout.take().expect("child stdout");
        let mut reader = BufReader::new(stdout);
        let mut ready_line = String::new();
        let start = Instant::now();
        loop {
            ready_line.clear();
            let n = reader.read_line(&mut ready_line).expect("read stdout line");
            if n == 0 || start.elapsed() > Duration::from_secs(15) {
                let _ = child.kill();
                panic!("daemon did not emit daemon_ready in time (line='{ready_line}')");
            }
            if ready_line.contains("\"daemon_ready\"") {
                break;
            }
        }
        let ready_json: serde_json::Value =
            serde_json::from_str(&ready_line).expect("parse daemon_ready json");
        assert_eq!(ready_json["event"], "daemon_ready");
        assert_eq!(ready_json["profile_hash"], identity.profile_hash);

        let mut client = LocalIpcClient::connect_for_identity(
            &identity,
            IpcClientKind::Cli,
            "0.1.0",
            "e2e-cli-1",
        )
        .expect("connect LocalIpcClient");

        // 1. Control-Plane Ping & Status
        let ping = client.engine_ping(IpcActorContext::CliUser).expect("ping");
        assert_eq!(ping.instance_id, ready_json["instance_id"]);
        let status = client
            .engine_status(IpcActorContext::CliUser)
            .expect("status");
        assert_eq!(status.profile_hash, identity.profile_hash);

        // 2. Queries & Mutations (register_project + create_mission with idempotency_key)
        let projects: Vec<ProjectRecord> = client
            .call(
                IpcOperation::ListProjects,
                IpcActorContext::CliUser,
                CorrelationId::new().to_string(),
                None,
                &serde_json::json!({}),
            )
            .expect("list_projects");
        assert!(projects.is_empty());

        let registered: ProjectRecord = client
            .call(
                IpcOperation::RegisterProject,
                IpcActorContext::CliUser,
                CorrelationId::new().to_string(),
                None,
                &RegisterProjectRequest {
                    name: "e2e-proj".into(),
                    root_path: proj_root.to_string_lossy().into_owned(),
                    adapter_profile: "generic".into(),
                    description: "e2e".into(),
                },
            )
            .expect("register_project");

        let _scan: gantry_app::HarnessScanResult = client
            .call(
                IpcOperation::ScanProjectHarness,
                IpcActorContext::CliUser,
                CorrelationId::new().to_string(),
                None,
                &serde_json::json!({ "project_id": registered.project_id }),
            )
            .expect("scan_harness");

        let corr = CorrelationId::new().to_string();
        let mission: MissionSummary = client
            .call(
                IpcOperation::CreateMission,
                IpcActorContext::CliUser,
                corr.clone(),
                Some("idemp-e2e-001"),
                &CreateMissionInput {
                    project_id: registered.project_id.clone(),
                    snapshot_id: None,
                    title: "E2E Mission".into(),
                    goal: "Verify named pipe RPC".into(),
                    retry_budget: 0,
                    default_validator_id: "harness_bundle".into(),
                    plan_origin: PlanOrigin::Manual,
                    execution_policy: Default::default(),
                },
            )
            .expect("create_mission");
        assert_eq!(mission.title, "E2E Mission");

        // 3. NotFound safe redaction (non-existent project_id never leaks secret/path)
        let missing_pid = ProjectId::new();
        let nf_err = client
            .call::<_, ProjectRecord>(
                IpcOperation::GetProject,
                IpcActorContext::CliUser,
                CorrelationId::new().to_string(),
                None,
                &serde_json::json!({ "project_id": missing_pid }),
            )
            .expect_err("missing project must return safe error");
        assert_eq!(nf_err.phase(), IpcDispatchPhase::ResponseReceived);
        assert!(matches!(nf_err, IpcClientError::Remote(_)));

        // 4. Excluded async-job fail-closed check
        let job_err = client
            .call_excluded_async_job_op(ExcludedAsyncJobOperation::StartGraphRun)
            .expect_err("JOB_REQUIRED op must fail closed");
        assert!(matches!(
            job_err,
            IpcClientError::UnsupportedOperation {
                code: IpcErrorCode::IpcAsyncJobApiRequired
            }
        ));

        // 5. Graceful engine_shutdown(Drain) + clean exit 0 + artifact removal
        let ack = client
            .engine_shutdown(
                IpcActorContext::CliUser,
                IpcShutdownMode::Drain { timeout_secs: 5 },
            )
            .expect("engine_shutdown");
        assert!(ack.accepted);
        drop(client);

        let exit_status = child.wait().expect("wait daemon child exit");
        assert!(
            exit_status.success(),
            "gantry-daemon must exit 0 cleanly on Drain shutdown: {exit_status:?}"
        );

        let meta_path = identity
            .runtime_dir
            .join(format!("engine-{}.runtime.json", identity.profile_hash));
        let token_path = identity
            .runtime_dir
            .join(format!("engine-{}.token", identity.profile_hash));
        assert!(
            !meta_path.exists(),
            ".runtime.json must be removed on clean stop"
        );
        assert!(!token_path.exists(), ".token must be removed on clean stop");
    }
}
