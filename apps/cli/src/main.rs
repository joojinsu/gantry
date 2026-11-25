use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use gantry_adapters::{LocalFilesystemAdapter, LocalPathsAdapter};
use gantry_app::{
    AppError, AppResult, ChangePlanOperationInput, CreateChangeRequestInput,
    CreateRollbackRequestInput, DenyApprovalCommand, GrantApprovalCommand, PlatformApi,
    PlatformApp, RegisterProjectRequest, RequestContext, SetChangePlanInput,
    UpdateProjectMetadataRequest,
};
use gantry_domain::{
    ApprovalMode, ApprovalRequestId, ChangeOperationKind, ChangeOrigin, ChangeRequestId,
    HarnessSnapshotId, PlanOrigin, ProjectId,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};

#[derive(Debug, Parser)]
#[command(
    name = "gantry",
    version,
    about = "Gantry Engineering Platform CLI (Project Registry, Harness Core & Change Governance)"
)]
struct Cli {
    /// Optional path to the SQLite runtime database (defaults to platform local DB path).
    #[arg(long, global = true, value_name = "PATH")]
    db: Option<PathBuf>,

    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Inspect Engineering Platform runtime metadata.
    Platform {
        #[command(subcommand)]
        action: PlatformSubcommand,
    },
    /// Inspect SQLite storage health and migrations.
    Storage {
        #[command(subcommand)]
        action: StorageSubcommand,
    },
    /// Register, inspect, update, archive, and scan local projects.
    Project {
        #[command(subcommand)]
        action: ProjectSubcommand,
    },
    /// Inspect and validate a project's Harness artifacts and snapshots.
    Harness {
        #[command(subcommand)]
        action: HarnessSubcommand,
    },
    /// Manage governed Harness change requests, plans, diffs, validation, apply, and rollback.
    Change {
        #[command(subcommand)]
        action: ChangeSubcommand,
    },
    /// Grant or deny hash-bound approval requests (REV-02 canonical commands).
    Approval {
        #[command(subcommand)]
        action: ApprovalSubcommand,
    },
}

#[derive(Debug, Subcommand)]
enum PlatformSubcommand {
    Info,
}

#[derive(Debug, Subcommand)]
enum StorageSubcommand {
    Status,
}

#[derive(Debug, Subcommand)]
enum ProjectSubcommand {
    /// Register a local project directory.
    Register {
        path: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "generic")]
        adapter: String,
        #[arg(long, default_value = "")]
        description: String,
    },
    /// List registered projects.
    List,
    /// Show detailed metadata for a registered project.
    Show { project_id: String },
    /// Update mutable project metadata (does not mutate registered root).
    Update {
        project_id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        adapter: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Archive a registered project while preserving history.
    Archive { project_id: String },
    /// Reactivate an archived project.
    Reactivate { project_id: String },
    /// Scan and index the project's Harness artifacts safely.
    Scan { project_id: String },
}

#[derive(Debug, Subcommand)]
enum HarnessSubcommand {
    /// Show Harness overview for a project.
    Overview { project_id: String },
    /// List indexed Harness artifacts for a project.
    Artifacts { project_id: String },
    /// Read a specific Harness artifact with parsed metadata and diagnostics.
    Artifact {
        project_id: String,
        relative_path: String,
    },
    /// Validate a project's live Harness files deterministically.
    Validate { project_id: String },
    /// Inspect an immutable Harness snapshot by ID.
    Snapshot { snapshot_id: String },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliChangeOrigin {
    DirectEdit,
    AiNaturalLanguage,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPlanOrigin {
    Manual,
    Imported,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliApprovalMode {
    DirectUserCommit,
    ExplicitGate,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliOpKind {
    Create,
    Modify,
    Delete,
}

#[derive(Debug, Subcommand)]
enum ChangeSubcommand {
    /// Submit a Harness change request (natural language or direct edit).
    Create {
        project_id: String,
        #[arg(long)]
        prompt: String,
        #[arg(long, value_enum, default_value_t = CliChangeOrigin::AiNaturalLanguage)]
        origin: CliChangeOrigin,
    },
    /// List change requests (optionally filtered by project).
    List {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Show full change request detail including items, validation, approvals, and journal.
    Show { change_id: String },
    /// Attach a structured/manual plan (either single op flags or JSON plan file).
    Plan {
        change_id: String,
        #[arg(long, value_enum, default_value_t = CliPlanOrigin::Manual)]
        plan_origin: CliPlanOrigin,
        /// Optional JSON file containing an array of ChangePlanOperationInput objects.
        #[arg(long)]
        plan_file: Option<PathBuf>,
        #[arg(long)]
        path: Option<String>,
        #[arg(long, value_enum)]
        op: Option<CliOpKind>,
        #[arg(long)]
        content_file: Option<PathBuf>,
        #[arg(long)]
        content: Option<String>,
        #[arg(long, default_value = "Manual Harness update")]
        rationale: String,
    },
    /// Show deterministic diff and hashes for a planned change request.
    Diff { change_id: String },
    /// Validate proposed complete Harness state and create hash-bound approval request on pass/warn.
    Validate { change_id: String },
    /// Apply an approved, still-current Harness change safely.
    Apply { change_id: String },
    /// Create a new governed rollback ChangeRequest from an Applied change (REV-10).
    Rollback {
        source_change_id: String,
        #[arg(long, default_value = "Rollback requested via CLI")]
        rationale: String,
    },
    /// Show apply/rollback status and journal entries.
    Status { change_id: String },
    /// Inspect interrupted or intervention-flagged Harness changes.
    Recovery {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Execute idempotent recovery for a Harness change.
    Recover { change_id: String },
    /// Show immutable audit events.
    Audit {
        #[arg(long)]
        project_id: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
}

#[derive(Debug, Subcommand)]
enum ApprovalSubcommand {
    /// REV-02 canonical GrantApproval command bound to exact plan hash.
    Grant {
        approval_id: String,
        #[arg(long)]
        bound_hash: String,
        #[arg(long, value_enum, default_value_t = CliApprovalMode::ExplicitGate)]
        mode: CliApprovalMode,
        #[arg(long)]
        rationale: String,
    },
    /// REV-02 canonical DenyApproval command bound to exact plan hash.
    Deny {
        approval_id: String,
        #[arg(long)]
        bound_hash: String,
        #[arg(long)]
        rationale: String,
    },
}

fn compose_app(db_override: Option<PathBuf>) -> AppResult<PlatformApp> {
    let db_path = LocalPathsAdapter::resolve_database_path(db_override)?;
    let storage = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path))?;
    let fs_adapter = LocalFilesystemAdapter::new();
    Ok(PlatformApp::new(Arc::new(storage), Arc::new(fs_adapter)))
}

fn to_json<T: serde::Serialize>(val: &T) -> String {
    serde_json::to_string_pretty(val).expect("DTO is JSON-serializable")
}

fn run(cli: Cli) -> AppResult<String> {
    let app = compose_app(cli.db)?;
    let ctx = RequestContext::for_cli("gantry-cli");

    match cli.command {
        TopCommand::Platform {
            action: PlatformSubcommand::Info,
        } => {
            let info = app.get_platform_info(&ctx)?;
            if cli.json {
                Ok(to_json(&info))
            } else {
                Ok(format!(
                    "Product: {}\nVersion: {}\nPackage Prefix: {}\nExecution Mode: {}\nCanonical Tables: {}\nLayers:\n  - {}\nServer Time (UTC): {}",
                    info.product_name,
                    info.version,
                    info.package_prefix,
                    info.execution_mode,
                    info.canonical_table_count,
                    info.architecture_layers.join("\n  - "),
                    info.server_time_utc,
                ))
            }
        }
        TopCommand::Storage {
            action: StorageSubcommand::Status,
        } => {
            let status = app.get_storage_status(&ctx)?;
            if cli.json {
                Ok(to_json(&status))
            } else {
                let migrations = status
                    .applied_migrations
                    .iter()
                    .map(|m| format!("v{} ({})", m.version, m.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!(
                    "Driver: {}\nDatabase Path: {}\nJournal Mode: {}\nForeign Keys Enabled: {}\nBusy Timeout (ms): {}\nQuick Check OK: {}\nCanonical Tables: {}/{}\nMissing Tables: {}\nApplied Migrations: {}\nChecked At (UTC): {}",
                    status.driver,
                    status.database_path,
                    status.journal_mode,
                    status.foreign_keys_enabled,
                    status.busy_timeout_ms,
                    status.quick_check_ok,
                    status.canonical_tables_present,
                    status.canonical_tables_expected,
                    if status.missing_tables.is_empty() {
                        "none".to_string()
                    } else {
                        status.missing_tables.join(", ")
                    },
                    migrations,
                    status.checked_at_utc,
                ))
            }
        }
        TopCommand::Project { action } => match action {
            ProjectSubcommand::Register {
                path,
                name,
                adapter,
                description,
            } => {
                let derived_name = name.unwrap_or_else(|| {
                    PathBuf::from(&path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("project")
                        .to_string()
                });
                let rec = app.register_project(
                    &ctx,
                    RegisterProjectRequest {
                        name: derived_name,
                        root_path: path,
                        adapter_profile: adapter,
                        description,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&rec))
                } else {
                    Ok(format!(
                        "Registered Project: {} ({})\nRoot: {}\nAdapter: {}\nStatus: {:?}",
                        rec.name,
                        rec.project_id,
                        rec.display_root_path,
                        rec.adapter_profile,
                        rec.status
                    ))
                }
            }
            ProjectSubcommand::List => {
                let projects = app.list_projects(&ctx)?;
                if cli.json {
                    Ok(to_json(&projects))
                } else if projects.is_empty() {
                    Ok("No registered projects.".to_string())
                } else {
                    Ok(projects
                        .iter()
                        .map(|p| {
                            format!(
                                "{} | {} | {:?} | avail={} | health={:?} | {}",
                                p.project_id,
                                p.name,
                                p.status,
                                p.root_available,
                                p.harness_health,
                                p.display_root_path
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            ProjectSubcommand::Show { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let rec = app.get_project(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&rec))
                } else {
                    Ok(format!(
                        "Project: {} ({})\nRoot: {}\nAvailable: {}\nStatus: {:?}\nAdapter: {}\nLast Scan: {:?} ({:?})\nHealth: {:?}",
                        rec.name,
                        rec.project_id,
                        rec.display_root_path,
                        rec.root_available,
                        rec.status,
                        rec.adapter_profile,
                        rec.last_scan_status,
                        rec.last_scan_at,
                        rec.harness_health
                    ))
                }
            }
            ProjectSubcommand::Update {
                project_id,
                name,
                adapter,
                description,
            } => {
                let pid = ProjectId::parse(project_id)?;
                let rec = app.update_project_metadata(
                    &ctx,
                    UpdateProjectMetadataRequest {
                        project_id: pid,
                        name,
                        adapter_profile: adapter,
                        description,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&rec))
                } else {
                    Ok(format!("Updated project {} ({})", rec.name, rec.project_id))
                }
            }
            ProjectSubcommand::Archive { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let rec = app.archive_project(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&rec))
                } else {
                    Ok(format!(
                        "Archived project {} (history preserved)",
                        rec.project_id
                    ))
                }
            }
            ProjectSubcommand::Reactivate { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let rec = app.reactivate_project(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&rec))
                } else {
                    Ok(format!("Reactivated project {}", rec.project_id))
                }
            }
            ProjectSubcommand::Scan { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let scan = app.scan_project_harness(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&scan))
                } else {
                    Ok(format!(
                        "Scan {} completed: {:?}\nSnapshot: {:?}\nArtifacts: {}\nWarnings: {}, Errors: {}\nDigest: {}",
                        scan.scan_id,
                        scan.status,
                        scan.snapshot_id,
                        scan.artifact_count,
                        scan.warning_count,
                        scan.error_count,
                        scan.content_digest
                    ))
                }
            }
        },
        TopCommand::Harness { action } => match action {
            HarnessSubcommand::Overview { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let ov = app.get_harness_overview(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&ov))
                } else {
                    Ok(format!(
                        "Harness Overview for {} ({})\nManifest Present: {} (v{:?})\nValidation: {:?}\nArtifacts: total={} (manifest={}, policy={}, validator={}, skill={}, doc={})",
                        ov.project.name,
                        ov.project.project_id,
                        ov.manifest_present,
                        ov.manifest_version,
                        ov.latest_validation_status,
                        ov.artifact_counts.total,
                        ov.artifact_counts.manifest,
                        ov.artifact_counts.policy,
                        ov.artifact_counts.validator,
                        ov.artifact_counts.skill,
                        ov.artifact_counts.reference_doc
                    ))
                }
            }
            HarnessSubcommand::Artifacts { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let list = app.list_harness_artifacts(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&list))
                } else if list.is_empty() {
                    Ok(
                        "No indexed Harness artifacts. Run `gantry project scan <project-id>`."
                            .into(),
                    )
                } else {
                    Ok(list
                        .iter()
                        .map(|a| {
                            format!(
                                "{:?} | {:?} | {} | sha256:{}",
                                a.kind,
                                a.protection_level,
                                a.relative_path,
                                &a.content_sha256[..12.min(a.content_sha256.len())]
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            HarnessSubcommand::Artifact {
                project_id,
                relative_path,
            } => {
                let pid = ProjectId::parse(project_id)?;
                let detail = app.get_harness_artifact(&ctx, &pid, &relative_path)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Path: {}\nKind: {:?} | Protection: {:?} | Drifted: {}\nSHA-256: {}\nDiagnostics: {}\n---\n{}",
                        detail.summary.relative_path,
                        detail.summary.kind,
                        detail.summary.protection_level,
                        detail.drifted,
                        detail.summary.content_sha256,
                        detail.diagnostics.len(),
                        detail.source_text
                    ))
                }
            }
            HarnessSubcommand::Validate { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let val = app.validate_harness(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&val))
                } else {
                    Ok(format!(
                        "Validation {}: {:?} ({} diagnostics)\nDigest: {}",
                        val.report_id,
                        val.status,
                        val.diagnostics.len(),
                        val.content_digest
                    ))
                }
            }
            HarnessSubcommand::Snapshot { snapshot_id } => {
                let sid = HarnessSnapshotId::parse(snapshot_id)?;
                let snap = app.get_harness_snapshot(&ctx, &sid)?;
                if cli.json {
                    Ok(to_json(&snap))
                } else {
                    Ok(format!(
                        "Snapshot {} (project {})\nManifest Version: {}\nArtifacts: {}\nDigest: {}\nCreated: {}",
                        snap.snapshot_id,
                        snap.project_id,
                        snap.manifest_version,
                        snap.artifact_count,
                        snap.content_digest,
                        snap.created_at
                    ))
                }
            }
        },
        TopCommand::Change { action } => match action {
            ChangeSubcommand::Create {
                project_id,
                prompt,
                origin,
            } => {
                let pid = ProjectId::parse(project_id)?;
                let rec = app.create_harness_change_request(
                    &ctx,
                    CreateChangeRequestInput {
                        project_id: pid,
                        prompt_or_summary: prompt,
                        origin: match origin {
                            CliChangeOrigin::DirectEdit => ChangeOrigin::DirectEdit,
                            CliChangeOrigin::AiNaturalLanguage => ChangeOrigin::AiNaturalLanguage,
                        },
                        requested_approval_mode: None,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&rec))
                } else {
                    Ok(format!(
                        "Created ChangeRequest {} ({:?}, origin={:?}, approval_mode={:?})",
                        rec.change_id, rec.status, rec.origin, rec.approval_mode
                    ))
                }
            }
            ChangeSubcommand::List { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let list = app.list_harness_change_requests(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&list))
                } else if list.is_empty() {
                    Ok("No change requests found.".to_string())
                } else {
                    Ok(list
                        .iter()
                        .map(|c| {
                            format!(
                                "{} | {:?} | plan_origin={} v{} | {}",
                                c.change_id,
                                c.status,
                                c.plan_origin,
                                c.plan_version,
                                c.prompt_or_summary
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            ChangeSubcommand::Show { change_id } => {
                let cid = ChangeRequestId::parse(change_id)?;
                let detail = app.get_harness_change_request(&ctx, &cid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "ChangeRequest: {}\nProject: {}\nStatus: {:?} | Plan Origin: {} (v{})\nPlan Hash: {:?}\nValidation: {:?}\nItems: {} | Approvals: {} | Journal: {}",
                        detail.summary.change_id,
                        detail.summary.project_id,
                        detail.summary.status,
                        detail.summary.plan_origin,
                        detail.summary.plan_version,
                        detail.summary.plan_hash,
                        detail.summary.validation_status,
                        detail.items.len(),
                        detail.approvals.len(),
                        detail.journal_entries.len()
                    ))
                }
            }
            ChangeSubcommand::Plan {
                change_id,
                plan_origin,
                plan_file,
                path,
                op,
                content_file,
                content,
                rationale,
            } => {
                let cid = ChangeRequestId::parse(change_id)?;
                let operations = if let Some(pf) = plan_file {
                    let raw = fs::read_to_string(&pf).map_err(|e| AppError::Filesystem {
                        operation: "read_plan_file".into(),
                        message: e.to_string(),
                    })?;
                    serde_json::from_str::<Vec<ChangePlanOperationInput>>(&raw).map_err(|e| {
                        AppError::ValidationFailed {
                            message: format!("invalid plan JSON: {e}"),
                            diagnostics: vec![],
                        }
                    })?
                } else {
                    let target_path = path.ok_or_else(|| AppError::ValidationFailed {
                        message: "specify either --plan-file or --path and --op".into(),
                        diagnostics: vec![],
                    })?;
                    let op_kind = op.ok_or_else(|| AppError::ValidationFailed {
                        message: "missing --op (create|modify|delete)".into(),
                        diagnostics: vec![],
                    })?;
                    let proposed_content = if let Some(cf) = content_file {
                        Some(fs::read_to_string(&cf).map_err(|e| AppError::Filesystem {
                            operation: "read_content_file".into(),
                            message: e.to_string(),
                        })?)
                    } else {
                        content
                    };
                    vec![ChangePlanOperationInput {
                        relative_path: target_path,
                        operation: match op_kind {
                            CliOpKind::Create => ChangeOperationKind::Create,
                            CliOpKind::Modify => ChangeOperationKind::Modify,
                            CliOpKind::Delete => ChangeOperationKind::Delete,
                        },
                        proposed_content,
                        rationale,
                    }]
                };

                let detail = app.set_change_plan(
                    &ctx,
                    SetChangePlanInput {
                        change_id: cid,
                        plan_origin: match plan_origin {
                            CliPlanOrigin::Manual => PlanOrigin::Manual,
                            CliPlanOrigin::Imported => PlanOrigin::Imported,
                        },
                        operations,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Planned {} (v{}, origin={}): plan_hash={}",
                        detail.summary.change_id,
                        detail.summary.plan_version,
                        detail.summary.plan_origin,
                        detail.summary.plan_hash.as_deref().unwrap_or("-")
                    ))
                }
            }
            ChangeSubcommand::Diff { change_id } => {
                let cid = ChangeRequestId::parse(change_id)?;
                let diff = app.get_change_plan_diff(&ctx, &cid)?;
                if cli.json {
                    Ok(to_json(&diff))
                } else {
                    let body = diff
                        .files
                        .iter()
                        .map(|f| {
                            format!(
                                "[#{}] {:?} {} (protected={})\n{}",
                                f.seq_order,
                                f.operation,
                                f.relative_path,
                                f.is_protected,
                                f.unified_diff
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok(format!(
                        "Plan v{} ({}) | Hash: {}\n{}",
                        diff.plan_version, diff.plan_origin, diff.plan_hash, body
                    ))
                }
            }
            ChangeSubcommand::Validate { change_id } => {
                let cid = ChangeRequestId::parse(change_id)?;
                let val = app.validate_harness_change_request(&ctx, &cid)?;
                if cli.json {
                    Ok(to_json(&val))
                } else {
                    Ok(format!(
                        "Change Validation {}: {:?} ({} diagnostics)",
                        val.report_id,
                        val.status,
                        val.diagnostics.len()
                    ))
                }
            }
            ChangeSubcommand::Apply { change_id } => {
                let cid = ChangeRequestId::parse(change_id)?;
                let st = app.apply_approved_harness_change(&ctx, &cid)?;
                if cli.json {
                    Ok(to_json(&st))
                } else {
                    Ok(format!(
                        "Apply {}: {:?} (applied={}, rolled_back={}, intervention={})",
                        st.change_id,
                        st.status,
                        st.applied_count,
                        st.rolled_back_count,
                        st.requires_intervention
                    ))
                }
            }
            ChangeSubcommand::Rollback {
                source_change_id,
                rationale,
            } => {
                let cid = ChangeRequestId::parse(source_change_id)?;
                let detail = app.create_rollback_change_request(
                    &ctx,
                    CreateRollbackRequestInput {
                        source_change_id: cid,
                        rationale,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Created Rollback ChangeRequest {} (status={:?}, ops={})",
                        detail.summary.change_id,
                        detail.summary.status,
                        detail.items.len()
                    ))
                }
            }
            ChangeSubcommand::Status { change_id } => {
                let cid = ChangeRequestId::parse(change_id)?;
                let st = app.get_change_apply_status(&ctx, &cid)?;
                if cli.json {
                    Ok(to_json(&st))
                } else {
                    Ok(format!(
                        "Change {}: {:?} | intervention={} | journal={}",
                        st.change_id,
                        st.status,
                        st.requires_intervention,
                        st.journal_entries.len()
                    ))
                }
            }
            ChangeSubcommand::Recovery { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let insp = app.inspect_harness_recovery(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&insp))
                } else {
                    Ok(format!(
                        "Recovery Inspection: {} candidate(s)",
                        insp.candidates.len()
                    ))
                }
            }
            ChangeSubcommand::Recover { change_id } => {
                let cid = ChangeRequestId::parse(change_id)?;
                let st = app.recover_harness_change(&ctx, &cid)?;
                if cli.json {
                    Ok(to_json(&st))
                } else {
                    Ok(format!(
                        "Recovery {}: {:?} (intervention={})",
                        st.change_id, st.status, st.requires_intervention
                    ))
                }
            }
            ChangeSubcommand::Audit { project_id, limit } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let events = app.list_audit_events(&ctx, pid.as_ref(), limit)?;
                if cli.json {
                    Ok(to_json(&events))
                } else {
                    Ok(events
                        .iter()
                        .map(|e| {
                            format!(
                                "#{} | {} | {} | {} | {} -> {}",
                                e.audit_seq,
                                e.created_at,
                                e.actor,
                                e.action,
                                e.target_ref,
                                e.outcome
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
        },
        TopCommand::Approval { action } => match action {
            ApprovalSubcommand::Grant {
                approval_id,
                bound_hash,
                mode,
                rationale,
            } => {
                let aid = ApprovalRequestId::parse(approval_id)?;
                let apr = app.grant_approval(
                    &ctx,
                    GrantApprovalCommand {
                        approval_id: aid,
                        expected_bound_hash: bound_hash,
                        approval_mode: match mode {
                            CliApprovalMode::DirectUserCommit => ApprovalMode::DirectUserCommit,
                            CliApprovalMode::ExplicitGate => ApprovalMode::ExplicitGate,
                        },
                        rationale,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&apr))
                } else {
                    Ok(format!(
                        "Granted Approval {} (status={:?}, bound_hash={})",
                        apr.approval_id, apr.status, apr.bound_hash
                    ))
                }
            }
            ApprovalSubcommand::Deny {
                approval_id,
                bound_hash,
                rationale,
            } => {
                let aid = ApprovalRequestId::parse(approval_id)?;
                let apr = app.deny_approval(
                    &ctx,
                    DenyApprovalCommand {
                        approval_id: aid,
                        expected_bound_hash: bound_hash,
                        rationale,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&apr))
                } else {
                    Ok(format!(
                        "Denied Approval {} (status={:?})",
                        apr.approval_id, apr.status
                    ))
                }
            }
        },
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}
