use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::Duration;
use gantry_adapters::{BuiltinToolExecutor, LocalFilesystemAdapter, MockAgentProvider};
use gantry_app::{
    AppError, AppResult, ClockPort, CreateMissionInput, DaemonBootContext, DaemonConfig,
    DaemonControlHandle, DaemonState, DaemonTransportHook, MissionExecutionPolicy,
    OsSingletonGuard, OsSingletonPort, OwnedDaemonSession, PlatformApi, PlatformApp,
    ProcessLiveness, ProfileIdentityRef, RegisterProjectRequest, RequestContext, ShutdownMode,
    SingletonAcquireOutcome, StoragePort, SINGLETON_LOCK_KEY,
};
use gantry_domain::{
    ApprovalMode, ChangeOperationKind, ChangeOrigin, ChangeRequestId, ChangeRequestStatus,
    GraphRunId, GraphRunStatus, MissionStatus, PlanOrigin, UtcTimestamp,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};
use rusqlite::{params, Connection};
use tempfile::TempDir;

// Test-only mocks strictly inside `tests/`.
struct FixedClock(UtcTimestamp);

impl ClockPort for FixedClock {
    fn now_utc(&self) -> UtcTimestamp {
        self.0
    }
}

struct StubOsPort(ProcessLiveness);

struct StubOsGuard(PathBuf);
impl OsSingletonGuard for StubOsGuard {
    fn profile_hash(&self) -> &str {
        "0011223344556677"
    }
    fn lock_file_path(&self) -> &std::path::Path {
        &self.0
    }
    fn release(self: Box<Self>) -> AppResult<()> {
        Ok(())
    }
}

impl OsSingletonPort for StubOsPort {
    fn acquire_profile_singleton(
        &self,
        identity: &ProfileIdentityRef,
        _instance_id: &str,
        _pid: u32,
    ) -> AppResult<SingletonAcquireOutcome> {
        Ok(SingletonAcquireOutcome::Acquired {
            guard: Box::new(StubOsGuard(identity.lock_file_path.clone())),
            prior_abandoned_crash: false,
        })
    }

    fn verify_process_liveness(
        &self,
        _pid: u32,
        _started_at_unix_ms: Option<i64>,
    ) -> ProcessLiveness {
        self.0
    }
}

struct GateTransport(std::sync::atomic::AtomicBool);

impl DaemonTransportHook for GateTransport {
    fn bind_endpoint(&self, _: &DaemonBootContext) -> AppResult<()> {
        Ok(())
    }
    fn start_serving(&self, _: Arc<dyn DaemonControlHandle>) -> AppResult<()> {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn begin_draining(&self) {}
    fn resume_ready(&self) {}
    fn stop_and_cleanup(&self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

fn identity_for(db_path: PathBuf) -> ProfileIdentityRef {
    ProfileIdentityRef {
        profile_hash: "0011223344556677".into(),
        canonical_db_path: db_path.clone(),
        runtime_dir: db_path.parent().unwrap().to_path_buf(),
        lock_file_path: db_path
            .parent()
            .unwrap()
            .join("engine-0011223344556677.lock"),
        mutex_name: "Local\\GantryEngine-0011223344556677".into(),
        pipe_name: "\\\\.\\pipe\\gantry-engine-0011223344556677".into(),
        db_path_sha256: "11".repeat(32),
    }
}

fn boot_with_sqlite(
    db_path: &std::path::Path,
    liveness: ProcessLiveness,
    now: UtcTimestamp,
) -> Result<(OwnedDaemonSession, SqliteStorage, Arc<PlatformApp>), gantry_app::daemon::BootFailure>
{
    let transport = Arc::new(GateTransport(std::sync::atomic::AtomicBool::new(false)));
    let st_slot: Arc<Mutex<Option<SqliteStorage>>> = Arc::new(Mutex::new(None));
    let app_slot: Arc<Mutex<Option<Arc<PlatformApp>>>> = Arc::new(Mutex::new(None));
    let st_slot_c = Arc::clone(&st_slot);
    let app_slot_c = Arc::clone(&app_slot);

    let res = OwnedDaemonSession::boot(
        DaemonConfig {
            heartbeat_interval_secs: 60,
            ..DaemonConfig::default()
        },
        identity_for(db_path.to_path_buf()),
        777,
        1_700_000_000_000,
        Arc::new(StubOsPort(liveness)),
        transport,
        Arc::new(FixedClock(now)),
        None,
        Box::new(move |id| {
            let st = SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(
                id.canonical_db_path.clone(),
            ))?;
            let app = Arc::new(PlatformApp::with_runtime(
                Arc::new(st.clone()),
                Arc::new(LocalFilesystemAdapter::new()),
                Arc::new(BuiltinToolExecutor::new()),
                Arc::new(MockAgentProvider::new()),
            ));
            *st_slot_c.lock().unwrap() = Some(st.clone());
            *app_slot_c.lock().unwrap() = Some(Arc::clone(&app));
            let st_f = st.clone();
            Ok((
                Arc::new(st),
                app,
                Box::new(move |owner_id, token| st_f.attach_singleton_fence(owner_id, token)),
            ))
        }),
    );

    res.map(|sess| {
        (
            sess,
            st_slot.lock().unwrap().take().unwrap(),
            app_slot.lock().unwrap().take().unwrap(),
        )
    })
}

#[test]
fn group_e03_corrupt_db_and_future_schema_rejected_before_migration() {
    let tmp = TempDir::new().expect("tempdir");

    // E03: Corrupt garbage bytes -> PRAGMA quick_check fails BEFORE migration/schema creation
    let corrupt_db = tmp.path().join("corrupt.db");
    let raw_bytes = b"not a valid sqlite database file at all - corrupt header";
    std::fs::write(&corrupt_db, raw_bytes).unwrap();
    let err =
        SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(corrupt_db.clone()))
            .unwrap_err();
    assert!(matches!(
        err,
        AppError::Storage { ref operation, .. }
            if operation == "STORAGE_CORRUPT_OR_UNAVAILABLE" || operation == "check_schema_migrations_exists"
    ));
    // File bytes unaltered
    assert_eq!(std::fs::read(&corrupt_db).unwrap(), raw_bytes);

    // Unsupported future migration version (> 4) -> FailedClosed
    let future_db = tmp.path().join("future.db");
    let _ = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(future_db.clone())).unwrap();
    {
        let conn = Connection::open(&future_db).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name, checksum_sha256, applied_at)
             VALUES (99, 'future_99', 'deadbeef', '2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
    }
    let fut_err =
        SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(future_db)).unwrap_err();
    assert!(matches!(
        fut_err,
        AppError::Storage { ref operation, .. } if operation == "UNSUPPORTED_SCHEMA_VERSION"
    ));
}

#[test]
fn group_f_option_2a_unexpired_non_singleton_fails_closed_and_expired_recovers() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("recovery.db");
    let st_seed =
        SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path.clone())).unwrap();
    let app_seed = PlatformApp::with_runtime(
        Arc::new(st_seed.clone()),
        Arc::new(LocalFilesystemAdapter::new()),
        Arc::new(BuiltinToolExecutor::new()),
        Arc::new(MockAgentProvider::new()),
    );
    app_seed
        .seed_builtin_catalog(
            &BuiltinToolExecutor::builtin_tool_definitions(),
            &MockAgentProvider::default_provider_profiles(),
        )
        .unwrap();

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(proj_dir.join(".gantry")).unwrap();
    std::fs::write(
        proj_dir.join(".gantry").join("manifest.toml"),
        "schema_version = \"1\"\n[project]\nname = \"rec\"\nadapter_profile = \"generic\"\n",
    )
    .unwrap();
    let ctx = RequestContext::for_cli("seed");
    let proj = app_seed
        .register_project(
            &ctx,
            RegisterProjectRequest {
                root_path: proj_dir.to_string_lossy().into(),
                name: "rec".into(),
                adapter_profile: "generic".into(),
                description: String::new(),
            },
        )
        .unwrap();
    app_seed
        .scan_project_harness(&ctx, &proj.project_id)
        .unwrap();

    // Seed dead singleton owner (token 1) + unexpired non-singleton lock `run:run_unexpired`
    let now = UtcTimestamp::now();
    let future_exp =
        UtcTimestamp::from_datetime(now.as_datetime() + Duration::seconds(90)).to_rfc3339_utc();
    let past_exp =
        UtcTimestamp::from_datetime(now.as_datetime() - Duration::seconds(10)).to_rfc3339_utc();
    {
        let conn = st_seed.open_connection().unwrap();
        conn.execute(
            "INSERT INTO execution_locks (resource_key, project_id, owner_id, fencing_token, heartbeat_at, expires_at, acquired_at)
             VALUES (?1, NULL, 'daemon:old:pid:1111:ts:100', 1, ?2, ?3, ?2)",
            params![SINGLETON_LOCK_KEY, now.to_rfc3339_utc(), future_exp],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO execution_locks (resource_key, project_id, owner_id, fencing_token, heartbeat_at, expires_at, acquired_at)
             VALUES ('run:run_unexpired', ?1, 'worker:cli:corr1', 1, ?2, ?3, ?2)",
            params![proj.project_id.as_str(), now.to_rfc3339_utc(), future_exp],
        )
        .unwrap();
    }

    // F02/Option 2-A: Even though singleton owner is Dead, unexpired non-singleton lock MUST fail closed (NOT auto-expire!)
    let fail = boot_with_sqlite(&db_path, ProcessLiveness::Dead, now)
        .err()
        .expect("unexpired non-singleton lock must FailClosed under Option 2-A");
    assert_eq!(fail.state, DaemonState::FailedClosed);
    assert!(matches!(
        fail.error,
        AppError::Conflict { ref kind, .. } if kind == "NON_SINGLETON_LOCK_UNEXPIRED"
    ));
    // Non-singleton lock row MUST remain untouched (no deletion / no forced expiry)
    assert!(st_seed
        .get_execution_lock_info("run:run_unexpired")
        .unwrap()
        .is_some());

    // Now simulate the non-singleton lock having naturally expired (`exp < now`), plus a WaitingApproval run,
    // Paused mission, and an Interrupted NeedsIntervention run
    {
        let conn = st_seed.open_connection().unwrap();
        conn.execute(
            "UPDATE execution_locks SET expires_at = ?1 WHERE resource_key = 'run:run_unexpired'",
            params![past_exp],
        )
        .unwrap();
        conn.execute(
            "UPDATE execution_locks SET owner_id = 'released:daemon:old:pid:1111:ts:100', expires_at = '1970-01-01T00:00:00Z'
             WHERE resource_key = ?1",
            params![SINGLETON_LOCK_KEY],
        )
        .unwrap();
    }
    for (rid, st_name) in [
        ("run_wait", "WaitingApproval"),
        ("run_int", "NeedsIntervention"),
    ] {
        st_seed
            .insert_graph_run(&gantry_app::NewGraphRunRow {
                run_id: GraphRunId::parse(rid).unwrap(),
                project_id: proj.project_id.clone(),
                task_id: None,
                graph_id: "g".into(),
                graph_version: "1".into(),
                definition_digest: "d".into(),
                source_path: None,
                compiler_version: "1".into(),
                compiled_plan_hash: "h".into(),
                definition_json: "{}".into(),
                pinned_tools_json: "[]".into(),
                pinned_providers_json: "[]".into(),
                inputs_json: "{}".into(),
                inputs_digest: "i".into(),
                budget_json: "{}".into(),
                correlation_id: format!("c_{rid}"),
                now_utc: now.to_rfc3339_utc(),
            })
            .unwrap();
        let conn = st_seed.open_connection().unwrap();
        conn.execute(
            "UPDATE graph_runs SET status = ?2 WHERE run_id = ?1",
            params![rid, st_name],
        )
        .unwrap();
    }

    // Also create a Paused mission via PlatformApp
    let msn = app_seed
        .create_mission(
            &ctx,
            CreateMissionInput {
                project_id: proj.project_id.clone(),
                snapshot_id: None,
                title: "paused_m".into(),
                goal: "g".into(),
                retry_budget: 1,
                default_validator_id: "harness_default".into(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .unwrap();
    {
        let conn = st_seed.open_connection().unwrap();
        conn.execute(
            "UPDATE missions SET status = 'Paused' WHERE mission_id = ?1",
            params![msn.mission_id.as_str()],
        )
        .unwrap();
    }

    // Boot succeeds after non-singleton lock expired and preserves WaitingApproval, NeedsIntervention, Paused!
    let (mut sess, st_running, app_running) =
        boot_with_sqlite(&db_path, ProcessLiveness::Dead, now).expect("boot after expiry");
    let rep = sess.recovery_report().expect("recovery report");
    assert_eq!(rep.stale_expired_non_singleton_locks.len(), 1);
    assert_eq!(
        rep.stale_expired_non_singleton_locks[0].resource_key,
        "run:run_unexpired"
    );

    let runs = app_running
        .list_graph_runs(&ctx, None)
        .expect("list_graph_runs");
    let run_wait = runs
        .iter()
        .find(|r| r.run_id == GraphRunId::parse("run_wait").unwrap())
        .expect("run_wait present");
    assert_eq!(run_wait.status, GraphRunStatus::WaitingApproval);
    let run_int = runs
        .iter()
        .find(|r| r.run_id == GraphRunId::parse("run_int").unwrap())
        .expect("run_int present");
    assert_eq!(run_int.status, GraphRunStatus::NeedsIntervention);
    assert_eq!(
        app_running
            .get_mission(&ctx, &msn.mission_id)
            .unwrap()
            .mission
            .status,
        MissionStatus::Paused
    );

    // G03: Default RefuseIfBusy accepts shutdown cleanly while WaitingApproval & Paused remain persisted
    let outcome = sess
        .control_handle()
        .unwrap()
        .request_shutdown(ShutdownMode::RefuseIfBusy)
        .expect("G03 shutdown preserves WaitingApproval/Paused");
    assert_eq!(outcome, gantry_app::ShutdownOutcome::RequestAccepted);
    assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
    assert!(sess.cleanup_errors().is_empty());

    // Verify Paused & WaitingApproval intact after shutdown
    let row_status: String = st_running
        .open_connection()
        .unwrap()
        .query_row(
            "SELECT status FROM missions WHERE mission_id = ?1",
            params![msn.mission_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(row_status, "Paused");
    let _ = (
        ChangeOperationKind::Create,
        ChangeOrigin::DirectEdit,
        ChangeRequestId::new(),
        ChangeRequestStatus::Applying,
        ApprovalMode::ExplicitGate,
    );
}
