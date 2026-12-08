use std::sync::Arc;

use gantry_adapters::LocalFilesystemAdapter;
use gantry_app::{PlatformApi, PlatformApp, RequestContext, StoragePort};
use gantry_storage::{DatabaseConfig, SqliteStorage, CANONICAL_TABLES};
use rusqlite::params;
use tempfile::TempDir;

fn open_temp_storage() -> (TempDir, SqliteStorage) {
    let dir = TempDir::new().expect("create temp dir");
    let db_path = dir.path().join("gantry_test.db");
    let storage =
        SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path)).expect("open & migrate");
    (dir, storage)
}

fn seed_project(storage: &SqliteStorage, project_id: &str, root_path: &str) {
    let conn = storage.open_connection().expect("conn");
    conn.execute(
        "INSERT INTO projects (project_id, name, root_path, adapter_profile, status, created_at, updated_at)
         VALUES (?1, 'Demo', ?2, 'rust-sqlite', 'Active', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        params![project_id, root_path],
    )
    .expect("insert project");
}

#[test]
fn fresh_migration_creates_all_20_canonical_tables_and_enables_wal_and_fk() {
    let (_dir, storage) = open_temp_storage();
    let status = storage.get_storage_status().expect("status");

    assert_eq!(status.canonical_tables_expected, 20);
    assert_eq!(status.canonical_tables_present, 20);
    assert!(
        status.missing_tables.is_empty(),
        "missing tables: {:?}",
        status.missing_tables
    );
    assert_eq!(status.journal_mode, "wal");
    assert!(status.foreign_keys_enabled);
    assert!(status.quick_check_ok);
    assert_eq!(status.busy_timeout_ms, 5000);
    assert_eq!(status.applied_migrations.len(), 5);
    assert_eq!(status.applied_migrations[0].version, 1);
    assert_eq!(status.applied_migrations[0].name, "0001_initial_schema");
    assert_eq!(status.applied_migrations[1].version, 2);
    assert_eq!(
        status.applied_migrations[1].name,
        "0002_mission_02_harness_governance"
    );
    assert_eq!(status.applied_migrations[2].version, 3);
    assert_eq!(
        status.applied_migrations[2].name,
        "0003_mission_03_graph_tool_provider"
    );
    assert_eq!(status.applied_migrations[3].version, 4);
    assert_eq!(
        status.applied_migrations[3].name,
        "0004_mission_04_engineering_loop"
    );
    assert_eq!(status.applied_migrations[4].version, 5);
    assert_eq!(
        status.applied_migrations[4].name,
        "0005_personal_mvp_sequential_loop"
    );

    // Verify every fresh connection enforces PRAGMA foreign_keys = ON.
    for _ in 0..3 {
        let conn = storage.open_connection().expect("fresh conn");
        let fk: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .expect("query fk");
        assert_eq!(fk, 1);
    }

    // Verify all 20 canonical table names exist explicitly.
    let conn = storage.open_connection().expect("conn");
    for table in CANONICAL_TABLES {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |row| row.get(0),
            )
            .expect("query sqlite_master");
        assert_eq!(count, 1, "expected table '{table}' to exist");
    }
}

#[test]
fn reopening_migrated_database_is_idempotent_and_does_not_reapply_migrations() {
    let (dir, storage) = open_temp_storage();
    let first_applied_at = storage
        .get_storage_status()
        .expect("first status")
        .applied_migrations[0]
        .applied_at
        .clone();

    let reopened = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(
        dir.path().join("gantry_test.db"),
    ))
    .expect("reopen & migrate");

    let second_status = reopened.get_storage_status().expect("second status");
    assert_eq!(second_status.applied_migrations.len(), 5);
    assert_eq!(
        second_status.applied_migrations[0].applied_at,
        first_applied_at
    );
}

#[test]
fn rev03_graph_runs_requires_project_id_and_allows_null_task_id() {
    let (_dir, storage) = open_temp_storage();
    seed_project(&storage, "prj_1", "/workspaces/demo");

    let conn = storage.open_connection().expect("conn");

    // Missing project_id (NULL) must fail.
    let null_project = conn.execute(
        "INSERT INTO graph_runs (run_id, project_id, task_id, graph_id, graph_version, definition_digest, status, current_seq, created_at, updated_at)
         VALUES ('run_bad_null', NULL, NULL, 'grp_1', '1.0.0', 'sha256:1', 'Created', 0, '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    );
    assert!(null_project.is_err());

    // Non-existent project_id FK must fail.
    let bad_fk = conn.execute(
        "INSERT INTO graph_runs (run_id, project_id, task_id, graph_id, graph_version, definition_digest, status, current_seq, created_at, updated_at)
         VALUES ('run_bad_fk', 'prj_missing', NULL, 'grp_1', '1.0.0', 'sha256:1', 'Created', 0, '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    );
    assert!(bad_fk.is_err());

    // Standalone GraphRun: valid project_id + NULL task_id + REV-07 NeedsIntervention status succeeds.
    conn.execute(
        "INSERT INTO graph_runs (run_id, project_id, task_id, graph_id, graph_version, definition_digest, status, current_seq, created_at, updated_at)
         VALUES ('run_standalone', 'prj_1', NULL, 'grp_1', '1.0.0', 'sha256:1', 'NeedsIntervention', 0, '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("standalone graph_run with NULL task_id should succeed");
}

#[test]
fn rev04_approval_requests_enforces_exactly_one_valid_target_fk() {
    let (_dir, storage) = open_temp_storage();
    seed_project(&storage, "prj_1", "/workspaces/demo");

    let conn = storage.open_connection().expect("conn");
    conn.execute(
        "INSERT INTO harness_change_requests (change_id, project_id, origin_type, approval_mode, status, prompt_or_summary, created_by, created_at, updated_at)
         VALUES ('chg_1', 'prj_1', 'AiNaturalLanguage', 'ExplicitGate', 'PendingApproval', 'Add validator', 'cli', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("insert change request");
    conn.execute(
        "INSERT INTO graph_runs (run_id, project_id, task_id, graph_id, graph_version, definition_digest, status, current_seq, created_at, updated_at)
         VALUES ('run_1', 'prj_1', NULL, 'grp_1', '1.0.0', 'sha256:1', 'WaitingApproval', 0, '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("insert run");
    conn.execute(
        "INSERT INTO graph_node_executions (node_exec_id, run_id, node_id, node_type, loop_path, attempt, status)
         VALUES ('nex_1', 'run_1', 'gate_1', 'ApprovalGateNode', '', 1, 'WaitingApproval')",
        [],
    )
    .expect("insert node_exec");

    // Zero targets -> rejected by CHECK.
    assert!(conn
        .execute(
            "INSERT INTO approval_requests (approval_id, project_id, change_id, run_id, node_exec_id, approval_mode, bound_hash, pre_image_hashes_json, scope_summary, status, expires_at, created_at, updated_at)
             VALUES ('apr_zero', 'prj_1', NULL, NULL, NULL, 'ExplicitGate', 'h1', '{}', 'none', 'Pending', '2026-11-26T00:00:00.000Z', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    // Multiple targets -> rejected by CHECK.
    assert!(conn
        .execute(
            "INSERT INTO approval_requests (approval_id, project_id, change_id, run_id, node_exec_id, approval_mode, bound_hash, pre_image_hashes_json, scope_summary, status, expires_at, created_at, updated_at)
             VALUES ('apr_multi', 'prj_1', 'chg_1', 'run_1', NULL, 'ExplicitGate', 'h2', '{}', 'multi', 'Pending', '2026-11-26T00:00:00.000Z', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    // Invalid FK value -> rejected by FOREIGN KEY.
    assert!(conn
        .execute(
            "INSERT INTO approval_requests (approval_id, project_id, change_id, run_id, node_exec_id, approval_mode, bound_hash, pre_image_hashes_json, scope_summary, status, expires_at, created_at, updated_at)
             VALUES ('apr_bad_fk', 'prj_1', 'chg_missing', NULL, NULL, 'ExplicitGate', 'h3', '{}', 'bad fk', 'Pending', '2026-11-26T00:00:00.000Z', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    // Valid change_id, run_id, and node_exec_id rows all succeed.
    conn.execute(
        "INSERT INTO approval_requests (approval_id, project_id, change_id, run_id, node_exec_id, approval_mode, bound_hash, pre_image_hashes_json, scope_summary, status, expires_at, created_at, updated_at)
         VALUES ('apr_chg', 'prj_1', 'chg_1', NULL, NULL, 'ExplicitGate', 'hc', '{}', 'change', 'Pending', '2026-11-26T00:00:00.000Z', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("valid change approval");

    conn.execute(
        "INSERT INTO approval_requests (approval_id, project_id, change_id, run_id, node_exec_id, approval_mode, bound_hash, pre_image_hashes_json, scope_summary, status, expires_at, created_at, updated_at)
         VALUES ('apr_run', 'prj_1', NULL, 'run_1', NULL, 'ExplicitGate', 'hr', '{}', 'run', 'Pending', '2026-11-26T00:00:00.000Z', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("valid run approval");

    conn.execute(
        "INSERT INTO approval_requests (approval_id, project_id, change_id, run_id, node_exec_id, approval_mode, bound_hash, pre_image_hashes_json, scope_summary, status, expires_at, created_at, updated_at)
         VALUES ('apr_node', 'prj_1', NULL, NULL, 'nex_1', 'ExplicitGate', 'hn', '{}', 'node', 'Pending', '2026-11-26T00:00:00.000Z', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("valid node approval");
}

#[test]
fn rev07_execution_journal_enforces_scope_and_target_combinations() {
    let (_dir, storage) = open_temp_storage();
    seed_project(&storage, "prj_1", "/workspaces/demo");

    let conn = storage.open_connection().expect("conn");
    conn.execute(
        "INSERT INTO harness_change_requests (change_id, project_id, origin_type, approval_mode, status, prompt_or_summary, created_by, created_at, updated_at)
         VALUES ('chg_1', 'prj_1', 'DirectEdit', 'DirectUserCommit', 'Applying', 'Edit manifest', 'gui', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("insert change");
    conn.execute(
        "INSERT INTO graph_runs (run_id, project_id, task_id, graph_id, graph_version, definition_digest, status, current_seq, created_at, updated_at)
         VALUES ('run_1', 'prj_1', NULL, 'grp_1', '1.0.0', 'sha256:1', 'Running', 0, '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("insert run");

    // Mismatched scope/target combinations must fail.
    assert!(conn
        .execute(
            "INSERT INTO execution_journal (journal_scope, run_id, change_id, entry_type, payload_json, prev_hash, entry_hash, recorded_at)
             VALUES ('GraphRun', NULL, 'chg_1', 'Bad', '{}', '0', '1', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    assert!(conn
        .execute(
            "INSERT INTO execution_journal (journal_scope, run_id, change_id, entry_type, payload_json, prev_hash, entry_hash, recorded_at)
             VALUES ('HarnessChange', 'run_1', NULL, 'Bad', '{}', '0', '1', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    assert!(conn
        .execute(
            "INSERT INTO execution_journal (journal_scope, run_id, change_id, entry_type, payload_json, prev_hash, entry_hash, recorded_at)
             VALUES ('GraphRun', 'run_1', 'chg_1', 'Both', '{}', '0', '1', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    assert!(conn
        .execute(
            "INSERT INTO execution_journal (journal_scope, run_id, change_id, entry_type, payload_json, prev_hash, entry_hash, recorded_at)
             VALUES ('HarnessChange', NULL, NULL, 'Neither', '{}', '0', '1', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    // Valid GraphRun and HarnessChange (ApplyIntent without GraphRun) both succeed.
    conn.execute(
        "INSERT INTO execution_journal (journal_scope, run_id, change_id, entry_type, payload_json, prev_hash, entry_hash, recorded_at)
         VALUES ('GraphRun', 'run_1', NULL, 'NodeStarted', '{}', '0', 'h1', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("valid GraphRun journal entry");

    conn.execute(
        "INSERT INTO execution_journal (journal_scope, run_id, change_id, entry_type, payload_json, prev_hash, entry_hash, recorded_at)
         VALUES ('HarnessChange', NULL, 'chg_1', 'ApplyIntent', '{}', 'h1', 'h2', '2026-11-25T00:00:00.000Z')",
        [],
    )
    .expect("valid HarnessChange journal entry");
}

#[test]
fn rev06_change_request_rejects_drafting_and_enforces_unique_and_transaction_rollback() {
    let (_dir, storage) = open_temp_storage();
    seed_project(&storage, "prj_1", "/workspaces/demo");

    let conn = storage.open_connection().expect("conn");

    // REV-06: 'Drafting' must be rejected by CHECK constraint.
    assert!(conn
        .execute(
            "INSERT INTO harness_change_requests (change_id, project_id, origin_type, approval_mode, status, prompt_or_summary, created_by, created_at, updated_at)
             VALUES ('chg_draft', 'prj_1', 'DirectEdit', 'DirectUserCommit', 'Drafting', 'Nope', 'cli', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    // UNIQUE constraint on projects.root_path must reject duplicates.
    assert!(conn
        .execute(
            "INSERT INTO projects (project_id, name, root_path, adapter_profile, status, created_at, updated_at)
             VALUES ('prj_dup', 'Dup', '/workspaces/demo', 'rust-sqlite', 'Active', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
            [],
        )
        .is_err());

    // Explicit BEGIN IMMEDIATE transaction rolls back completely on error.
    let tx_err = storage.in_immediate_transaction("rollback_test", |tx| {
        tx.execute(
            "INSERT INTO projects (project_id, name, root_path, adapter_profile, status, created_at, updated_at)
             VALUES ('prj_temp', 'Temp', '/workspaces/temp', 'rust-sqlite', 'Active', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
            [],
        )?;
        // Trigger duplicate root_path error inside same transaction.
        tx.execute(
            "INSERT INTO projects (project_id, name, root_path, adapter_profile, status, created_at, updated_at)
             VALUES ('prj_temp2', 'Temp2', '/workspaces/temp', 'rust-sqlite', 'Active', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
            [],
        )?;
        Ok(())
    });
    assert!(tx_err.is_err());

    let remaining: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM projects WHERE project_id = 'prj_temp'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(remaining, 0, "transaction must have rolled back prj_temp");

    // Verify PlatformApp wires cleanly over SqliteStorage + LocalFilesystemAdapter.
    let app = PlatformApp::new(Arc::new(storage), Arc::new(LocalFilesystemAdapter::new()));
    let status = app
        .get_storage_status(&RequestContext::for_cli("integration-test"))
        .expect("app storage status");
    assert_eq!(status.canonical_tables_present, 20);
}
