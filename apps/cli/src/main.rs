use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use gantry_adapters::{
    BuiltinToolExecutor, LocalFilesystemAdapter, LocalPathsAdapter, MockAgentProvider,
};
use gantry_app::{
    AdvanceMissionInput, AppError, AppResult, BindTaskGraphInput, ChangePlanOperationInput,
    CreateChangeRequestInput, CreateMissionInput, CreateRollbackRequestInput, CreateTaskInput,
    DenyApprovalCommand, GrantApprovalCommand, MissionExecutionPolicy, PlatformApi, PlatformApp,
    RegisterProjectRequest, RegisterToolInput, ReorderTasksInput, RequestContext,
    RequestTaskRetryInput, ResumeGraphRunInput, SetChangePlanInput, SetToolAvailabilityInput,
    StartGraphRunInput, ToolAvailability, UpdateProjectMetadataRequest, UpdateTaskInput,
    ValidateGraphInput,
};
use gantry_domain::{
    ApprovalMode, ApprovalRequestId, ChangeOperationKind, ChangeOrigin, ChangeRequestId,
    GraphRunId, HarnessSnapshotId, MissionId, PlanOrigin, ProjectId, TaskId,
};
use gantry_storage::{DatabaseConfig, SqliteStorage};

#[derive(Debug, Parser)]
#[command(
    name = "gantry",
    version,
    about = "Gantry Engineering Platform CLI (Project Registry, Harness Core, Change Governance, Graph Runtime, Tool Registry, Provider Contracts & Engineering Loop)"
)]
struct Cli {
    /// Optional path to the SQLite runtime database (defaults to platform local DB path).
    #[arg(long, global = true, value_name = "PATH")]
    db: Option<PathBuf>,

    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    /// Optional idempotency key for safe retry of mutating commands.
    #[arg(long, global = true, value_name = "KEY")]
    idempotency_key: Option<String>,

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
    /// Inspect, statically compile, run, cancel, resume, and recover Graphs (ADR-0006).
    Graph {
        #[command(subcommand)]
        action: GraphSubcommand,
    },
    /// Inspect, validate, enable, and disable registered Tools.
    Tool {
        #[command(subcommand)]
        action: ToolSubcommand,
    },
    /// Inspect and validate Agent Provider / Model Profiles (never exposes secrets).
    Provider {
        #[command(subcommand)]
        action: ProviderSubcommand,
    },
    /// Create, validate, start, pause, resume, cancel, inspect, and recover Engineering Loop Missions (Mission 04).
    Mission {
        #[command(subcommand)]
        action: MissionSubcommand,
    },
    /// Define, update, reorder, bind graphs to, inspect attempts of, and explicitly retry Mission Tasks.
    Task {
        #[command(subcommand)]
        action: TaskSubcommand,
    },
    /// Inspect Engineering Loop phase, advance execution, view evaluations, and check retry safety.
    Loop {
        #[command(subcommand)]
        action: LoopSubcommand,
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

#[derive(Debug, Subcommand)]
enum GraphSubcommand {
    /// List `.gantry/graphs/*.json` definitions discovered in a project.
    List { project_id: String },
    /// Inspect and statically compile a single graph definition.
    Show {
        project_id: String,
        relative_path: String,
    },
    /// Statically validate a graph definition without executing any node.
    Validate {
        project_id: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long, default_value_t = true)]
        enforce_catalog: bool,
    },
    /// Start a durable graph run pinned to an immutable definition snapshot.
    Run {
        project_id: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long, default_value = "{}")]
        inputs: String,
        #[arg(long = "permission")]
        permissions: Vec<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// List graph runs (optionally filtered by project).
    Runs {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Show detailed status, nodes, approvals, checkpoints, and usage for a run.
    Status { run_id: String },
    /// Show full execution trace (nodes, tool invocations, journal, checkpoints) for a run.
    Trace { run_id: String },
    /// Cooperatively cancel a graph run while preserving journal evidence.
    Cancel { run_id: String },
    /// Resume a graph run paused at WaitingApproval or NeedsIntervention.
    Resume {
        run_id: String,
        #[arg(long = "permission")]
        permissions: Vec<String>,
        #[arg(long)]
        resolution: Option<String>,
    },
    /// Inspect stale or intervention-flagged graph runs.
    Recovery {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Execute idempotent crash recovery for a graph run.
    Recover {
        run_id: String,
        #[arg(long = "permission")]
        permissions: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ToolSubcommand {
    /// List registered tools (global + optional project scope).
    List {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Inspect a specific tool definition by ID and version.
    Show {
        tool_id: String,
        #[arg(long, default_value = "1.0.0")]
        version: String,
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Validate a Tool definition JSON file without registering it.
    Validate { file: PathBuf },
    /// Enable a tool (permission-gated; requires rationale).
    Enable {
        tool_id: String,
        #[arg(long, default_value = "1.0.0")]
        version: String,
        #[arg(long)]
        project_id: Option<String>,
        #[arg(long)]
        rationale: String,
    },
    /// Disable a tool (permission-gated; requires rationale).
    Disable {
        tool_id: String,
        #[arg(long, default_value = "1.0.0")]
        version: String,
        #[arg(long)]
        project_id: Option<String>,
        #[arg(long)]
        rationale: String,
    },
}

#[derive(Debug, Subcommand)]
enum ProviderSubcommand {
    /// List Agent Provider / Model Profiles (secrets masked; never exposed).
    List {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Inspect a single Agent Provider / Model Profile.
    Show {
        profile_id: String,
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Validate an Agent Provider / Model Profile configuration without resolving secrets.
    Validate {
        profile_id: String,
        #[arg(long)]
        project_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum MissionSubcommand {
    /// Create a Mission pinned to an active project and Harness snapshot.
    Create {
        project_id: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        goal: String,
        #[arg(long)]
        snapshot_id: Option<String>,
        #[arg(long, default_value_t = 0)]
        retry_budget: u32,
        #[arg(long, default_value = "harness_bundle")]
        validator_id: String,
        #[arg(long, value_enum, default_value_t = CliPlanOrigin::Manual)]
        plan_origin: CliPlanOrigin,
    },
    /// List Missions (optionally filtered by project).
    List {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Show detailed Mission, Tasks, Attempts, Evaluations, and Events.
    Show { mission_id: String },
    /// Validate a Mission plan and check Graph bindings before start.
    Validate { mission_id: String },
    /// Start Mission analysis, plan freeze, and sequential Task execution.
    Start { mission_id: String },
    /// Cooperatively pause an active Mission.
    Pause { mission_id: String },
    /// Resume a paused or blocked Mission (verifies explicit approvals first).
    Resume { mission_id: String },
    /// Cancel a Mission and propagate cancellation to active GraphRuns.
    Cancel { mission_id: String },
    /// Show live Loop status summary for a Mission.
    Status { mission_id: String },
    /// Show full Mission execution history, attempts, evaluations, and audit events.
    History { mission_id: String },
    /// Inspect non-terminal Missions requiring recovery or intervention.
    Recovery {
        #[arg(long)]
        project_id: Option<String>,
    },
    /// Recover a Mission and its active GraphRun from durable state.
    Recover { mission_id: String },
}

#[derive(Debug, Subcommand)]
enum TaskSubcommand {
    /// Create an ordered Task within a Mission.
    Create {
        mission_id: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        acceptance_criteria: String,
        #[arg(long)]
        seq_no: Option<u32>,
        #[arg(long, default_value_t = 1)]
        max_attempts: u32,
        #[arg(long)]
        validator_id: Option<String>,
        #[arg(long, default_value = "{}")]
        validation_payload: String,
        #[arg(long)]
        graph: Option<String>,
        #[arg(long, default_value = "{}")]
        inputs: String,
        #[arg(long = "grant")]
        permissions: Vec<String>,
    },
    /// List Tasks belonging to a Mission.
    List { mission_id: String },
    /// Show a single Task.
    Show { task_id: String },
    /// Update editable Task fields before Mission start.
    Update {
        task_id: String,
        #[arg(long)]
        expected_version: u32,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        acceptance_criteria: Option<String>,
        #[arg(long)]
        max_attempts: Option<u32>,
        #[arg(long)]
        validator_id: Option<String>,
    },
    /// Reorder Tasks strictly before Mission start.
    Reorder {
        mission_id: String,
        #[arg(long)]
        expected_mission_version: u32,
        #[arg(long = "task-id", required = true)]
        ordered_task_ids: Vec<String>,
    },
    /// Bind and statically validate a Graph Definition for a Task.
    BindGraph {
        task_id: String,
        #[arg(long)]
        expected_version: u32,
        #[arg(long)]
        graph: String,
        #[arg(long, default_value = "{}")]
        inputs: String,
        #[arg(long = "grant")]
        permissions: Vec<String>,
        #[arg(long)]
        validator_id: Option<String>,
        #[arg(long)]
        validation_payload: Option<String>,
    },
    /// List historical attempts for a Task.
    Attempts { task_id: String },
    /// Request an explicit bounded retry if retry-safety is SafeToRetry.
    Retry {
        task_id: String,
        #[arg(long, default_value = "Manual safe retry requested via CLI")]
        rationale: String,
    },
}

#[derive(Debug, Subcommand)]
enum LoopSubcommand {
    /// Inspect Loop coordinator phase and active Task state.
    Status { mission_id: String },
    /// Advance a non-blocked active Mission by bounded steps.
    Advance {
        mission_id: String,
        #[arg(long)]
        max_steps: Option<u32>,
    },
    /// List deterministic Loop evaluations for a Mission.
    Evaluations { mission_id: String },
    /// Inspect fail-closed RetrySafetyAssessment for a Task.
    RetrySafety { task_id: String },
}

fn compose_app(db_override: Option<PathBuf>) -> AppResult<PlatformApp> {
    let db_path = LocalPathsAdapter::resolve_database_path(db_override)?;
    let storage = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db_path))?;
    let fs_adapter = LocalFilesystemAdapter::new();
    let tool_exec = BuiltinToolExecutor::new();
    let provider = MockAgentProvider::new();
    let app = PlatformApp::with_runtime(
        Arc::new(storage),
        Arc::new(fs_adapter),
        Arc::new(tool_exec),
        Arc::new(provider),
    );
    app.seed_builtin_catalog(
        &BuiltinToolExecutor::builtin_tool_definitions(),
        &MockAgentProvider::default_provider_profiles(),
    )?;
    Ok(app)
}

fn to_json<T: serde::Serialize>(val: &T) -> String {
    serde_json::to_string_pretty(val).expect("DTO is JSON-serializable")
}

fn run(cli: Cli) -> AppResult<String> {
    let app = compose_app(cli.db)?;
    let mut ctx = RequestContext::for_cli("gantry-cli");
    ctx.idempotency_key = cli.idempotency_key.clone();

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
        TopCommand::Graph { action } => match action {
            GraphSubcommand::List { project_id } => {
                let pid = ProjectId::parse(project_id)?;
                let graphs = app.list_graph_definitions(&ctx, &pid)?;
                if cli.json {
                    Ok(to_json(&graphs))
                } else if graphs.is_empty() {
                    Ok("No graph definitions found under .gantry/graphs/.".to_string())
                } else {
                    Ok(graphs
                        .iter()
                        .map(|g| {
                            format!(
                                "{} | {}@{} | {:?} | nodes={} edges={} diags={}",
                                g.relative_path,
                                g.graph_id.as_deref().unwrap_or("<invalid>"),
                                g.version.as_deref().unwrap_or("?"),
                                g.status,
                                g.node_count,
                                g.edge_count,
                                g.diagnostics_count
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            GraphSubcommand::Show {
                project_id,
                relative_path,
            } => {
                let pid = ProjectId::parse(project_id)?;
                let detail = app.get_graph_definition(&ctx, &pid, &relative_path)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    let digest = detail
                        .plan
                        .as_ref()
                        .map(|p| p.definition_digest.as_str())
                        .unwrap_or("<not compiled>");
                    Ok(format!(
                        "Path: {}\nStatus: {:?}\nDigest: {}\nDiagnostics: {}",
                        detail.relative_path,
                        detail.status,
                        digest,
                        detail.diagnostics.len()
                    ))
                }
            }
            GraphSubcommand::Validate {
                project_id,
                path,
                file,
                enforce_catalog,
            } => {
                let pid = ProjectId::parse(project_id)?;
                let raw_json = match file {
                    Some(p) => Some(fs::read_to_string(&p).map_err(|e| AppError::Filesystem {
                        operation: "read_graph_file".to_string(),
                        message: format!("failed to read '{}': {e}", p.display()),
                    })?),
                    None => None,
                };
                let res = app.validate_graph_definition(
                    &ctx,
                    ValidateGraphInput {
                        project_id: pid,
                        relative_path: path,
                        raw_json,
                        enforce_catalog,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&res))
                } else {
                    let mut out = format!(
                        "Validation Status: {:?}\nDiagnostics: {}",
                        res.status,
                        res.diagnostics.len()
                    );
                    if let Some(plan) = &res.plan {
                        out.push_str(&format!(
                            "\nGraph: {}@{}\nDigest: {}\nPlan Hash: {}\nOrder: {}",
                            plan.graph_id,
                            plan.graph_version,
                            plan.definition_digest,
                            plan.compiled_plan_hash,
                            plan.topological_order.join(" -> ")
                        ));
                    }
                    for d in &res.diagnostics {
                        out.push_str(&format!(
                            "\n  - [{:?}] {}: {}",
                            d.severity, d.code, d.message
                        ));
                    }
                    Ok(out)
                }
            }
            GraphSubcommand::Run {
                project_id,
                path,
                file,
                inputs,
                permissions,
                idempotency_key,
            } => {
                let pid = ProjectId::parse(project_id)?;
                let raw_json = match file {
                    Some(p) => Some(fs::read_to_string(&p).map_err(|e| AppError::Filesystem {
                        operation: "read_graph_file".to_string(),
                        message: format!("failed to read '{}': {e}", p.display()),
                    })?),
                    None => None,
                };
                let inputs_val: serde_json::Value =
                    serde_json::from_str(&inputs).map_err(|e| AppError::ValidationFailed {
                        message: format!("invalid --inputs JSON: {e}"),
                        diagnostics: vec![],
                    })?;
                let mut run_ctx = ctx.clone();
                run_ctx.idempotency_key = idempotency_key;
                let detail = app.start_graph_run(
                    &run_ctx,
                    StartGraphRunInput {
                        project_id: pid,
                        task_id: None,
                        relative_path: path,
                        raw_json,
                        inputs: inputs_val,
                        granted_permissions: permissions,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Run: {}\nGraph: {}@{}\nStatus: {:?}\nDigest: {}\nSteps: {} | Tokens: {}\nNodes Executed: {}",
                        detail.run.run_id,
                        detail.run.graph_id,
                        detail.run.graph_version,
                        detail.run.status,
                        detail.run.definition_digest,
                        detail.run.usage.total_steps,
                        detail.run.usage.total_tokens,
                        detail.node_executions.len()
                    ))
                }
            }
            GraphSubcommand::Runs { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let runs = app.list_graph_runs(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&runs))
                } else if runs.is_empty() {
                    Ok("No graph runs recorded.".to_string())
                } else {
                    Ok(runs
                        .iter()
                        .map(|r| {
                            format!(
                                "{} | {}@{} | {:?} | steps={} tokens={}",
                                r.run_id,
                                r.graph_id,
                                r.graph_version,
                                r.status,
                                r.usage.total_steps,
                                r.usage.total_tokens
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            GraphSubcommand::Status { run_id } => {
                let rid = GraphRunId::parse(run_id)?;
                let detail = app.get_graph_run(&ctx, &rid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Run: {}\nStatus: {:?}\nGraph: {}@{}\nDigest: {}\nSteps: {} | Tokens: {} | Checkpoints: {} | Approvals: {}",
                        detail.run.run_id,
                        detail.run.status,
                        detail.run.graph_id,
                        detail.run.graph_version,
                        detail.run.definition_digest,
                        detail.run.usage.total_steps,
                        detail.run.usage.total_tokens,
                        detail.checkpoints.len(),
                        detail.approvals.len()
                    ))
                }
            }
            GraphSubcommand::Trace { run_id } => {
                let rid = GraphRunId::parse(run_id)?;
                let detail = app.get_graph_run(&ctx, &rid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    let mut out = format!(
                        "Trace for {} ({:?}):\nNodes ({}):",
                        detail.run.run_id,
                        detail.run.status,
                        detail.node_executions.len()
                    );
                    for n in &detail.node_executions {
                        out.push_str(&format!(
                            "\n  - {} [{}] loop='{}' attempt={} -> {:?}",
                            n.node_id, n.node_type, n.loop_path, n.attempt, n.status
                        ));
                    }
                    out.push_str(&format!(
                        "\nTool Invocations ({}):",
                        detail.tool_invocations.len()
                    ));
                    for t in &detail.tool_invocations {
                        out.push_str(&format!(
                            "\n  - {}@{} ({:?}, idempotent={}) exit={:?}",
                            t.tool_id,
                            t.tool_version,
                            t.side_effect_class,
                            t.is_idempotent,
                            t.exit_code
                        ));
                    }
                    out.push_str(&format!("\nJournal Entries: {}", detail.journal.len()));
                    Ok(out)
                }
            }
            GraphSubcommand::Cancel { run_id } => {
                let rid = GraphRunId::parse(run_id)?;
                let detail = app.cancel_graph_run(&ctx, &rid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Cancelled Run {} (status={:?})",
                        detail.run.run_id, detail.run.status
                    ))
                }
            }
            GraphSubcommand::Resume {
                run_id,
                permissions,
                resolution,
            } => {
                let rid = GraphRunId::parse(run_id)?;
                let detail = app.resume_graph_run(
                    &ctx,
                    ResumeGraphRunInput {
                        run_id: rid,
                        granted_permissions: permissions,
                        intervention_resolution: resolution,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Resumed Run {} (status={:?})",
                        detail.run.run_id, detail.run.status
                    ))
                }
            }
            GraphSubcommand::Recovery { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let rec = app.inspect_graph_recovery(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&rec))
                } else if rec.candidates.is_empty() {
                    Ok("No graph runs require recovery.".to_string())
                } else {
                    Ok(rec
                        .candidates
                        .iter()
                        .map(|c| {
                            format!(
                                "{} | {:?} | {} | {}",
                                c.run_id, c.status, c.classification, c.reason
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            GraphSubcommand::Recover {
                run_id,
                permissions,
            } => {
                let rid = GraphRunId::parse(run_id)?;
                let detail = app.recover_graph_run(&ctx, &rid, permissions)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Recovered Run {} (status={:?})",
                        detail.run.run_id, detail.run.status
                    ))
                }
            }
        },
        TopCommand::Tool { action } => match action {
            ToolSubcommand::List { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let tools = app.list_tools(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&tools))
                } else {
                    Ok(tools
                        .iter()
                        .map(|t| {
                            format!(
                                "{}@{} | {:?} | {:?} | idempotent={} | perms=[{}]",
                                t.tool_id,
                                t.version,
                                t.availability,
                                t.side_effect_class,
                                t.is_idempotent,
                                t.required_permissions.join(",")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            ToolSubcommand::Show {
                tool_id,
                version,
                project_id,
            } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let tool = app.get_tool(&ctx, &tool_id, &version, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&tool))
                } else {
                    Ok(format!(
                        "Tool: {}@{}\nName: {}\nAvailability: {:?}\nSide Effect: {:?}\nIdempotent: {}\nPermissions: [{}]\nTimeout: {}ms",
                        tool.tool_id,
                        tool.version,
                        tool.display_name,
                        tool.availability,
                        tool.side_effect_class,
                        tool.is_idempotent,
                        tool.required_permissions.join(", "),
                        tool.timeout_ms
                    ))
                }
            }
            ToolSubcommand::Validate { file } => {
                let raw = fs::read_to_string(&file).map_err(|e| AppError::Filesystem {
                    operation: "read_tool_definition".to_string(),
                    message: format!("failed to read '{}': {e}", file.display()),
                })?;
                let input: RegisterToolInput =
                    serde_json::from_str(&raw).map_err(|e| AppError::ValidationFailed {
                        message: format!("invalid tool definition JSON: {e}"),
                        diagnostics: vec![],
                    })?;
                let res = app.validate_tool_definition(&ctx, input)?;
                if cli.json {
                    Ok(to_json(&res))
                } else {
                    Ok(format!(
                        "Tool Valid: {} (diagnostics={})",
                        res.valid,
                        res.diagnostics.len()
                    ))
                }
            }
            ToolSubcommand::Enable {
                tool_id,
                version,
                project_id,
                rationale,
            } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let tool = app.set_tool_availability(
                    &ctx,
                    SetToolAvailabilityInput {
                        tool_id,
                        version,
                        project_id: pid,
                        availability: ToolAvailability::Enabled,
                        rationale,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&tool))
                } else {
                    Ok(format!("Enabled tool {}@{}", tool.tool_id, tool.version))
                }
            }
            ToolSubcommand::Disable {
                tool_id,
                version,
                project_id,
                rationale,
            } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let tool = app.set_tool_availability(
                    &ctx,
                    SetToolAvailabilityInput {
                        tool_id,
                        version,
                        project_id: pid,
                        availability: ToolAvailability::Disabled,
                        rationale,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&tool))
                } else {
                    Ok(format!("Disabled tool {}@{}", tool.tool_id, tool.version))
                }
            }
        },
        TopCommand::Provider { action } => match action {
            ProviderSubcommand::List { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let list = app.list_provider_profiles(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&list))
                } else {
                    Ok(list
                        .iter()
                        .map(|p| {
                            format!(
                                "{} | {:?} | model={} | {:?} | secret={}",
                                p.profile_id,
                                p.provider_kind,
                                p.model_id,
                                p.availability,
                                p.secret_ref_masked.as_deref().unwrap_or("none")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            ProviderSubcommand::Show {
                profile_id,
                project_id,
            } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let p = app.get_provider_profile(&ctx, &profile_id, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&p))
                } else {
                    Ok(format!(
                        "Profile: {}\nProvider: {} ({:?} v{})\nModel: {}\nAvailability: {:?}\nSecret Ref: {}\nMax Context/Output: {}/{}\nTools: {} | Structured: {}",
                        p.profile_id,
                        p.provider_id,
                        p.provider_kind,
                        p.provider_version,
                        p.model_id,
                        p.availability,
                        p.secret_ref_masked.as_deref().unwrap_or("none"),
                        p.capabilities.max_context_tokens,
                        p.capabilities.max_output_tokens,
                        p.capabilities.supports_tool_calling,
                        p.capabilities.supports_structured_output
                    ))
                }
            }
            ProviderSubcommand::Validate {
                profile_id,
                project_id,
            } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let res = app.validate_provider_profile(&ctx, &profile_id, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&res))
                } else {
                    Ok(format!(
                        "Provider Profile '{}' Valid: {} (diagnostics={})",
                        res.profile_id,
                        res.valid,
                        res.diagnostics.len()
                    ))
                }
            }
        },
        TopCommand::Mission { action } => match action {
            MissionSubcommand::Create {
                project_id,
                title,
                goal,
                snapshot_id,
                retry_budget,
                validator_id,
                plan_origin,
            } => {
                let pid = ProjectId::parse(project_id)?;
                let sid = snapshot_id.map(HarnessSnapshotId::parse).transpose()?;
                let created = app.create_mission(
                    &ctx,
                    CreateMissionInput {
                        project_id: pid,
                        snapshot_id: sid,
                        title,
                        goal,
                        retry_budget,
                        default_validator_id: validator_id,
                        plan_origin: match plan_origin {
                            CliPlanOrigin::Manual => PlanOrigin::Manual,
                            CliPlanOrigin::Imported => PlanOrigin::Imported,
                        },
                        execution_policy: MissionExecutionPolicy::default(),
                    },
                )?;
                if cli.json {
                    Ok(to_json(&created))
                } else {
                    Ok(format!(
                        "Created Mission {} (status={:?}, snapshot={}, budget={})",
                        created.mission_id,
                        created.status,
                        created.snapshot_id,
                        created.retry_budget
                    ))
                }
            }
            MissionSubcommand::List { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let list = app.list_missions(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&list))
                } else {
                    Ok(list
                        .iter()
                        .map(|m| {
                            format!(
                                "{} | {} | {:?} | retries={}/{} | snapshot={}",
                                m.mission_id,
                                m.title,
                                m.status,
                                m.retries_used,
                                m.retry_budget,
                                m.snapshot_id
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            MissionSubcommand::Show { mission_id } | MissionSubcommand::History { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let detail = app.get_mission(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Mission: {} ({})\nStatus: {:?} (v{})\nSnapshot: {}\nTasks: {} | Attempts: {} | Evaluations: {} | GraphRuns: {}",
                        detail.mission.mission_id,
                        detail.mission.title,
                        detail.mission.status,
                        detail.mission.version,
                        detail.mission.snapshot_id,
                        detail.tasks.len(),
                        detail.attempts.len(),
                        detail.evaluations.len(),
                        detail.graph_runs.len()
                    ))
                }
            }
            MissionSubcommand::Validate { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let res = app.validate_mission_plan(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&res))
                } else {
                    Ok(format!(
                        "Mission Plan {}: {:?} (hash={}, tasks={}, diags={})",
                        res.mission_id,
                        res.status,
                        res.plan_hash,
                        res.ordered_task_ids.len(),
                        res.diagnostics.len()
                    ))
                }
            }
            MissionSubcommand::Start { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let detail = app.start_mission(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Started Mission {} -> {:?} (tasks={}, attempts={}, evals={})",
                        detail.mission.mission_id,
                        detail.mission.status,
                        detail.tasks.len(),
                        detail.attempts.len(),
                        detail.evaluations.len()
                    ))
                }
            }
            MissionSubcommand::Pause { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let m = app.pause_mission(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&m))
                } else {
                    Ok(format!(
                        "Mission {} -> {:?} (pause_requested={})",
                        m.mission_id, m.status, m.pause_requested
                    ))
                }
            }
            MissionSubcommand::Resume { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let detail = app.resume_mission(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Resumed Mission {} -> {:?}",
                        detail.mission.mission_id, detail.mission.status
                    ))
                }
            }
            MissionSubcommand::Cancel { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let detail = app.cancel_mission(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Cancelled Mission {} -> {:?}",
                        detail.mission.mission_id, detail.mission.status
                    ))
                }
            }
            MissionSubcommand::Status { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let st = app.get_loop_status(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&st))
                } else {
                    Ok(format!(
                        "Mission {} | {:?} | tasks={} | active={:?}",
                        st.mission.mission_id,
                        st.mission.status,
                        st.tasks.len(),
                        st.active_task.as_ref().map(|t| t.task_id.as_str())
                    ))
                }
            }
            MissionSubcommand::Recovery { project_id } => {
                let pid = project_id.map(ProjectId::parse).transpose()?;
                let insp = app.inspect_mission_recovery(&ctx, pid.as_ref())?;
                if cli.json {
                    Ok(to_json(&insp))
                } else {
                    Ok(format!(
                        "Mission Recovery Inspection: {} candidate(s)",
                        insp.candidates.len()
                    ))
                }
            }
            MissionSubcommand::Recover { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let detail = app.recover_mission(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Recovered Mission {} -> {:?}",
                        detail.mission.mission_id, detail.mission.status
                    ))
                }
            }
        },
        TopCommand::Task { action } => match action {
            TaskSubcommand::Create {
                mission_id,
                title,
                acceptance_criteria,
                seq_no,
                max_attempts,
                validator_id,
                validation_payload,
                graph,
                inputs,
                permissions,
            } => {
                let mid = MissionId::parse(mission_id)?;
                let parsed_inputs: serde_json::Value =
                    serde_json::from_str(&inputs).map_err(|e| AppError::ValidationFailed {
                        message: format!("invalid --inputs JSON: {e}"),
                        diagnostics: vec![],
                    })?;
                let parsed_payload: serde_json::Value = serde_json::from_str(&validation_payload)
                    .map_err(|e| {
                    AppError::ValidationFailed {
                        message: format!("invalid --validation-payload JSON: {e}"),
                        diagnostics: vec![],
                    }
                })?;
                let t = app.create_task(
                    &ctx,
                    CreateTaskInput {
                        mission_id: mid,
                        seq_no,
                        title,
                        acceptance_criteria,
                        max_attempts,
                        validator_id,
                        validation_payload: parsed_payload,
                        graph_relative_path: graph,
                        graph_inputs: parsed_inputs,
                        granted_permissions: permissions,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&t))
                } else {
                    Ok(format!(
                        "Created Task {} (seq={}, status={:?}, graph={:?})",
                        t.task_id, t.seq_no, t.status, t.assigned_graph_ref
                    ))
                }
            }
            TaskSubcommand::List { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let list = app.list_tasks(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&list))
                } else {
                    Ok(list
                        .iter()
                        .map(|t| {
                            format!(
                                "#{} {} | {} | {:?} | att={}/{} | graph={}",
                                t.seq_no,
                                t.task_id,
                                t.title,
                                t.status,
                                t.attempt_count,
                                t.max_attempts,
                                t.assigned_graph_ref.as_deref().unwrap_or("UNBOUND")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            TaskSubcommand::Show { task_id } => {
                let tid = TaskId::parse(task_id)?;
                let t = app.get_task(&ctx, &tid)?;
                if cli.json {
                    Ok(to_json(&t))
                } else {
                    Ok(format!(
                        "Task {} (#{} {})\nStatus: {:?}\nGraph: {}\nAttempts: {}/{}",
                        t.task_id,
                        t.seq_no,
                        t.title,
                        t.status,
                        t.assigned_graph_ref.as_deref().unwrap_or("UNBOUND"),
                        t.attempt_count,
                        t.max_attempts
                    ))
                }
            }
            TaskSubcommand::Update {
                task_id,
                expected_version,
                title,
                acceptance_criteria,
                max_attempts,
                validator_id,
            } => {
                let tid = TaskId::parse(task_id)?;
                let updated = app.update_task(
                    &ctx,
                    UpdateTaskInput {
                        task_id: tid,
                        expected_version,
                        title,
                        acceptance_criteria,
                        max_attempts,
                        validator_id,
                        validation_payload: None,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&updated))
                } else {
                    Ok(format!(
                        "Updated Task {} (v{})",
                        updated.task_id, updated.version
                    ))
                }
            }
            TaskSubcommand::Reorder {
                mission_id,
                expected_mission_version,
                ordered_task_ids,
            } => {
                let mid = MissionId::parse(mission_id)?;
                let ids = ordered_task_ids
                    .into_iter()
                    .map(TaskId::parse)
                    .collect::<Result<Vec<_>, _>>()?;
                let tasks = app.reorder_tasks(
                    &ctx,
                    ReorderTasksInput {
                        mission_id: mid,
                        expected_mission_version,
                        ordered_task_ids: ids,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&tasks))
                } else {
                    Ok(format!("Reordered {} task(s)", tasks.len()))
                }
            }
            TaskSubcommand::BindGraph {
                task_id,
                expected_version,
                graph,
                inputs,
                permissions,
                validator_id,
                validation_payload,
            } => {
                let tid = TaskId::parse(task_id)?;
                let parsed_inputs: serde_json::Value =
                    serde_json::from_str(&inputs).map_err(|e| AppError::ValidationFailed {
                        message: format!("invalid --inputs JSON: {e}"),
                        diagnostics: vec![],
                    })?;
                let parsed_payload = validation_payload
                    .map(|raw| serde_json::from_str::<serde_json::Value>(&raw))
                    .transpose()
                    .map_err(|e| AppError::ValidationFailed {
                        message: format!("invalid --validation-payload JSON: {e}"),
                        diagnostics: vec![],
                    })?;
                let bound = app.bind_task_graph(
                    &ctx,
                    BindTaskGraphInput {
                        task_id: tid,
                        expected_version,
                        relative_path: Some(graph),
                        raw_json: None,
                        inputs: parsed_inputs,
                        granted_permissions: permissions,
                        validator_id,
                        validation_payload: parsed_payload,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&bound))
                } else {
                    Ok(format!(
                        "Bound Task {} -> {} (digest={})",
                        bound.task_id,
                        bound.assigned_graph_ref.as_deref().unwrap_or(""),
                        bound.graph_definition_digest.as_deref().unwrap_or("")
                    ))
                }
            }
            TaskSubcommand::Attempts { task_id } => {
                let tid = TaskId::parse(task_id)?;
                let list = app.list_task_attempts(&ctx, &tid)?;
                if cli.json {
                    Ok(to_json(&list))
                } else {
                    Ok(list
                        .iter()
                        .map(|a| {
                            format!(
                                "#{} {} | run={} | {} | safety={:?}",
                                a.attempt_no,
                                a.attempt_id,
                                a.run_id,
                                a.status,
                                a.retry_safety_decision
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            TaskSubcommand::Retry { task_id, rationale } => {
                let tid = TaskId::parse(task_id)?;
                let detail = app.request_task_retry(
                    &ctx,
                    RequestTaskRetryInput {
                        task_id: tid,
                        rationale,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Explicit Retry Mission {} -> {:?}",
                        detail.mission.mission_id, detail.mission.status
                    ))
                }
            }
        },
        TopCommand::Loop { action } => match action {
            LoopSubcommand::Status { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let st = app.get_loop_status(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&st))
                } else {
                    Ok(format!(
                        "Loop Status {}: {:?} | evals={:?}",
                        st.mission.mission_id,
                        st.mission.status,
                        st.latest_evaluation.as_ref().map(|e| e.verdict)
                    ))
                }
            }
            LoopSubcommand::Advance {
                mission_id,
                max_steps,
            } => {
                let mid = MissionId::parse(mission_id)?;
                let detail = app.advance_mission(
                    &ctx,
                    AdvanceMissionInput {
                        mission_id: mid,
                        max_steps,
                    },
                )?;
                if cli.json {
                    Ok(to_json(&detail))
                } else {
                    Ok(format!(
                        "Advanced Mission {} -> {:?}",
                        detail.mission.mission_id, detail.mission.status
                    ))
                }
            }
            LoopSubcommand::Evaluations { mission_id } => {
                let mid = MissionId::parse(mission_id)?;
                let list = app.list_loop_evaluations(&ctx, &mid)?;
                if cli.json {
                    Ok(to_json(&list))
                } else {
                    Ok(list
                        .iter()
                        .map(|e| {
                            format!(
                                "{} | att={} | {:?} | safety={:?} | retry={} | {}",
                                e.evaluation_id,
                                e.attempt_no,
                                e.verdict,
                                e.retry_safety_decision,
                                e.retry_allowed,
                                e.reason_code
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"))
                }
            }
            LoopSubcommand::RetrySafety { task_id } => {
                let tid = TaskId::parse(task_id)?;
                let insp = app.inspect_retry_safety(&ctx, &tid)?;
                if cli.json {
                    Ok(to_json(&insp))
                } else {
                    Ok(format!(
                        "RetrySafety {}: {:?} ({}) - {}",
                        insp.task_id,
                        insp.assessment.decision,
                        insp.assessment.reason_code,
                        insp.assessment.reason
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
