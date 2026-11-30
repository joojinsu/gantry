use std::sync::{mpsc, Arc, Barrier};
use std::thread;

use chrono::Duration;
use gantry_adapters::{BuiltinToolExecutor, LocalFilesystemAdapter, MockAgentProvider};
use gantry_app::daemon::{DaemonControlEvent, DaemonOwnerId, HeartbeatHandle};
use gantry_app::{
    AppError, ClockPort, CreateMissionInput, CreateTaskInput, MissionExecutionPolicy,
    NewProjectRow, OsSingletonPort, PlatformApi, PlatformApp, ProcessLiveness, ProfileIdentityRef,
    RegisterProviderProfileInput, RegisterToolInput, ReorderTasksInput, RequestContext,
    SingletonAcquireOutcome, SingletonCoordinator, StoragePort, UpdateProjectMetadataRequest,
    SINGLETON_LOCK_KEY, SINGLETON_RELEASED_OWNER_PREFIX,
};
use gantry_domain::{PlanOrigin, ProjectId, SideEffectClass, UtcTimestamp};
use gantry_graph::{ProviderCapabilities, ProviderKind, SimpleSchema};
use gantry_storage::{DatabaseConfig, SqliteStorage};
use rusqlite::params;
use serde_json::Value;
use tempfile::TempDir;

// Test-only mock implementations strictly isolated inside `tests/`.
struct FixedClock(UtcTimestamp);

impl ClockPort for FixedClock {
    fn now_utc(&self) -> UtcTimestamp {
        self.0
    }
}

struct MockLivenessOs {
    liveness: ProcessLiveness,
}

impl OsSingletonPort for MockLivenessOs {
    fn acquire_profile_singleton(
        &self,
        _identity: &ProfileIdentityRef,
        _instance_id: &str,
        _pid: u32,
    ) -> gantry_app::AppResult<SingletonAcquireOutcome> {
        unreachable!("not used in storage unit tests")
    }

    fn verify_process_liveness(
        &self,
        _pid: u32,
        _started_at_unix_ms: Option<i64>,
    ) -> ProcessLiveness {
        self.liveness
    }
}

fn open_temp_db(dir: &TempDir) -> (SqliteStorage, std::path::PathBuf) {
    let db_path = dir.path().join("runtime.db");
    let storage =
        SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(db_path.clone()))
            .expect("open verified db");
    (storage, db_path)
}

#[test]
fn group_d_singleton_claim_release_renew_and_cas_invariants() {
    let tmp = TempDir::new().expect("tempdir");
    let (storage, _) = open_temp_db(&tmp);
    let storage_arc: Arc<dyn StoragePort> = Arc::new(storage.clone());
    let base_now = UtcTimestamp::now();
    let clock = Arc::new(FixedClock(base_now));
    let dead_os = Arc::new(MockLivenessOs {
        liveness: ProcessLiveness::Dead,
    });

    // D01: Initial claim returns fencing_token == 1
    let owner1 = DaemonOwnerId::new("ins1", 1001, 1_700_000_000_000);
    let coord1 =
        SingletonCoordinator::new(Arc::clone(&storage_arc), dead_os.clone(), clock.clone());
    let lease1 = coord1
        .claim_singleton(&owner1, 30)
        .expect("D01 initial claim");
    assert_eq!(lease1.fencing_token, 1);

    let info1 = storage
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query lock")
        .expect("row present");
    assert_eq!(info1.owner_id, owner1.format_owner_id());
    assert_eq!(info1.fencing_token, 1);

    // D03: Renew preserves fencing_token and extends expires_at
    let t1 = UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(10))
        .to_rfc3339_utc();
    let renewed = storage
        .renew_execution_lock(SINGLETON_LOCK_KEY, &lease1.owner_id, 1, 30, &t1)
        .expect("D03 renew");
    assert_eq!(renewed.fencing_token, 1);
    assert_ne!(renewed.expires_at, lease1.expires_at);

    // D04: Wrong owner rejected
    assert!(matches!(
        storage
            .renew_execution_lock(SINGLETON_LOCK_KEY, "wrong_owner", 1, 30, &t1)
            .unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "STALE_FENCING_TOKEN"
    ));

    // D05: Wrong fencing token rejected
    assert!(matches!(
        storage
            .renew_execution_lock(SINGLETON_LOCK_KEY, &lease1.owner_id, 99, 30, &t1)
            .unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "STALE_FENCING_TOKEN"
    ));

    // D06: Expired lock rejected
    let expired_at = UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(120))
        .to_rfc3339_utc();
    assert!(matches!(
        storage
            .renew_execution_lock(SINGLETON_LOCK_KEY, &lease1.owner_id, 1, 30, &expired_at)
            .unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "LOCK_EXPIRED"
    ));

    // D14 & D02: In-place release preserves row and token; re-acquire increments token to 2
    storage
        .release_singleton_lock_in_place(&lease1.owner_id, 1, &t1)
        .expect("D14 in-place release");
    let info_rel = storage
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query")
        .expect("row kept");
    assert!(info_rel
        .owner_id
        .starts_with(SINGLETON_RELEASED_OWNER_PREFIX));
    assert_eq!(info_rel.fencing_token, 1);

    // Old token cannot release twice
    assert!(matches!(
        storage
            .release_singleton_lock_in_place(&lease1.owner_id, 1, &t1)
            .unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "STALE_FENCING_TOKEN"
    ));

    let owner2 = DaemonOwnerId::new("ins2", 1002, 1_700_000_010_000);
    let lease2 = coord1.claim_singleton(&owner2, 30).expect("D02 reacquire");
    assert_eq!(lease2.fencing_token, 2);

    // D10: TTL expiry alone without VerifiedDeadOwnerProof rejected directly at StoragePort
    let future_now = UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(600))
        .to_rfc3339_utc();
    assert!(matches!(
        storage
            .claim_singleton_lock("daemon:ins3:pid:1003:ts:1", 30, &future_now, None)
            .unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "LOCK_CONFLICT"
    ));

    // D08: Alive owner rejected even when DB row is expired
    let alive_coord = SingletonCoordinator::new(
        Arc::clone(&storage_arc),
        Arc::new(MockLivenessOs {
            liveness: ProcessLiveness::Alive,
        }),
        Arc::new(FixedClock(UtcTimestamp::from_datetime(
            base_now.as_datetime() + Duration::seconds(600),
        ))),
    );
    let owner3 = DaemonOwnerId::new("ins3", 1003, 1_700_000_020_000);
    assert!(matches!(
        alive_coord.claim_singleton(&owner3, 30).unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "SINGLETON_OWNER_ALIVE"
    ));

    // D09: Uncertain owner rejected
    let unc_coord = SingletonCoordinator::new(
        Arc::clone(&storage_arc),
        Arc::new(MockLivenessOs {
            liveness: ProcessLiveness::Uncertain,
        }),
        clock.clone(),
    );
    assert!(matches!(
        unc_coord.claim_singleton(&owner3, 30).unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "LOCK_OWNERSHIP_UNCERTAIN"
    ));

    // D11 & D12: Proof owner_id / fencing_token mismatch caught atomically via CAS hook
    let swap_storage = storage.clone();
    let owner_race = DaemonOwnerId::new("ins_race", 1099, 1_700_000_030_000);
    let race_err = coord1
        .claim_singleton_with_pre_claim_hook(&owner3, 30, &|| {
            // Simulate concurrent winner taking over after owner2 died right before CAS commit
            let c = SingletonCoordinator::new(
                Arc::new(swap_storage.clone()),
                dead_os.clone(),
                clock.clone(),
            );
            let raced = c.claim_singleton(&owner_race, 30)?;
            assert_eq!(raced.fencing_token, 3);
            Ok(())
        })
        .expect_err("D11/D12 CAS mismatch must reject stale proof");
    assert!(matches!(
        race_err,
        AppError::Conflict { ref kind, .. } if kind == "STALE_FENCING_TOKEN"
    ));

    // D07: Corrupt timestamp fails closed on both claim and renew
    {
        let conn = storage.open_connection().expect("conn");
        conn.execute(
            "UPDATE execution_locks SET expires_at = 'corrupt-ts' WHERE resource_key = ?1",
            params![SINGLETON_LOCK_KEY],
        )
        .expect("corrupt ts");
    }
    assert!(matches!(
        storage
            .renew_execution_lock(SINGLETON_LOCK_KEY, &owner_race.format_owner_id(), 3, 30, &t1)
            .unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "LOCK_OWNERSHIP_UNCERTAIN"
    ));
    assert!(matches!(
        coord1.claim_singleton(&owner3, 30).unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "LOCK_OWNERSHIP_UNCERTAIN"
    ));
}

#[test]
fn group_d13_and_d16_concurrent_claims_and_list_execution_locks() {
    struct SeedDeadCandidatesAliveOs;
    impl OsSingletonPort for SeedDeadCandidatesAliveOs {
        fn acquire_profile_singleton(
            &self,
            _identity: &ProfileIdentityRef,
            _instance_id: &str,
            _pid: u32,
        ) -> gantry_app::AppResult<SingletonAcquireOutcome> {
            unimplemented!()
        }

        fn verify_process_liveness(
            &self,
            pid: u32,
            _expected_started_at_unix_ms: Option<i64>,
        ) -> ProcessLiveness {
            if pid == 1001 {
                ProcessLiveness::Dead
            } else {
                ProcessLiveness::Alive
            }
        }
    }

    let tmp = TempDir::new().expect("tempdir");
    let (storage, db_path) = open_temp_db(&tmp);
    let os_port = Arc::new(SeedDeadCandidatesAliveOs);
    let base_now = UtcTimestamp::now();
    let clock = Arc::new(FixedClock(base_now));

    // Seed an active token=1 owned by dead PID 1001
    let c0 = SingletonCoordinator::new(Arc::new(storage.clone()), os_port.clone(), clock.clone());
    let l1 = c0
        .claim_singleton(&DaemonOwnerId::new("seed", 1001, 100), 30)
        .expect("seed");
    assert_eq!(l1.fencing_token, 1);

    // 4 concurrent live coordinators try to claim dead seed simultaneously -> exactly 1 winner (token 2)
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for idx in 0..4 {
        let path_c = db_path.clone();
        let bar_c = Arc::clone(&barrier);
        let os_c = os_port.clone();
        let clk_c = clock.clone();
        handles.push(thread::spawn(move || {
            let st = SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(path_c))
                .expect("open");
            let coord = SingletonCoordinator::new(Arc::new(st), os_c, clk_c);
            let cand = DaemonOwnerId::new(format!("cand_{idx}"), 2000 + idx as u32, 200);
            bar_c.wait();
            coord.claim_singleton(&cand, 30)
        }));
    }

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_tokens: Vec<i64> = results
        .iter()
        .filter_map(|r| r.as_ref().ok().map(|l| l.fencing_token))
        .collect();
    assert_eq!(ok_tokens, vec![2]);
    assert_eq!(results.iter().filter(|r| r.is_err()).count(), 3);

    // D16: list_execution_locks returns sorted locks
    let now_s = UtcTimestamp::now().to_rfc3339_utc();
    let st_fenced = storage.clone();
    let cur = st_fenced
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .unwrap()
        .unwrap();
    st_fenced.attach_singleton_fence(cur.owner_id, cur.fencing_token);
    let prj_id = ProjectId::parse("prj_d16").unwrap();
    let proj_root = tmp.path().join("proj_d16");
    std::fs::create_dir_all(&proj_root).unwrap();
    st_fenced
        .insert_project(&NewProjectRow {
            project_id: prj_id.clone(),
            name: "p".into(),
            root_path: proj_root.to_string_lossy().into(),
            display_root_path: proj_root.to_string_lossy().into(),
            canonical_root_key: proj_root.to_string_lossy().to_ascii_lowercase(),
            adapter_profile: "generic".into(),
            description: String::new(),
            now_utc: now_s.clone(),
        })
        .unwrap();
    st_fenced
        .acquire_execution_lock("mission:m1", Some(&prj_id), "o1", 60, &now_s)
        .unwrap();
    st_fenced
        .acquire_execution_lock("project:prj_d16:harness", Some(&prj_id), "o2", 60, &now_s)
        .unwrap();
    st_fenced
        .acquire_execution_lock("run:r1", Some(&prj_id), "o3", 60, &now_s)
        .unwrap();

    let listed = st_fenced.list_execution_locks().unwrap();
    let keys: Vec<String> = listed.into_iter().map(|l| l.resource_key).collect();
    assert_eq!(
        keys,
        vec![
            "mission:m1",
            "project:prj_d16:harness",
            "run:r1",
            SINGLETON_LOCK_KEY
        ]
    );
}

#[test]
fn group_d15_all_8_direct_tx_and_immediate_tx_enforced_by_singleton_fence() {
    let tmp = TempDir::new().expect("tempdir");
    let (storage_old, db_path) = open_temp_db(&tmp);
    let dead_os = Arc::new(MockLivenessOs {
        liveness: ProcessLiveness::Dead,
    });
    let now = UtcTimestamp::now();
    let clock = Arc::new(FixedClock(now));
    let coord_old = SingletonCoordinator::new(
        Arc::new(storage_old.clone()),
        dead_os.clone(),
        clock.clone(),
    );

    let lease1 = coord_old
        .claim_singleton(&DaemonOwnerId::new("old", 3001, 300), 60)
        .expect("claim token 1");
    storage_old.attach_singleton_fence(&lease1.owner_id, lease1.fencing_token);

    let app_old = PlatformApp::with_runtime(
        Arc::new(storage_old.clone()),
        Arc::new(LocalFilesystemAdapter::new()),
        Arc::new(BuiltinToolExecutor::new()),
        Arc::new(MockAgentProvider::new()),
    );
    app_old
        .seed_builtin_catalog(
            &BuiltinToolExecutor::builtin_tool_definitions(),
            &MockAgentProvider::default_provider_profiles(),
        )
        .expect("seed");

    let proj_dir = tmp.path().join("sample_proj");
    std::fs::create_dir_all(proj_dir.join(".gantry").join("graphs")).unwrap();
    std::fs::write(
        proj_dir.join(".gantry").join("manifest.toml"),
        "schema_version = \"1\"\n[project]\nname = \"sample\"\nadapter_profile = \"generic\"\n",
    )
    .unwrap();
    let ctx = RequestContext::for_cli("test-cli");
    let proj = app_old
        .register_project(
            &ctx,
            gantry_app::RegisterProjectRequest {
                root_path: proj_dir.to_string_lossy().into(),
                name: "sample".into(),
                adapter_profile: "generic".into(),
                description: String::new(),
            },
        )
        .expect("register project");
    app_old
        .scan_project_harness(&ctx, &proj.project_id)
        .expect("scan");

    let mission = app_old
        .create_mission(
            &ctx,
            CreateMissionInput {
                project_id: proj.project_id.clone(),
                snapshot_id: None,
                title: "m".into(),
                goal: "g".into(),
                retry_budget: 1,
                default_validator_id: "harness_default".into(),
                plan_origin: PlanOrigin::Manual,
                execution_policy: MissionExecutionPolicy::default(),
            },
        )
        .expect("create mission");
    let t1 = app_old
        .create_task(
            &ctx,
            CreateTaskInput {
                mission_id: mission.mission_id.clone(),
                seq_no: Some(1),
                title: "t1".into(),
                acceptance_criteria: "ok".into(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: Value::Null,
                graph_relative_path: None,
                graph_inputs: Value::Null,
                granted_permissions: vec![],
            },
        )
        .expect("t1");
    let t2 = app_old
        .create_task(
            &ctx,
            CreateTaskInput {
                mission_id: mission.mission_id.clone(),
                seq_no: Some(2),
                title: "t2".into(),
                acceptance_criteria: "ok".into(),
                max_attempts: 1,
                validator_id: None,
                validation_payload: Value::Null,
                graph_relative_path: None,
                graph_inputs: Value::Null,
                granted_permissions: vec![],
            },
        )
        .expect("t2");

    // External unfenced writer while token 1 is active -> ENGINE_DAEMON_ACTIVE
    let storage_unfenced =
        SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path.clone()))
            .expect("open unfenced");
    let app_unfenced = PlatformApp::with_runtime(
        Arc::new(storage_unfenced),
        Arc::new(LocalFilesystemAdapter::new()),
        Arc::new(BuiltinToolExecutor::new()),
        Arc::new(MockAgentProvider::new()),
    );
    let ext_err = app_unfenced
        .update_project_metadata(
            &ctx,
            UpdateProjectMetadataRequest {
                project_id: proj.project_id.clone(),
                name: Some("hijack".into()),
                adapter_profile: None,
                description: None,
            },
        )
        .expect_err("unfenced external writer must be blocked while active daemon exists");
    assert!(matches!(
        ext_err,
        AppError::Conflict { ref kind, .. } if kind == "ENGINE_DAEMON_ACTIVE"
    ));

    // New owner claims token=2 (dead seed takeover), superseding storage_old(token=1)
    let storage_new =
        SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(db_path)).unwrap();
    let coord_new = SingletonCoordinator::new(Arc::new(storage_new), dead_os, clock);
    let lease2 = coord_new
        .claim_singleton(&DaemonOwnerId::new("new", 3002, 301), 60)
        .expect("claim token 2");
    assert_eq!(lease2.fencing_token, 2);

    let assert_stale = |err: AppError, label: &str| {
        assert!(
            matches!(err, AppError::Conflict { ref kind, .. } if kind == "STALE_SINGLETON_FENCING"),
            "{label} expected STALE_SINGLETON_FENCING, got {err:?}"
        );
    };

    // 1. insert_project (`repository.rs:39`)
    let proj_dir2 = tmp.path().join("proj2");
    std::fs::create_dir_all(&proj_dir2).unwrap();
    assert_stale(
        app_old
            .register_project(
                &ctx,
                gantry_app::RegisterProjectRequest {
                    root_path: proj_dir2.to_string_lossy().into(),
                    name: "p2".into(),
                    adapter_profile: "generic".into(),
                    description: String::new(),
                },
            )
            .unwrap_err(),
        "TX #1 insert_project",
    );

    // 2. acquire_execution_lock (`repository.rs:931`)
    assert_stale(
        app_old
            .scan_project_harness(&ctx, &proj.project_id)
            .unwrap_err(),
        "TX #2 acquire_execution_lock",
    );

    // 3. check_or_begin_idempotency_impl (`graph_repository.rs:99`)
    let mut idemp_ctx = ctx.clone();
    idemp_ctx.idempotency_key = Some("k_stale_1".into());
    assert_stale(
        app_old
            .create_mission(
                &idemp_ctx,
                CreateMissionInput {
                    project_id: proj.project_id.clone(),
                    snapshot_id: None,
                    title: "m2".into(),
                    goal: "g2".into(),
                    retry_budget: 1,
                    default_validator_id: "harness_default".into(),
                    plan_origin: PlanOrigin::Manual,
                    execution_policy: MissionExecutionPolicy::default(),
                },
            )
            .unwrap_err(),
        "TX #3 check_or_begin_idempotency",
    );

    // 4. upsert_tool_definition_impl (`graph_repository.rs:1062`)
    assert_stale(
        app_old
            .register_tool(
                &ctx,
                RegisterToolInput {
                    tool_id: "stale_tool".into(),
                    version: "1.0.0".into(),
                    project_id: Some(proj.project_id.clone()),
                    display_name: "Stale Tool".into(),
                    description: "d".into(),
                    input_schema: SimpleSchema::default(),
                    output_schema: SimpleSchema::default(),
                    capabilities: vec![],
                    required_permissions: vec![],
                    side_effect_class: SideEffectClass::ReadOnly,
                    is_idempotent: true,
                    timeout_ms: 1000,
                    max_output_bytes: 65_536,
                },
            )
            .unwrap_err(),
        "TX #4 upsert_tool_definition",
    );

    // 5. upsert_provider_profile_impl (`graph_repository.rs:1287`)
    assert_stale(
        app_old
            .register_provider_profile(
                &ctx,
                RegisterProviderProfileInput {
                    profile_id: "stale_prov".into(),
                    project_id: Some(proj.project_id.clone()),
                    provider_id: "mock".into(),
                    provider_kind: ProviderKind::Mock,
                    provider_version: "1.0.0".into(),
                    model_id: "m".into(),
                    display_name: "Mock Stale".into(),
                    secret_ref: None,
                    capabilities: ProviderCapabilities::default(),
                },
            )
            .unwrap_err(),
        "TX #5 upsert_provider_profile",
    );

    // 6. insert_task_impl (`loop_repository.rs:371`)
    assert_stale(
        app_old
            .create_task(
                &ctx,
                CreateTaskInput {
                    mission_id: mission.mission_id.clone(),
                    seq_no: Some(3),
                    title: "t3".into(),
                    acceptance_criteria: "ok".into(),
                    max_attempts: 1,
                    validator_id: None,
                    validation_payload: Value::Null,
                    graph_relative_path: None,
                    graph_inputs: Value::Null,
                    granted_permissions: vec![],
                },
            )
            .unwrap_err(),
        "TX #6 insert_task",
    );

    // 7. reorder_mission_tasks_impl (`loop_repository.rs:640`)
    assert_stale(
        app_old
            .reorder_tasks(
                &ctx,
                ReorderTasksInput {
                    mission_id: mission.mission_id.clone(),
                    expected_mission_version: 1,
                    ordered_task_ids: vec![t2.task_id.clone(), t1.task_id.clone()],
                },
            )
            .unwrap_err(),
        "TX #7 reorder_mission_tasks",
    );

    // 8. insert_task_attempt_impl (`loop_repository.rs:777`) & storage.in_immediate_transaction
    assert_stale(
        storage_old
            .in_immediate_transaction("direct_test", |_tx| Ok(()))
            .unwrap_err(),
        "in_immediate_transaction",
    );
    assert_stale(
        storage_old
            .insert_task_attempt(&gantry_app::NewTaskAttemptRow {
                attempt_id: gantry_domain::TaskAttemptId::new(),
                mission_id: mission.mission_id.clone(),
                task_id: t1.task_id.clone(),
                attempt_no: 1,
                run_id: gantry_domain::GraphRunId::new(),
                status: "Running".into(),
                now_utc: UtcTimestamp::now().to_rfc3339_utc(),
            })
            .unwrap_err(),
        "TX #8 insert_task_attempt",
    );

    // Also verify `cancel_mission` fails closed cleanly via fenced acquire_execution_lock
    assert_stale(
        app_old
            .cancel_mission(&ctx, &mission.mission_id)
            .unwrap_err(),
        "cancel_mission fenced",
    );
}

#[test]
fn group_d_blk01_renew_execution_lock_fencing_and_heartbeat_compat() {
    let tmp = TempDir::new().expect("tempdir");
    let (storage_active, db_path) = open_temp_db(&tmp);
    let base_now = UtcTimestamp::now();
    let clock = Arc::new(FixedClock(base_now));
    let dead_os = Arc::new(MockLivenessOs {
        liveness: ProcessLiveness::Dead,
    });

    // Claim active singleton owner1 (token=1, ttl=60s) and attach fence to storage_active
    let owner1 = DaemonOwnerId::new("blk01_active1", 4101, 1_700_001_000_000);
    let coord1 = SingletonCoordinator::new(
        Arc::new(storage_active.clone()),
        dead_os.clone(),
        clock.clone(),
    );
    let lease1 = coord1
        .claim_singleton(&owner1, 60)
        .expect("claim active token 1");
    assert_eq!(lease1.fencing_token, 1);
    storage_active.attach_singleton_fence(&lease1.owner_id, lease1.fencing_token);

    // Seed non-singleton execution lock `run:blk01_r1` via fenced storage_active
    let t0 = base_now.to_rfc3339_utc();
    let lock_token = storage_active
        .acquire_execution_lock("run:blk01_r1", None, "worker_1", 60, &t0)
        .expect("acquire normal lock");
    assert_eq!(lock_token, 1);
    let before = storage_active
        .get_execution_lock_info("run:blk01_r1")
        .expect("query normal lock")
        .expect("normal lock present");

    let t1 =
        UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(5)).to_rfc3339_utc();

    // BLK01-T1: Active Singleton in DB + Unfenced storage handle -> ENGINE_DAEMON_ACTIVE, row unchanged
    let storage_unfenced =
        SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path.clone()))
            .expect("open unfenced");
    let unfenced_err = storage_unfenced
        .renew_execution_lock("run:blk01_r1", "worker_1", 1, 60, &t1)
        .expect_err("BLK01-T1 unfenced renew must fail closed when active daemon exists");
    assert!(matches!(
        unfenced_err,
        AppError::Conflict { ref kind, .. } if kind == "ENGINE_DAEMON_ACTIVE"
    ));
    assert_eq!(
        storage_active
            .get_execution_lock_info("run:blk01_r1")
            .expect("query after T1")
            .expect("row intact"),
        before
    );

    // BLK01-T2(a): Mismatched fence -> STALE_SINGLETON_FENCING, row unchanged
    let storage_wrong =
        SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(db_path.clone()))
            .expect("open wrong fence storage");
    storage_wrong.attach_singleton_fence("daemon:wrong:pid:9999:ts:1", 1);
    let mismatch_err = storage_wrong
        .renew_execution_lock("run:blk01_r1", "worker_1", 1, 60, &t1)
        .expect_err("BLK01-T2a mismatched fence must fail closed");
    assert!(matches!(
        mismatch_err,
        AppError::Conflict { ref kind, .. } if kind == "STALE_SINGLETON_FENCING"
    ));
    assert_eq!(
        storage_active
            .get_execution_lock_info("run:blk01_r1")
            .expect("query after T2a")
            .expect("row intact"),
        before
    );

    // BLK01-T2(b): Takeover to owner2(token=2) via Dead proof makes storage_active(token=1) stale
    let storage_new = SqliteStorage::open_verified_and_migrate(DatabaseConfig::for_path(db_path))
        .expect("open new storage");
    let owner2 = DaemonOwnerId::new("blk01_active2", 4102, 1_700_001_010_000);
    let coord2 = SingletonCoordinator::new(Arc::new(storage_new.clone()), dead_os, clock.clone());
    let lease2 = coord2
        .claim_singleton(&owner2, 60)
        .expect("takeover token 2");
    assert_eq!(lease2.fencing_token, 2);

    let stale_err = storage_active
        .renew_execution_lock("run:blk01_r1", "worker_1", 1, 60, &t1)
        .expect_err("BLK01-T2b stale fence after takeover must fail closed");
    assert!(matches!(
        stale_err,
        AppError::Conflict { ref kind, .. } if kind == "STALE_SINGLETON_FENCING"
    ));
    assert_eq!(
        storage_new
            .get_execution_lock_info("run:blk01_r1")
            .expect("query after T2b")
            .expect("row intact"),
        before
    );

    // BLK01-T3: Valid active fence succeeds and extends expiry while preserving fencing_token == 1
    storage_new.attach_singleton_fence(&lease2.owner_id, lease2.fencing_token);
    let t2_ts = UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(10));
    let t2 = t2_ts.to_rfc3339_utc();
    let expected_t2_exp =
        UtcTimestamp::from_datetime(t2_ts.as_datetime() + Duration::seconds(120)).to_rfc3339_utc();
    let renewed_normal = storage_new
        .renew_execution_lock("run:blk01_r1", "worker_1", 1, 120, &t2)
        .expect("BLK01-T3 fenced renew must succeed");
    assert_eq!(renewed_normal.resource_key, "run:blk01_r1");
    assert_eq!(renewed_normal.owner_id, "worker_1");
    assert_eq!(renewed_normal.fencing_token, 1);
    assert_eq!(renewed_normal.heartbeat_at, t2);
    assert_eq!(renewed_normal.expires_at, expected_t2_exp);
    let after_t3 = storage_new
        .get_execution_lock_info("run:blk01_r1")
        .expect("query after T3")
        .expect("row present");
    assert_eq!(after_t3.fencing_token, 1);
    assert_eq!(after_t3.heartbeat_at, t2);
    assert_eq!(after_t3.expires_at, expected_t2_exp);

    // BLK01-T4: Direct SINGLETON_LOCK_KEY renewal via unfenced storage remains compatible
    let hb_renewed = storage_unfenced
        .renew_execution_lock(SINGLETON_LOCK_KEY, &lease2.owner_id, 2, 30, &t2)
        .expect("BLK01-T4 direct singleton renew must remain compatible");
    assert_eq!(hb_renewed.resource_key, SINGLETON_LOCK_KEY);
    assert_eq!(hb_renewed.fencing_token, 2);
    assert_ne!(hb_renewed.expires_at, lease2.expires_at);

    // BLK01-T5: Real-SQLite HeartbeatHandle contract (success renewal + error -> HeartbeatLost)
    let t3_ts = UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(15));
    let t3 = t3_ts.to_rfc3339_utc();
    let (tx_ok, rx_ok) = mpsc::channel();
    let mut hb_ok = HeartbeatHandle::spawn(
        Arc::new(storage_new.clone()),
        Arc::new(FixedClock(t3_ts)),
        lease2.owner_id.clone(),
        lease2.fencing_token,
        60,
        std::time::Duration::from_millis(30),
        tx_ok,
    )
    .expect("spawn ok heartbeat");

    let mut observed_hb = false;
    for _ in 0..100 {
        if let Some(info) = storage_new
            .get_execution_lock_info(SINGLETON_LOCK_KEY)
            .expect("poll singleton heartbeat")
        {
            if info.heartbeat_at == t3 && info.fencing_token == 2 {
                observed_hb = true;
                break;
            }
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    hb_ok.stop_and_join();
    assert!(
        observed_hb,
        "HeartbeatHandle must renew SINGLETON_LOCK_KEY in SQLite"
    );
    assert!(
        rx_ok.try_recv().is_err(),
        "successful HeartbeatHandle must not emit HeartbeatLost"
    );

    let snapshot_before_bad_hb = storage_new
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query before bad hb")
        .expect("singleton present");
    let (tx_err, rx_err) = mpsc::channel();
    let mut hb_err = HeartbeatHandle::spawn(
        Arc::new(storage_new.clone()),
        Arc::new(FixedClock(t3_ts)),
        lease2.owner_id,
        99, // mismatched fencing token triggers HeartbeatLost
        60,
        std::time::Duration::from_millis(30),
        tx_err,
    )
    .expect("spawn bad-token heartbeat");
    let lost_ev = rx_err
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("mismatched token HeartbeatHandle must signal HeartbeatLost");
    hb_err.stop_and_join();
    assert!(matches!(lost_ev, DaemonControlEvent::HeartbeatLost(_)));
    assert_eq!(
        storage_new
            .get_execution_lock_info(SINGLETON_LOCK_KEY)
            .expect("query after bad hb")
            .expect("singleton unchanged"),
        snapshot_before_bad_hb
    );
}

#[test]
fn group_d_blk02_release_execution_lock_protects_singleton_row() {
    let tmp = TempDir::new().expect("tempdir");
    let (storage_fenced, db_path) = open_temp_db(&tmp);
    let base_now = UtcTimestamp::now();
    let clock = Arc::new(FixedClock(base_now));
    let dead_os = Arc::new(MockLivenessOs {
        liveness: ProcessLiveness::Dead,
    });

    let owner1 = DaemonOwnerId::new("blk02_1", 4201, 1_700_002_000_000);
    let coord1 = SingletonCoordinator::new(
        Arc::new(storage_fenced.clone()),
        dead_os.clone(),
        clock.clone(),
    );
    let lease1 = coord1.claim_singleton(&owner1, 60).expect("claim token 1");
    assert_eq!(lease1.fencing_token, 1);
    storage_fenced.attach_singleton_fence(&lease1.owner_id, lease1.fencing_token);
    let storage_unfenced =
        SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path)).expect("open unfenced");

    // BLK02-T1: Active singleton deletion via release_execution_lock is blocked (both fenced & unfenced)
    for (label, st) in [("fenced", &storage_fenced), ("unfenced", &storage_unfenced)] {
        let err = st
            .release_execution_lock(SINGLETON_LOCK_KEY, &lease1.owner_id)
            .expect_err(&format!(
                "BLK02-T1 ({label}) active singleton delete must fail"
            ));
        assert!(matches!(
            err,
            AppError::Conflict { ref kind, .. } if kind == "SINGLETON_LOCK_PROTECTED"
        ));
    }
    let after_t1 = storage_fenced
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query after T1")
        .expect("singleton must remain present");
    assert_eq!(after_t1.owner_id, lease1.owner_id);
    assert_eq!(after_t1.fencing_token, 1);

    // BLK02-T2: Released singleton row (`released:` prefix) cannot be deleted via release_execution_lock
    let t1 =
        UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(5)).to_rfc3339_utc();
    storage_fenced
        .release_singleton_lock_in_place(&lease1.owner_id, 1, &t1)
        .expect("in-place release");
    storage_fenced.clear_singleton_fence();
    let released_owner = format!("{SINGLETON_RELEASED_OWNER_PREFIX}{}", lease1.owner_id);
    let rel_row = storage_unfenced
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query released row")
        .expect("released row preserved");
    assert_eq!(rel_row.owner_id, released_owner);
    assert_eq!(rel_row.fencing_token, 1);

    let err_t2 = storage_unfenced
        .release_execution_lock(SINGLETON_LOCK_KEY, &released_owner)
        .expect_err("BLK02-T2 released singleton delete must fail with SINGLETON_LOCK_PROTECTED");
    assert!(matches!(
        err_t2,
        AppError::Conflict { ref kind, .. } if kind == "SINGLETON_LOCK_PROTECTED"
    ));
    let after_t2 = storage_unfenced
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query after T2")
        .expect("released row still preserved");
    assert_eq!(after_t2, rel_row);

    // BLK02-T3: Monotonic fencing_token increments to 2 (NOT reset to 1)
    let owner2 = DaemonOwnerId::new("blk02_2", 4202, 1_700_002_010_000);
    let lease2 = coord1
        .claim_singleton(&owner2, 60)
        .expect("BLK02-T3 next claim");
    assert_eq!(lease2.fencing_token, 2);
    storage_fenced.attach_singleton_fence(&lease2.owner_id, lease2.fencing_token);

    // BLK02-T4: release_singleton_lock_in_place CAS contract preserved
    let t2 = UtcTimestamp::from_datetime(base_now.as_datetime() + Duration::seconds(10))
        .to_rfc3339_utc();
    let before_t4 = storage_fenced
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query before T4")
        .expect("token 2 row");
    for (bad_owner, bad_token) in [(&lease2.owner_id[..], 1i64), ("wrong_owner", 2i64)] {
        let cas_err = storage_fenced
            .release_singleton_lock_in_place(bad_owner, bad_token, &t2)
            .expect_err("BLK02-T4 invalid CAS must fail");
        assert!(matches!(
            cas_err,
            AppError::Conflict { ref kind, .. } if kind == "STALE_FENCING_TOKEN"
        ));
    }
    assert_eq!(
        storage_fenced
            .get_execution_lock_info(SINGLETON_LOCK_KEY)
            .expect("query after invalid CAS")
            .expect("row untouched"),
        before_t4
    );

    storage_fenced
        .release_singleton_lock_in_place(&lease2.owner_id, 2, &t2)
        .expect("BLK02-T4 valid in-place release");
    storage_fenced.clear_singleton_fence();
    let after_t4 = storage_fenced
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query after valid CAS")
        .expect("released token 2 row kept");
    assert_eq!(
        after_t4.owner_id,
        format!("{SINGLETON_RELEASED_OWNER_PREFIX}{}", lease2.owner_id)
    );
    assert_eq!(after_t4.fencing_token, 2);

    // BLK02-T5: Non-singleton Execution Lock normal release succeeds and leaves singleton row untouched
    let owner3 = DaemonOwnerId::new("blk02_3", 4203, 1_700_002_020_000);
    let lease3 = coord1.claim_singleton(&owner3, 60).expect("claim token 3");
    assert_eq!(lease3.fencing_token, 3);
    storage_fenced.attach_singleton_fence(&lease3.owner_id, lease3.fencing_token);

    let normal_token = storage_fenced
        .acquire_execution_lock("run:blk02_normal", None, "worker_normal", 60, &t2)
        .expect("acquire normal lock");
    assert_eq!(normal_token, 1);
    assert!(storage_fenced
        .get_execution_lock_info("run:blk02_normal")
        .expect("query normal before release")
        .is_some());

    storage_fenced
        .release_execution_lock("run:blk02_normal", "worker_normal")
        .expect("BLK02-T5 non-singleton release must succeed");
    assert_eq!(
        storage_fenced
            .get_execution_lock_info("run:blk02_normal")
            .expect("query normal after release"),
        None
    );
    let singleton_after_t5 = storage_fenced
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .expect("query singleton after T5")
        .expect("singleton row preserved");
    assert_eq!(singleton_after_t5.owner_id, lease3.owner_id);
    assert_eq!(singleton_after_t5.fencing_token, 3);
}
