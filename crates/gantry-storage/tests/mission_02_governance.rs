use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gantry_adapters::LocalFilesystemAdapter;
use gantry_app::{
    AppError, AppResult, ApplyFaultHook, ApplyFaultPoint, ChangePlanOperationInput,
    CreateChangeRequestInput, CreateRollbackRequestInput, DenyApprovalCommand,
    GrantApprovalCommand, PlatformApi, PlatformApp, RegisterProjectRequest, RequestContext,
    SetChangePlanInput, StoragePort, UpdateProjectMetadataRequest,
};
use gantry_domain::{
    ApprovalMode, ApprovalRequestStatus, ChangeOperationKind, ChangeOrigin, ChangeRequestStatus,
    PlanOrigin, ProjectStatus, ValidationStatus,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};
use rusqlite::params;
use tempfile::TempDir;

const SAMPLE_MANIFEST: &str = r#"
schema_version = 1
id = "sample-harness"
name = "Sample Harness"
version = "1.0.0"
adapter_profile = "rust-sqlite"
protected_paths = [".gantry/harness.toml", ".gantry/policies/**"]
capabilities = ["toml-manifest", "markdown-skills"]
secret_refs = ["keychain://gantry/provider_ref"]
"#;

const SAMPLE_POLICY: &str = r#"
schema_version = 1
id = "core-governance"
version = "1.0.0"

[[path_rules]]
pattern = ".gantry/policies/**"
level = "Protected"
rationale = "Protect governance policies"

[approval]
require_explicit_gate_for_ai = true
require_explicit_gate_for_protected = true
allow_self_approval = false
approval_ttl_minutes = 60
"#;

const SAMPLE_VALIDATOR: &str = r#"
schema_version = 1
id = "schema-validator"
version = "1.0.0"
kind = "schema_check"
enabled = true
"#;

const SAMPLE_SKILL: &str = "---\nid: rust-review\nname: Rust Review\nversion: 1.0.0\nrefs:\n  - .gantry/docs/guide.md\n---\n# Rust Review\nCheck invariants.\n";
const SAMPLE_DOC: &str = "# Engineering Guide\nInitial baseline.\n";

fn setup_env() -> (TempDir, TempDir, Arc<SqliteStorage>, PlatformApp) {
    let db_dir = TempDir::new().expect("db temp dir");
    let proj_dir = TempDir::new().expect("project temp dir");
    seed_sample_harness(proj_dir.path());

    let db_path = db_dir.path().join("mission02.db");
    let storage =
        Arc::new(SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path)).expect("open"));
    let fs_adapter = Arc::new(LocalFilesystemAdapter::new());
    let app = PlatformApp::new(storage.clone(), fs_adapter);
    (db_dir, proj_dir, storage, app)
}

fn seed_sample_harness(root: &Path) {
    fs::create_dir_all(root.join(".gantry/policies")).expect("mkdir policies");
    fs::create_dir_all(root.join(".gantry/validators")).expect("mkdir validators");
    fs::create_dir_all(root.join(".gantry/skills")).expect("mkdir skills");
    fs::create_dir_all(root.join(".gantry/docs")).expect("mkdir docs");
    fs::write(root.join(".gantry/harness.toml"), SAMPLE_MANIFEST).expect("write manifest");
    fs::write(root.join(".gantry/policies/core.toml"), SAMPLE_POLICY).expect("write policy");
    fs::write(
        root.join(".gantry/validators/schema.toml"),
        SAMPLE_VALIDATOR,
    )
    .expect("write val");
    fs::write(root.join(".gantry/skills/review.md"), SAMPLE_SKILL).expect("write skill");
    fs::write(root.join(".gantry/docs/guide.md"), SAMPLE_DOC).expect("write doc");
}

struct SingleFaultHook {
    target: ApplyFaultPoint,
    fired: AtomicBool,
}

impl SingleFaultHook {
    fn new(target: ApplyFaultPoint) -> Self {
        Self {
            target,
            fired: AtomicBool::new(false),
        }
    }
}

impl ApplyFaultHook for SingleFaultHook {
    fn check(&self, point: ApplyFaultPoint) -> AppResult<()> {
        if point == self.target && !self.fired.swap(true, Ordering::SeqCst) {
            return Err(AppError::Filesystem {
                operation: format!("injected_fault_{point:?}"),
                message: format!("simulated crash at {point:?}"),
            });
        }
        Ok(())
    }
}

#[test]
fn upgrade_from_mission_01_v1_database_preserves_existing_data_and_applies_v2() {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("upgrade_v1_to_v2.db");

    // 1. Create a genuine Mission 01 v1 database.
    let v1 = SqliteStorage::open_and_migrate_up_to(DatabaseConfig::for_path(&db_path), 1)
        .expect("open at v1");
    let st_v1 = v1.get_storage_status().expect("v1 status");
    assert_eq!(st_v1.applied_migrations.len(), 1);
    assert_eq!(st_v1.applied_migrations[0].version, 1);

    // Insert a Mission 01 project row directly into v1.
    let conn = v1.open_connection().expect("conn");
    conn.execute(
        "INSERT INTO projects (project_id, name, root_path, adapter_profile, status, created_at, updated_at)
         VALUES ('prj_legacy_v1', 'Legacy V1', '/workspaces/v1', 'rust-sqlite', 'Active', '2026-11-25T00:00:00.000Z', '2026-11-25T00:00:00.000Z')",
        params![],
    )
    .expect("seed v1 project");
    drop(conn);

    // 2. Reopen with latest migrations (v1 -> v2).
    let v2 = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(&db_path)).expect("upgrade");
    let st_v2 = v2.get_storage_status().expect("v2 status");
    assert_eq!(st_v2.applied_migrations.len(), 2);
    assert_eq!(st_v2.applied_migrations[1].version, 2);
    assert_eq!(st_v2.canonical_tables_present, 20);
    assert!(st_v2.quick_check_ok);

    // Existing project row remains readable through Mission 02 repository queries.
    let list = v2.list_projects().expect("list after upgrade");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].project_id.as_str(), "prj_legacy_v1");
    assert_eq!(list[0].name, "Legacy V1");
}

#[test]
fn project_registry_lifecycle_duplicate_detection_and_unavailable_root_handling() {
    let (_db_dir, proj_dir, _storage, app) = setup_env();
    let ctx = RequestContext::for_cli("test-cli");
    let root_str = proj_dir.path().to_str().expect("utf8").to_string();

    let created = app
        .register_project(
            &ctx,
            RegisterProjectRequest {
                name: "Demo Project".into(),
                root_path: root_str.clone(),
                adapter_profile: "rust-sqlite".into(),
                description: "Initial".into(),
            },
        )
        .expect("register");
    assert_eq!(created.status, ProjectStatus::Active);
    assert!(created.root_available);

    // Duplicate registration (including alternate casing on Windows) must fail with Conflict.
    let dup = app.register_project(
        &ctx,
        RegisterProjectRequest {
            name: "Duplicate".into(),
            root_path: root_str.to_uppercase(),
            adapter_profile: "rust-sqlite".into(),
            description: String::new(),
        },
    );
    assert!(matches!(dup, Err(AppError::Conflict { .. })));

    // Update metadata without mutating root_path.
    let updated = app
        .update_project_metadata(
            &ctx,
            UpdateProjectMetadataRequest {
                project_id: created.project_id.clone(),
                name: Some("Demo Renamed".into()),
                adapter_profile: None,
                description: Some("Updated desc".into()),
            },
        )
        .expect("update");
    assert_eq!(updated.name, "Demo Renamed");
    assert_eq!(updated.root_path, created.root_path);

    // Archive preserves record and prevents new change requests.
    let archived = app
        .archive_project(&ctx, &created.project_id)
        .expect("archive");
    assert_eq!(archived.status, ProjectStatus::Archived);
    assert!(app
        .create_harness_change_request(
            &ctx,
            CreateChangeRequestInput {
                project_id: created.project_id.clone(),
                prompt_or_summary: "Blocked on archived".into(),
                origin: ChangeOrigin::AiNaturalLanguage,
                requested_approval_mode: None,
            }
        )
        .is_err());

    // Reactivate restores Active state.
    let active = app
        .reactivate_project(&ctx, &created.project_id)
        .expect("reactivate");
    assert_eq!(active.status, ProjectStatus::Active);

    // Scan succeeds, then removing root shows root_available=false without deleting registry record.
    let scan = app
        .scan_project_harness(&ctx, &created.project_id)
        .expect("scan");
    assert_eq!(scan.status, ValidationStatus::Pass);
    assert_eq!(scan.artifact_count, 5);

    drop(proj_dir);
    let fetched = app
        .get_project(&ctx, &created.project_id)
        .expect("registry record preserved when root missing");
    assert!(!fetched.root_available);
    assert!(app.scan_project_harness(&ctx, &created.project_id).is_err());
    // Last known good artifact index is preserved after failed scan!
    let preserved = app
        .list_harness_artifacts(&ctx, &created.project_id)
        .expect("preserved index");
    assert_eq!(preserved.len(), 5);
}

#[test]
fn full_change_governance_approval_toctou_policy_weakening_and_rollback_flow() {
    let (_db_dir, proj_dir, storage, app) = setup_env();
    let ctx = RequestContext::for_gui("test-gui");

    let proj = app
        .register_project(
            &ctx,
            RegisterProjectRequest {
                name: "Gov Proj".into(),
                root_path: proj_dir.path().to_str().expect("utf8").into(),
                adapter_profile: "rust-sqlite".into(),
                description: String::new(),
            },
        )
        .expect("register");
    let scan = app
        .scan_project_harness(&ctx, &proj.project_id)
        .expect("scan");
    assert_eq!(scan.status, ValidationStatus::Pass);

    // 1. Policy weakening attempt MUST fail validation and block approval/apply.
    let weak_req = app
        .create_harness_change_request(
            &ctx,
            CreateChangeRequestInput {
                project_id: proj.project_id.clone(),
                prompt_or_summary: "Disable schema validator".into(),
                origin: ChangeOrigin::AiNaturalLanguage,
                requested_approval_mode: None,
            },
        )
        .expect("create weak req");
    let weak_val_content = SAMPLE_VALIDATOR.replace("enabled = true", "enabled = false");
    app.set_change_plan(
        &ctx,
        SetChangePlanInput {
            change_id: weak_req.change_id.clone(),
            plan_origin: PlanOrigin::Manual,
            operations: vec![ChangePlanOperationInput {
                relative_path: ".gantry/validators/schema.toml".into(),
                operation: ChangeOperationKind::Modify,
                proposed_content: Some(weak_val_content),
                rationale: "Attempt disable".into(),
            }],
        },
    )
    .expect("set weak plan");
    let weak_val = app
        .validate_harness_change_request(&ctx, &weak_req.change_id)
        .expect("validate weak");
    assert_eq!(weak_val.status, ValidationStatus::Fail);
    assert!(weak_val
        .diagnostics
        .iter()
        .any(|d| d.code == "POLICY_WEAKENING_VALIDATOR_DISABLED"));
    let weak_detail = app
        .get_harness_change_request(&ctx, &weak_req.change_id)
        .expect("weak detail");
    assert_eq!(
        weak_detail.summary.status,
        ChangeRequestStatus::ValidationFailed
    );
    assert!(weak_detail.approvals.is_empty());

    // 2. Valid multi-op ChangeRequest (Create + Modify) -> Diff -> Validate -> GrantApproval -> Apply.
    let req = app
        .create_harness_change_request(
            &ctx,
            CreateChangeRequestInput {
                project_id: proj.project_id.clone(),
                prompt_or_summary: "Add release guide and update engineering guide".into(),
                origin: ChangeOrigin::AiNaturalLanguage,
                requested_approval_mode: None,
            },
        )
        .expect("create change");

    let planned = app
        .set_change_plan(
            &ctx,
            SetChangePlanInput {
                change_id: req.change_id.clone(),
                plan_origin: PlanOrigin::Manual,
                operations: vec![
                    ChangePlanOperationInput {
                        relative_path: ".gantry/docs/release.md".into(),
                        operation: ChangeOperationKind::Create,
                        proposed_content: Some("# Release Guide\nv1\n".into()),
                        rationale: "Add release guide".into(),
                    },
                    ChangePlanOperationInput {
                        relative_path: ".gantry/docs/guide.md".into(),
                        operation: ChangeOperationKind::Modify,
                        proposed_content: Some("# Engineering Guide\nUpdated v2.\n".into()),
                        rationale: "Update guide".into(),
                    },
                ],
            },
        )
        .expect("set plan");
    assert_eq!(planned.summary.status, ChangeRequestStatus::Planned);
    assert_eq!(planned.summary.plan_origin, PlanOrigin::Manual);
    let plan_hash = planned.summary.plan_hash.clone().expect("plan hash");

    let diff = app
        .get_change_plan_diff(&ctx, &req.change_id)
        .expect("diff");
    assert_eq!(diff.files.len(), 2);
    assert!(diff.files[1].unified_diff.contains("-Initial baseline."));
    assert!(diff.files[1].unified_diff.contains("+Updated v2."));

    // Unapproved apply must fail.
    assert!(matches!(
        app.apply_approved_harness_change(&ctx, &req.change_id),
        Err(AppError::ApprovalError { .. })
    ));

    let val = app
        .validate_harness_change_request(&ctx, &req.change_id)
        .expect("validate");
    assert_eq!(val.status, ValidationStatus::Pass);

    let detail_pending = app
        .get_harness_change_request(&ctx, &req.change_id)
        .expect("detail pending");
    assert_eq!(
        detail_pending.summary.status,
        ChangeRequestStatus::PendingApproval
    );
    let apr = &detail_pending.approvals[0];
    assert_eq!(apr.bound_hash, plan_hash);

    // Wrong hash grant must fail.
    assert!(app
        .grant_approval(
            &ctx,
            GrantApprovalCommand {
                approval_id: apr.approval_id.clone(),
                expected_bound_hash: "wrong_hash".into(),
                approval_mode: ApprovalMode::ExplicitGate,
                rationale: "Bad hash".into(),
            }
        )
        .is_err());

    // Valid GrantApproval succeeds.
    let granted = app
        .grant_approval(
            &ctx,
            GrantApprovalCommand {
                approval_id: apr.approval_id.clone(),
                expected_bound_hash: plan_hash.clone(),
                approval_mode: ApprovalMode::ExplicitGate,
                rationale: "Reviewed diff and checks".into(),
            },
        )
        .expect("grant approval");
    assert_eq!(granted.status, ApprovalRequestStatus::Approved);
    assert_eq!(granted.decisions.len(), 1);

    // Simulate lock conflict from another process/client.
    let lock_key = format!("project:{}:harness", proj.project_id);
    storage
        .acquire_execution_lock(
            &lock_key,
            Some(&proj.project_id),
            "other-worker",
            60,
            &gantry_domain::UtcTimestamp::now().to_rfc3339_utc(),
        )
        .expect("lock by other");
    assert!(matches!(
        app.apply_approved_harness_change(&ctx, &req.change_id),
        Err(AppError::Conflict { .. })
    ));
    storage
        .release_execution_lock(&lock_key, "other-worker")
        .expect("release lock");

    // Apply succeeds cleanly.
    let applied = app
        .apply_approved_harness_change(&ctx, &req.change_id)
        .expect("apply");
    assert_eq!(applied.status, ChangeRequestStatus::Applied);
    assert_eq!(applied.applied_count, 2);
    assert_eq!(
        fs::read_to_string(proj_dir.path().join(".gantry/docs/release.md")).expect("read created"),
        "# Release Guide\nv1\n"
    );
    assert_eq!(
        fs::read_to_string(proj_dir.path().join(".gantry/docs/guide.md")).expect("read modified"),
        "# Engineering Guide\nUpdated v2.\n"
    );

    // 3. Governed Rollback Change Request (REV-10).
    let rollback = app
        .create_rollback_change_request(
            &ctx,
            CreateRollbackRequestInput {
                source_change_id: req.change_id.clone(),
                rationale: "Revert to baseline".into(),
            },
        )
        .expect("create rollback");
    assert_eq!(rollback.summary.origin, ChangeOrigin::Rollback);
    assert_eq!(rollback.summary.plan_origin, PlanOrigin::RollbackGenerated);
    assert_eq!(
        rollback.summary.rollback_source_change_id.as_ref(),
        Some(&req.change_id)
    );
    assert_eq!(rollback.summary.status, ChangeRequestStatus::Planned);
    assert_eq!(rollback.items.len(), 2);

    // Rollback must still pass validation + ExplicitGate approval before apply.
    let rb_val = app
        .validate_harness_change_request(&ctx, &rollback.summary.change_id)
        .expect("validate rollback");
    assert_eq!(rb_val.status, ValidationStatus::Pass);
    let rb_detail = app
        .get_harness_change_request(&ctx, &rollback.summary.change_id)
        .expect("rb detail");
    let rb_apr = &rb_detail.approvals[0];
    app.grant_approval(
        &ctx,
        GrantApprovalCommand {
            approval_id: rb_apr.approval_id.clone(),
            expected_bound_hash: rb_apr.bound_hash.clone(),
            approval_mode: ApprovalMode::ExplicitGate,
            rationale: "Approve rollback".into(),
        },
    )
    .expect("grant rollback");

    let rb_applied = app
        .apply_approved_harness_change(&ctx, &rollback.summary.change_id)
        .expect("apply rollback");
    assert_eq!(rb_applied.status, ChangeRequestStatus::Applied);
    assert!(!proj_dir.path().join(".gantry/docs/release.md").exists());
    assert_eq!(
        fs::read_to_string(proj_dir.path().join(".gantry/docs/guide.md")).expect("restored"),
        SAMPLE_DOC
    );

    // 4. DenyApproval workflow verification.
    let deny_req = app
        .create_harness_change_request(
            &ctx,
            CreateChangeRequestInput {
                project_id: proj.project_id.clone(),
                prompt_or_summary: "Change to reject".into(),
                origin: ChangeOrigin::AiNaturalLanguage,
                requested_approval_mode: None,
            },
        )
        .expect("create deny req");
    app.set_change_plan(
        &ctx,
        SetChangePlanInput {
            change_id: deny_req.change_id.clone(),
            plan_origin: PlanOrigin::Manual,
            operations: vec![ChangePlanOperationInput {
                relative_path: ".gantry/docs/rejected.md".into(),
                operation: ChangeOperationKind::Create,
                proposed_content: Some("# Nope\n".into()),
                rationale: "Test deny".into(),
            }],
        },
    )
    .expect("plan deny");
    app.validate_harness_change_request(&ctx, &deny_req.change_id)
        .expect("val deny");
    let d_detail = app
        .get_harness_change_request(&ctx, &deny_req.change_id)
        .expect("deny detail");
    let d_apr = &d_detail.approvals[0];
    let denied = app
        .deny_approval(
            &ctx,
            DenyApprovalCommand {
                approval_id: d_apr.approval_id.clone(),
                expected_bound_hash: d_apr.bound_hash.clone(),
                rationale: "Not needed".into(),
            },
        )
        .expect("deny");
    assert_eq!(denied.status, ApprovalRequestStatus::Rejected);

    // 5. TOCTOU: mutating disk after approval must block apply with StaleConflict.
    let toctou_req = app
        .create_harness_change_request(
            &ctx,
            CreateChangeRequestInput {
                project_id: proj.project_id.clone(),
                prompt_or_summary: "TOCTOU test".into(),
                origin: ChangeOrigin::AiNaturalLanguage,
                requested_approval_mode: None,
            },
        )
        .expect("create toctou");
    app.set_change_plan(
        &ctx,
        SetChangePlanInput {
            change_id: toctou_req.change_id.clone(),
            plan_origin: PlanOrigin::Manual,
            operations: vec![ChangePlanOperationInput {
                relative_path: ".gantry/docs/guide.md".into(),
                operation: ChangeOperationKind::Modify,
                proposed_content: Some("# Changed\n".into()),
                rationale: "TOCTOU".into(),
            }],
        },
    )
    .expect("plan toctou");
    app.validate_harness_change_request(&ctx, &toctou_req.change_id)
        .expect("val toctou");
    let t_detail = app
        .get_harness_change_request(&ctx, &toctou_req.change_id)
        .expect("toctou detail");
    let t_apr = &t_detail.approvals[0];
    app.grant_approval(
        &ctx,
        GrantApprovalCommand {
            approval_id: t_apr.approval_id.clone(),
            expected_bound_hash: t_apr.bound_hash.clone(),
            approval_mode: ApprovalMode::ExplicitGate,
            rationale: "Approved before external edit".into(),
        },
    )
    .expect("grant toctou");
    fs::write(
        proj_dir.path().join(".gantry/docs/guide.md"),
        "# External Drift\n",
    )
    .expect("external edit");
    assert!(matches!(
        app.apply_approved_harness_change(&ctx, &toctou_req.change_id),
        Err(AppError::Conflict { .. })
    ));

    // Audit trail recorded all major transitions.
    let audit = app
        .list_audit_events(&ctx, Some(&proj.project_id), 100)
        .expect("audit");
    assert!(audit.len() >= 10);
}

#[test]
fn crash_recovery_fault_injection_covers_all_9_durable_boundaries() {
    let all_points = [
        ApplyFaultPoint::BeforeStaging,
        ApplyFaultPoint::AfterStagingNewFile,
        ApplyFaultPoint::AfterBackupCreation,
        ApplyFaultPoint::AfterApplyIntentJournal,
        ApplyFaultPoint::AfterFirstOperation,
        ApplyFaultPoint::AfterDestinationReplaceBeforeComplete,
        ApplyFaultPoint::AfterDeleteBeforeComplete,
        ApplyFaultPoint::DuringReverseRollback,
        ApplyFaultPoint::DuringRollbackFinalization,
    ];

    for point in all_points {
        let (_db_dir, proj_dir, _storage, app) = setup_env();
        let ctx = RequestContext::for_cli("fault-test");

        // Add an extra doc so we can exercise Create + Modify + Delete in one plan.
        let extra_doc_content = "# Deletable Doc\nOriginal bytes.\n";
        fs::write(
            proj_dir.path().join(".gantry/docs/obsolete.md"),
            extra_doc_content,
        )
        .expect("seed obsolete");

        let proj = app
            .register_project(
                &ctx,
                RegisterProjectRequest {
                    name: format!("Fault {point:?}"),
                    root_path: proj_dir.path().to_str().expect("utf8").into(),
                    adapter_profile: "rust-sqlite".into(),
                    description: String::new(),
                },
            )
            .expect("register");
        app.scan_project_harness(&ctx, &proj.project_id)
            .expect("scan");

        let req = app
            .create_harness_change_request(
                &ctx,
                CreateChangeRequestInput {
                    project_id: proj.project_id.clone(),
                    prompt_or_summary: format!("Fault test {point:?}"),
                    origin: ChangeOrigin::AiNaturalLanguage,
                    requested_approval_mode: None,
                },
            )
            .expect("create");

        app.set_change_plan(
            &ctx,
            SetChangePlanInput {
                change_id: req.change_id.clone(),
                plan_origin: PlanOrigin::Manual,
                operations: vec![
                    ChangePlanOperationInput {
                        relative_path: ".gantry/docs/guide.md".into(),
                        operation: ChangeOperationKind::Modify,
                        proposed_content: Some("# Guide v2\n".into()),
                        rationale: "Op 1 modify".into(),
                    },
                    ChangePlanOperationInput {
                        relative_path: ".gantry/docs/obsolete.md".into(),
                        operation: ChangeOperationKind::Delete,
                        proposed_content: None,
                        rationale: "Op 2 delete".into(),
                    },
                    ChangePlanOperationInput {
                        relative_path: ".gantry/docs/added.md".into(),
                        operation: ChangeOperationKind::Create,
                        proposed_content: Some("# Added\n".into()),
                        rationale: "Op 3 create".into(),
                    },
                ],
            },
        )
        .expect("plan");

        app.validate_harness_change_request(&ctx, &req.change_id)
            .expect("validate");
        let detail = app
            .get_harness_change_request(&ctx, &req.change_id)
            .expect("detail");
        let apr = &detail.approvals[0];
        app.grant_approval(
            &ctx,
            GrantApprovalCommand {
                approval_id: apr.approval_id.clone(),
                expected_bound_hash: apr.bound_hash.clone(),
                approval_mode: ApprovalMode::ExplicitGate,
                rationale: "Approve for fault injection".into(),
            },
        )
        .expect("grant");

        // Trigger the fault point (for rollback faults, wrap a composite fault hook).
        let apply_res = match point {
            ApplyFaultPoint::DuringReverseRollback
            | ApplyFaultPoint::DuringRollbackFinalization => {
                struct TriggerThenRollbackFault {
                    rollback_point: ApplyFaultPoint,
                    triggered_apply: AtomicBool,
                    triggered_rb: AtomicBool,
                }
                impl ApplyFaultHook for TriggerThenRollbackFault {
                    fn check(&self, p: ApplyFaultPoint) -> AppResult<()> {
                        if p == ApplyFaultPoint::AfterFirstOperation
                            && !self.triggered_apply.swap(true, Ordering::SeqCst)
                        {
                            return Err(AppError::Filesystem {
                                operation: "trigger_apply_fail".into(),
                                message: "trigger rollback".into(),
                            });
                        }
                        if p == self.rollback_point
                            && !self.triggered_rb.swap(true, Ordering::SeqCst)
                        {
                            return Err(AppError::Filesystem {
                                operation: format!("rb_fault_{p:?}"),
                                message: "simulated rollback crash".into(),
                            });
                        }
                        Ok(())
                    }
                }
                let hook = TriggerThenRollbackFault {
                    rollback_point: point,
                    triggered_apply: AtomicBool::new(false),
                    triggered_rb: AtomicBool::new(false),
                };
                app.apply_approved_harness_change_with_fault_hook(&ctx, &req.change_id, &hook)
            }
            _ => {
                let hook = SingleFaultHook::new(point);
                app.apply_approved_harness_change_with_fault_hook(&ctx, &req.change_id, &hook)
            }
        };

        assert!(
            apply_res.is_err(),
            "expected fault at {point:?} to return Err"
        );

        let status_after_crash = app
            .get_change_apply_status(&ctx, &req.change_id)
            .expect("status after crash");
        assert_ne!(
            status_after_crash.status,
            ChangeRequestStatus::Applied,
            "partial/faulted apply at {point:?} must never report Applied"
        );

        // For rollback crash points, verify NeedsIntervention was raised and inspectable.
        if matches!(
            point,
            ApplyFaultPoint::DuringReverseRollback | ApplyFaultPoint::DuringRollbackFinalization
        ) {
            assert!(
                status_after_crash.requires_intervention,
                "expected requires_intervention at {point:?}"
            );
            let inspection = app
                .inspect_harness_recovery(&ctx, Some(&proj.project_id))
                .expect("inspect recovery");
            assert_eq!(inspection.candidates.len(), 1);
        }

        // Run idempotent recovery twice and confirm clean pre-image restoration.
        let rec1 = app
            .recover_harness_change(&ctx, &req.change_id)
            .expect("recover 1");
        let rec2 = app
            .recover_harness_change(&ctx, &req.change_id)
            .expect("recover 2 (idempotent)");
        assert_eq!(rec1.status, rec2.status);
        assert!(
            !rec2.requires_intervention,
            "failed to clear intervention at {point:?}"
        );

        // Verify disk files match original pre-image state!
        assert_eq!(
            fs::read_to_string(proj_dir.path().join(".gantry/docs/guide.md")).expect("guide"),
            SAMPLE_DOC,
            "guide.md mismatch after recovery for {point:?}"
        );
        assert_eq!(
            fs::read_to_string(proj_dir.path().join(".gantry/docs/obsolete.md")).expect("obsolete"),
            extra_doc_content,
            "obsolete.md mismatch after recovery for {point:?}"
        );
        assert!(
            !proj_dir.path().join(".gantry/docs/added.md").exists(),
            "added.md should not exist after recovery for {point:?}"
        );
    }
}
