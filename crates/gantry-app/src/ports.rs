use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use gantry_domain::{
    ApprovalMode, ApprovalRequestId, ApprovalRequestStatus, AsyncJobId, AsyncJobStatus,
    ChangeItemId, ChangeOperationKind, ChangeRequestId, ChangeRequestStatus, CheckpointId,
    EvaluationId, EvaluationVerdict, GitCommitRecordId, GraphRunId, GraphRunStatus,
    HarnessOnboardingAction, HarnessSnapshotId, ItemApplyState, MissionId, MissionStatus,
    NodeExecutionId, NodeExecutionStatus, PlanOrigin, ProcessExecutionId, ProcessExecutionKind,
    ProcessExecutionStatus, ProjectId, ProjectStatus, ScanId, SequentialExecId,
    SequentialTaskRunStatus, SideEffectClass, SourceApprovalKind, TaskAttemptId, TaskId,
    TaskStatus, ToolInvocationId, UtcTimestamp, ValidationReportId, ValidationStatus,
};
use gantry_graph::{
    AgentProviderProfile, GraphNodeType, GraphRunUsage, ProviderAvailability, ToolAvailability,
    ToolDefinition,
};
use gantry_harness::{ClassifiedArtifact, HarnessSourceFile};
use gantry_loop::RetrySafetyDecision;
use serde::{Deserialize, Serialize};

use crate::dto::{
    ApprovalDecisionRecord, ApprovalRequestRecord, AuditEventRecord, ChangeItemRecord,
    ChangeRequestSummary, HarnessArtifactSummary, HarnessSnapshotSummary, HarnessValidationResult,
    JournalEntryRecord, ProjectRecord,
};
use crate::error::{AppError, AppResult};
use crate::graph_dto::{
    CheckpointRecord, EventEnvelope, GraphNodeExecutionRecord, GraphRunSummary,
    ToolInvocationRecord,
};
use crate::loop_dto::{
    LoopEvaluationRecord, MissionSummary, RunValidationReportRecord, TaskAttemptRecord, TaskRecord,
};
use crate::mvp_dto::{
    AsyncJobRecord, GitCommitRecord, GitDiffReport, GitRepoInfo, GitStatusReport,
    ProcessExecutionRecord, ProcessRunOutcome, ProcessRunSpec, ProjectExecutionConfig,
    SequentialTaskRunRecord, SourceApprovalRecord,
};

/// Platform metadata returned by `GetPlatformInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformInfo {
    pub product_name: String,
    pub version: String,
    pub package_prefix: String,
    pub execution_mode: String,
    pub architecture_layers: Vec<String>,
    pub canonical_table_count: usize,
    pub server_time_utc: UtcTimestamp,
}

/// Summary of an applied SQL migration recorded in `schema_migrations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedMigrationInfo {
    pub version: i64,
    pub name: String,
    pub checksum_sha256: String,
    pub applied_at: String,
}

/// Runtime SQLite storage health and migration report returned by `GetStorageStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageStatus {
    pub driver: String,
    pub database_path: String,
    pub file_backed: bool,
    pub journal_mode: String,
    pub foreign_keys_enabled: bool,
    pub busy_timeout_ms: u32,
    pub quick_check_ok: bool,
    pub canonical_tables_expected: usize,
    pub canonical_tables_present: usize,
    pub missing_tables: Vec<String>,
    pub applied_migrations: Vec<AppliedMigrationInfo>,
    pub checked_at_utc: UtcTimestamp,
}

// ============================================================================
// Filesystem Safety & Atomic Apply Port (implemented by `gantry-adapters`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalProjectRoot {
    pub storage_root_path: String,
    pub display_root_path: String,
    pub canonical_root_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsApplyOperation {
    pub relative_path: String,
    pub operation: ChangeOperationKind,
    pub expected_pre_sha256: Option<String>,
    pub expected_post_sha256: Option<String>,
    pub staged_rel_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsRollbackOperation {
    pub relative_path: String,
    pub operation: ChangeOperationKind,
    pub expected_pre_sha256: Option<String>,
    pub expected_post_sha256: Option<String>,
    pub backup_rel_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsRollbackOutcome {
    RolledBack,
    NeedsIntervention(String),
}

/// Durable crash fault-injection points for deterministic recovery tests (§16.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyFaultPoint {
    BeforeStaging,
    AfterStagingNewFile,
    AfterBackupCreation,
    AfterApplyIntentJournal,
    AfterFirstOperation,
    AfterDestinationReplaceBeforeComplete,
    AfterDeleteBeforeComplete,
    DuringReverseRollback,
    DuringRollbackFinalization,
}

pub trait ApplyFaultHook: Send + Sync {
    fn check(&self, point: ApplyFaultPoint) -> AppResult<()>;
}

pub struct NoopFaultHook;

impl ApplyFaultHook for NoopFaultHook {
    fn check(&self, _point: ApplyFaultPoint) -> AppResult<()> {
        Ok(())
    }
}

/// Filesystem adapter port keeping `gantry-app` free of OS/Win32 I/O dependencies.
pub trait HarnessFsPort: Send + Sync {
    fn canonicalize_project_root(&self, raw_path: &str) -> AppResult<CanonicalProjectRoot>;
    fn is_root_available(&self, root_path: &str) -> bool;
    fn scan_harness_files(&self, root_path: &str) -> AppResult<Vec<HarnessSourceFile>>;
    fn read_project_file(&self, root_path: &str, relative_path: &str)
        -> AppResult<Option<Vec<u8>>>;
    fn stage_proposed_bytes(
        &self,
        root_path: &str,
        change_id: &str,
        seq_order: u32,
        bytes: &[u8],
    ) -> AppResult<String>;
    fn read_internal_file(&self, root_path: &str, rel_path: &str) -> AppResult<Vec<u8>>;
    fn create_pre_image_backup(
        &self,
        root_path: &str,
        change_id: &str,
        seq_order: u32,
        relative_path: &str,
        expected_sha256: &str,
    ) -> AppResult<String>;
    fn apply_operation(&self, root_path: &str, op: &FsApplyOperation) -> AppResult<Option<String>>;
    fn rollback_operation(
        &self,
        root_path: &str,
        op: &FsRollbackOperation,
    ) -> AppResult<FsRollbackOutcome>;
    fn write_bootstrap_harness_files(
        &self,
        _root_path: &str,
        _project_name: &str,
        _adapter_profile: &str,
    ) -> AppResult<(HarnessOnboardingAction, Vec<String>)> {
        Err(AppError::Configuration {
            message: "write_bootstrap_harness_files not implemented on HarnessFsPort".to_string(),
        })
    }
}

/// Callback invoked on incremental redacted process output chunks.
pub type ProcessOutputCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Supervised local child process runner for configured Agent CLIs and project Test runners.
pub trait ProcessExecutorPort: Send + Sync {
    fn run_process(
        &self,
        spec: &ProcessRunSpec,
        cancel: Arc<AtomicBool>,
        on_output: Option<ProcessOutputCallback>,
    ) -> AppResult<ProcessRunOutcome>;
}

/// Read/review/explicit-stage/local-commit Git boundary (Push excluded).
pub trait GitPort: Send + Sync {
    fn inspect_repo(&self, canonical_root: &str) -> AppResult<GitRepoInfo>;
    fn status(&self, project_id: &ProjectId, canonical_root: &str) -> AppResult<GitStatusReport>;
    fn diff(
        &self,
        project_id: &ProjectId,
        canonical_root: &str,
        staged: bool,
        files: &[String],
    ) -> AppResult<GitDiffReport>;
    fn stage_files(
        &self,
        project_id: &ProjectId,
        canonical_root: &str,
        files: &[String],
    ) -> AppResult<(GitStatusReport, GitDiffReport)>;
    fn commit_staged(&self, canonical_root: &str, message: &str) -> AppResult<(String, String)>;
}

// ============================================================================
// Persistence Port (implemented by `gantry-storage`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct NewProjectRow {
    pub project_id: ProjectId,
    pub name: String,
    pub root_path: String,
    pub display_root_path: String,
    pub canonical_root_key: String,
    pub adapter_profile: String,
    pub description: String,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct CommitScanPayload {
    pub scan_id: ScanId,
    pub project_id: ProjectId,
    pub snapshot_id: HarnessSnapshotId,
    pub validation_report_id: ValidationReportId,
    pub manifest_version: String,
    pub content_digest: String,
    pub status: ValidationStatus,
    pub warning_count: usize,
    pub error_count: usize,
    pub diagnostics_json: String,
    pub capabilities_json: String,
    pub artifacts: Vec<ClassifiedArtifact>,
    pub started_at: String,
    pub completed_at: String,
}

#[derive(Debug, Clone)]
pub struct NewChangeRequestRow {
    pub change_id: ChangeRequestId,
    pub project_id: ProjectId,
    pub base_snapshot_id: Option<HarnessSnapshotId>,
    pub origin_type: String,
    pub approval_mode: ApprovalMode,
    pub prompt_or_summary: String,
    pub correlation_id: String,
    pub plan_origin: PlanOrigin,
    pub rollback_source_change_id: Option<ChangeRequestId>,
    pub created_by: String,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct ReplacePlanPayload {
    pub change_id: ChangeRequestId,
    pub plan_origin: PlanOrigin,
    pub plan_version: u32,
    pub plan_hash: String,
    pub approval_mode: ApprovalMode,
    pub status: ChangeRequestStatus,
    pub items: Vec<ChangeItemRecord>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewChangeValidationRow {
    pub report_id: ValidationReportId,
    pub project_id: ProjectId,
    pub change_id: ChangeRequestId,
    pub validator_id: String,
    pub status: ValidationStatus,
    pub violations_json: String,
    pub report_digest: String,
    pub plan_hash: String,
    pub next_change_status: ChangeRequestStatus,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewApprovalRequestRow {
    pub approval_id: ApprovalRequestId,
    pub project_id: ProjectId,
    pub change_id: ChangeRequestId,
    pub approval_mode: ApprovalMode,
    pub bound_hash: String,
    pub pre_image_hashes_json: String,
    pub scope_summary: String,
    pub expires_at: String,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewAuditEventRow {
    pub project_id: Option<ProjectId>,
    pub correlation_id: String,
    pub actor: String,
    pub action: String,
    pub target_ref: String,
    pub policy_decision: String,
    pub outcome: String,
    pub details_digest: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewEventStreamRow {
    pub project_id: Option<ProjectId>,
    pub category: String,
    pub event_type: String,
    pub correlation_id: String,
    pub entity_ref: String,
    pub payload_json: String,
    pub emitted_at: String,
}

/// Port implemented by `gantry-storage`. Keeps `gantry-app` decoupled from SQLite drivers.
pub trait StoragePort: Send + Sync {
    fn get_storage_status(&self) -> AppResult<StorageStatus>;

    // Project Registry
    fn insert_project(&self, row: &NewProjectRow) -> AppResult<ProjectRecord>;
    fn list_projects(&self) -> AppResult<Vec<ProjectRecord>>;
    fn get_project(&self, project_id: &ProjectId) -> AppResult<Option<ProjectRecord>>;
    fn update_project_metadata(
        &self,
        project_id: &ProjectId,
        name: Option<&str>,
        adapter_profile: Option<&str>,
        description: Option<&str>,
        now_utc: &str,
    ) -> AppResult<ProjectRecord>;
    fn set_project_status(
        &self,
        project_id: &ProjectId,
        status: ProjectStatus,
        now_utc: &str,
    ) -> AppResult<ProjectRecord>;

    // Harness Index, Snapshots & Baseline Validation
    fn commit_harness_scan(
        &self,
        payload: &CommitScanPayload,
    ) -> AppResult<Vec<HarnessArtifactSummary>>;
    fn record_failed_scan(
        &self,
        scan_id: &ScanId,
        project_id: &ProjectId,
        diagnostics_json: &str,
        started_at: &str,
        completed_at: &str,
    ) -> AppResult<()>;
    fn list_harness_artifacts(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Vec<HarnessArtifactSummary>>;
    fn get_harness_artifact(
        &self,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<Option<HarnessArtifactSummary>>;
    fn get_latest_snapshot(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Option<HarnessSnapshotSummary>>;
    fn get_snapshot_by_id(
        &self,
        snapshot_id: &HarnessSnapshotId,
    ) -> AppResult<Option<HarnessSnapshotSummary>>;
    #[allow(clippy::too_many_arguments)]
    fn record_baseline_validation(
        &self,
        report_id: &ValidationReportId,
        project_id: &ProjectId,
        snapshot_id: Option<&HarnessSnapshotId>,
        status: ValidationStatus,
        content_digest: &str,
        diagnostics_json: &str,
        started_at: &str,
        completed_at: &str,
    ) -> AppResult<()>;
    fn get_latest_baseline_validation(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Option<HarnessValidationResult>>;

    // Change Requests, Plans, Validation & Approvals
    fn insert_change_request(&self, row: &NewChangeRequestRow) -> AppResult<ChangeRequestSummary>;
    fn get_change_request(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Option<ChangeRequestSummary>>;
    fn list_change_requests(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>>;
    fn replace_change_plan(&self, payload: &ReplacePlanPayload) -> AppResult<()>;
    fn list_change_items(&self, change_id: &ChangeRequestId) -> AppResult<Vec<ChangeItemRecord>>;
    fn record_change_validation(&self, row: &NewChangeValidationRow) -> AppResult<()>;
    fn get_latest_change_validation(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Option<HarnessValidationResult>>;
    fn create_approval_request(
        &self,
        row: &NewApprovalRequestRow,
    ) -> AppResult<ApprovalRequestRecord>;
    fn list_approvals_for_change(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Vec<ApprovalRequestRecord>>;
    fn get_approval_request(
        &self,
        approval_id: &ApprovalRequestId,
    ) -> AppResult<Option<ApprovalRequestRecord>>;
    fn record_approval_decision(
        &self,
        decision: &ApprovalDecisionRecord,
        new_approval_status: ApprovalRequestStatus,
        new_change_status: Option<ChangeRequestStatus>,
        now_utc: &str,
    ) -> AppResult<()>;
    fn invalidate_pending_approvals(
        &self,
        change_id: &ChangeRequestId,
        now_utc: &str,
    ) -> AppResult<()>;

    // Apply, Locks, Journal, Recovery & Audit
    fn acquire_execution_lock(
        &self,
        resource_key: &str,
        project_id: Option<&ProjectId>,
        owner_id: &str,
        ttl_seconds: i64,
        now_utc: &str,
    ) -> AppResult<i64>;
    fn release_execution_lock(&self, resource_key: &str, owner_id: &str) -> AppResult<()>;
    fn update_change_status(
        &self,
        change_id: &ChangeRequestId,
        status: ChangeRequestStatus,
        requires_intervention: Option<bool>,
        intervention_reason: Option<&str>,
        now_utc: &str,
    ) -> AppResult<()>;
    fn update_change_item_apply_state(
        &self,
        item_id: &ChangeItemId,
        apply_state: ItemApplyState,
        backup_rel_path: Option<&str>,
    ) -> AppResult<()>;
    fn append_change_journal(
        &self,
        change_id: &ChangeRequestId,
        entry_type: &str,
        payload_json: &str,
        recorded_at: &str,
    ) -> AppResult<JournalEntryRecord>;
    fn list_change_journal(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Vec<JournalEntryRecord>>;
    fn list_recovery_change_requests(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>>;
    fn append_audit_event(&self, row: &NewAuditEventRow) -> AppResult<AuditEventRecord>;
    fn list_audit_events(
        &self,
        project_id: Option<&ProjectId>,
        limit: usize,
    ) -> AppResult<Vec<AuditEventRecord>>;
    fn append_event_stream(&self, row: &NewEventStreamRow) -> AppResult<i64>;

    // ========================================================================
    // Mission 03: Graph Runtime, Checkpoints, Tool Registry, Provider Profiles,
    // Event Cursors & Idempotency Keys
    // ========================================================================
    fn poll_event_stream(
        &self,
        project_id: Option<&ProjectId>,
        after_seq: i64,
        limit: usize,
    ) -> AppResult<(Vec<EventEnvelope>, i64)>;

    fn check_or_begin_idempotency(
        &self,
        idempotency_key: &str,
        command_name: &str,
        request_hash: &str,
        now_utc: &str,
        expires_at: &str,
    ) -> AppResult<IdempotencyCheckOutcome>;
    fn complete_idempotency(
        &self,
        idempotency_key: &str,
        status: &str,
        response_json: Option<&str>,
    ) -> AppResult<()>;

    fn verify_execution_lock_fencing(
        &self,
        resource_key: &str,
        owner_id: &str,
        expected_fencing_token: i64,
    ) -> AppResult<()>;
    fn get_execution_lock_info(&self, resource_key: &str) -> AppResult<Option<ExecutionLockInfo>>;
    fn list_execution_locks(&self) -> AppResult<Vec<ExecutionLockInfo>>;
    fn renew_execution_lock(
        &self,
        resource_key: &str,
        owner_id: &str,
        expected_fencing_token: i64,
        ttl_seconds: i64,
        now_utc: &str,
    ) -> AppResult<RenewedLockInfo>;
    fn claim_singleton_lock(
        &self,
        new_owner_id: &str,
        ttl_seconds: i64,
        now_utc: &str,
        dead_owner_proof: Option<&VerifiedDeadOwnerProof>,
    ) -> AppResult<i64>;
    fn release_singleton_lock_in_place(
        &self,
        owner_id: &str,
        expected_fencing_token: i64,
        now_utc: &str,
    ) -> AppResult<()>;

    // Graph Runs & Immutable Snapshots
    fn insert_graph_run(&self, row: &NewGraphRunRow) -> AppResult<GraphRunSummary>;
    fn get_graph_run_snapshot(&self, run_id: &GraphRunId)
        -> AppResult<Option<GraphRunSnapshotRow>>;
    fn list_graph_runs(&self, project_id: Option<&ProjectId>) -> AppResult<Vec<GraphRunSummary>>;
    #[allow(clippy::too_many_arguments)]
    fn update_graph_run_state(
        &self,
        run_id: &GraphRunId,
        status: GraphRunStatus,
        current_seq: i64,
        usage: &GraphRunUsage,
        error_code: Option<&str>,
        error_message: Option<&str>,
        intervention_reason: Option<&str>,
        fencing_token: Option<i64>,
        now_utc: &str,
    ) -> AppResult<()>;

    // Graph Node Executions
    fn insert_node_execution(
        &self,
        row: &NewNodeExecutionRow,
    ) -> AppResult<GraphNodeExecutionRecord>;
    #[allow(clippy::too_many_arguments)]
    fn update_node_execution(
        &self,
        node_exec_id: &NodeExecutionId,
        status: NodeExecutionStatus,
        output_digest: Option<&str>,
        output_json: Option<&str>,
        duration_ms: Option<u64>,
        error_code: Option<&str>,
        error_message: Option<&str>,
        provider_usage_json: Option<&str>,
        finished_at: Option<&str>,
        now_utc: &str,
    ) -> AppResult<()>;
    fn list_node_executions(&self, run_id: &GraphRunId)
        -> AppResult<Vec<GraphNodeExecutionRecord>>;

    // Tool Invocations & Validation Reports (Graph Run Scope)
    fn insert_tool_invocation(&self, row: &NewToolInvocationRow)
        -> AppResult<ToolInvocationRecord>;
    fn list_tool_invocations(&self, run_id: &GraphRunId) -> AppResult<Vec<ToolInvocationRecord>>;
    fn insert_run_validation_report(&self, row: &NewRunValidationReportRow) -> AppResult<()>;

    // Checkpoints, Journal & Graph Approvals
    fn insert_checkpoint(&self, row: &NewCheckpointRow) -> AppResult<CheckpointRecord>;
    fn list_checkpoints(&self, run_id: &GraphRunId) -> AppResult<Vec<CheckpointRecord>>;
    fn append_graph_journal(
        &self,
        run_id: &GraphRunId,
        entry_type: &str,
        payload_json: &str,
        recorded_at: &str,
    ) -> AppResult<JournalEntryRecord>;
    fn list_graph_journal(&self, run_id: &GraphRunId) -> AppResult<Vec<JournalEntryRecord>>;
    fn create_node_approval_request(
        &self,
        row: &NewNodeApprovalRequestRow,
    ) -> AppResult<ApprovalRequestRecord>;
    fn list_approvals_for_run(&self, run_id: &GraphRunId) -> AppResult<Vec<ApprovalRequestRecord>>;
    fn list_recovery_graph_runs(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>>;

    // Tool Registry
    fn upsert_tool_definition(
        &self,
        tool: &ToolDefinition,
        allow_overwrite: bool,
        now_utc: &str,
    ) -> AppResult<(ToolDefinition, String, String)>;
    fn list_tool_definitions(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<(ToolDefinition, String, String)>>;
    fn get_tool_definition(
        &self,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Option<(ToolDefinition, String, String)>>;
    fn set_tool_availability(
        &self,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
        availability: ToolAvailability,
        now_utc: &str,
    ) -> AppResult<(ToolDefinition, String, String)>;

    // Agent Provider / Model Profiles
    fn upsert_provider_profile(
        &self,
        profile: &AgentProviderProfile,
        allow_overwrite: bool,
        now_utc: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)>;
    fn list_provider_profiles(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<(AgentProviderProfile, String, String)>>;
    fn get_provider_profile(
        &self,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Option<(AgentProviderProfile, String, String)>>;
    fn set_provider_availability(
        &self,
        profile_id: &str,
        project_id: Option<&ProjectId>,
        availability: ProviderAvailability,
        now_utc: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)>;

    // ========================================================================
    // Mission 04: Engineering Loop, Tasks, Attempts & Evaluations
    // ========================================================================
    fn insert_mission(&self, row: &NewMissionRow) -> AppResult<MissionSummary>;
    fn get_mission(&self, mission_id: &MissionId) -> AppResult<Option<MissionSummary>>;
    fn list_missions(&self, project_id: Option<&ProjectId>) -> AppResult<Vec<MissionSummary>>;
    #[allow(clippy::too_many_arguments)]
    fn update_mission_metadata(
        &self,
        mission_id: &MissionId,
        expected_version: u32,
        title: Option<&str>,
        goal: Option<&str>,
        retry_budget: Option<u32>,
        default_validator_id: Option<&str>,
        execution_policy_json: Option<&str>,
        now_utc: &str,
    ) -> AppResult<MissionSummary>;
    fn update_mission_runtime_state(&self, patch: &MissionStatePatch) -> AppResult<MissionSummary>;

    fn insert_task(&self, row: &NewTaskRow) -> AppResult<TaskRecord>;
    fn get_task(&self, task_id: &TaskId) -> AppResult<Option<TaskRecord>>;
    fn list_tasks_for_mission(&self, mission_id: &MissionId) -> AppResult<Vec<TaskRecord>>;
    #[allow(clippy::too_many_arguments)]
    fn update_task_metadata(
        &self,
        task_id: &TaskId,
        expected_version: u32,
        title: Option<&str>,
        acceptance_criteria: Option<&str>,
        max_attempts: Option<u32>,
        validator_id: Option<&str>,
        validation_payload_json: Option<&str>,
        now_utc: &str,
    ) -> AppResult<TaskRecord>;
    fn bind_task_graph_row(&self, row: &BindTaskGraphRow) -> AppResult<TaskRecord>;
    fn reorder_mission_tasks(
        &self,
        mission_id: &MissionId,
        expected_mission_version: u32,
        ordered_task_ids: &[TaskId],
        now_utc: &str,
    ) -> AppResult<Vec<TaskRecord>>;
    fn update_task_runtime_state(&self, patch: &TaskStatePatch) -> AppResult<TaskRecord>;

    fn insert_task_attempt(&self, row: &NewTaskAttemptRow) -> AppResult<TaskAttemptRecord>;
    fn update_task_attempt(&self, patch: &TaskAttemptPatch) -> AppResult<TaskAttemptRecord>;
    fn list_task_attempts_for_mission(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskAttemptRecord>>;
    fn list_task_attempts_for_task(&self, task_id: &TaskId) -> AppResult<Vec<TaskAttemptRecord>>;

    fn insert_loop_evaluation(&self, row: &NewLoopEvaluationRow)
        -> AppResult<LoopEvaluationRecord>;
    fn list_loop_evaluations(&self, mission_id: &MissionId)
        -> AppResult<Vec<LoopEvaluationRecord>>;
    fn list_run_validation_reports_for_run(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<RunValidationReportRecord>>;
    fn list_run_validation_reports_for_mission(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<RunValidationReportRecord>>;
    fn list_graph_runs_for_mission(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<GraphRunSummary>>;
    fn list_orphan_graph_runs_for_task(&self, task_id: &TaskId) -> AppResult<Vec<GraphRunSummary>>;

    // ========================================================================
    // Personal MVP: Project Execution Config, Source Approvals, Sequential Runs, Processes, Git, Async Jobs
    // ========================================================================
    fn upsert_project_execution_config(
        &self,
        cfg: &UpsertProjectExecutionConfigRow,
    ) -> AppResult<ProjectExecutionConfig> {
        let _ = cfg;
        Err(AppError::Configuration {
            message: "project execution config store unavailable".to_string(),
        })
    }

    fn get_project_execution_config(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Option<ProjectExecutionConfig>> {
        let _ = project_id;
        Ok(None)
    }

    fn set_active_selected_project(
        &self,
        project_id: &ProjectId,
        now_utc: &str,
    ) -> AppResult<ProjectExecutionConfig> {
        let _ = (project_id, now_utc);
        Err(AppError::Configuration {
            message: "project execution config store unavailable".to_string(),
        })
    }

    fn get_active_selected_project_id(&self) -> AppResult<Option<ProjectId>> {
        Ok(None)
    }

    fn insert_source_approval(
        &self,
        row: &NewSourceApprovalRow,
    ) -> AppResult<SourceApprovalRecord> {
        let _ = row;
        Err(AppError::Configuration {
            message: "source approval store unavailable".to_string(),
        })
    }

    fn get_source_approval(&self, approval_id: &str) -> AppResult<Option<SourceApprovalRecord>> {
        let _ = approval_id;
        Ok(None)
    }

    fn list_source_approvals(
        &self,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        let _ = (project_id, mission_id);
        Ok(Vec::new())
    }

    fn decide_source_approval(
        &self,
        approval_id: &str,
        status: ApprovalRequestStatus,
        decided_by: &str,
        rationale: &str,
        decided_at: &str,
    ) -> AppResult<SourceApprovalRecord> {
        let _ = (approval_id, status, decided_by, rationale, decided_at);
        Err(AppError::Configuration {
            message: "source approval store unavailable".to_string(),
        })
    }

    fn insert_sequential_task_run(
        &self,
        row: &NewSequentialTaskRunRow,
    ) -> AppResult<SequentialTaskRunRecord> {
        let _ = row;
        Err(AppError::Configuration {
            message: "sequential task run store unavailable".to_string(),
        })
    }

    fn update_sequential_task_run(
        &self,
        patch: &SequentialTaskRunPatch,
    ) -> AppResult<SequentialTaskRunRecord> {
        let _ = patch;
        Err(AppError::Configuration {
            message: "sequential task run store unavailable".to_string(),
        })
    }

    fn get_sequential_task_run(
        &self,
        exec_id: &SequentialExecId,
    ) -> AppResult<Option<SequentialTaskRunRecord>> {
        let _ = exec_id;
        Ok(None)
    }

    fn list_sequential_task_runs(
        &self,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        let _ = (mission_id, task_id);
        Ok(Vec::new())
    }

    fn insert_process_execution(
        &self,
        row: &NewProcessExecutionRow,
    ) -> AppResult<ProcessExecutionRecord> {
        let _ = row;
        Err(AppError::Configuration {
            message: "process execution store unavailable".to_string(),
        })
    }

    fn update_process_execution(
        &self,
        patch: &ProcessExecutionPatch,
    ) -> AppResult<ProcessExecutionRecord> {
        let _ = patch;
        Err(AppError::Configuration {
            message: "process execution store unavailable".to_string(),
        })
    }

    fn get_process_execution(
        &self,
        proc_id: &ProcessExecutionId,
    ) -> AppResult<Option<ProcessExecutionRecord>> {
        let _ = proc_id;
        Ok(None)
    }

    fn list_process_executions(
        &self,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        let _ = (project_id, mission_id, task_id);
        Ok(Vec::new())
    }

    fn insert_git_commit_record(&self, row: &NewGitCommitRow) -> AppResult<GitCommitRecord> {
        let _ = row;
        Err(AppError::Configuration {
            message: "git commit store unavailable".to_string(),
        })
    }

    fn list_git_commit_records(&self, project_id: &ProjectId) -> AppResult<Vec<GitCommitRecord>> {
        let _ = project_id;
        Ok(Vec::new())
    }

    fn insert_async_job(&self, row: &NewAsyncJobRow) -> AppResult<AsyncJobRecord> {
        let _ = row;
        Err(AppError::Configuration {
            message: "async job store unavailable".to_string(),
        })
    }

    fn update_async_job(&self, patch: &AsyncJobPatch) -> AppResult<AsyncJobRecord> {
        let _ = patch;
        Err(AppError::Configuration {
            message: "async job store unavailable".to_string(),
        })
    }

    fn get_async_job(&self, job_id: &AsyncJobId) -> AppResult<Option<AsyncJobRecord>> {
        let _ = job_id;
        Ok(None)
    }

    fn list_async_jobs(&self, mission_id: Option<&MissionId>) -> AppResult<Vec<AsyncJobRecord>> {
        let _ = mission_id;
        Ok(Vec::new())
    }

    fn has_v5_mvp_schema(&self) -> bool {
        false
    }

    fn mark_inflight_mvp_rows_interrupted(&self, now_utc: &str) -> AppResult<u64> {
        let _ = now_utc;
        Ok(0)
    }
}

#[derive(Debug, Clone)]
pub struct UpsertProjectExecutionConfigRow {
    pub project_id: ProjectId,
    pub is_active_selected: Option<bool>,
    pub is_git_repo: bool,
    pub git_default_branch: Option<String>,
    pub agent_executable: Option<String>,
    pub agent_args_json: String,
    pub agent_timeout_secs: u64,
    pub test_executable: Option<String>,
    pub test_args_json: String,
    pub test_timeout_secs: u64,
    pub allow_self_approval: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct NewSourceApprovalRow {
    pub approval_id: String,
    pub project_id: ProjectId,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub exec_id: Option<SequentialExecId>,
    pub approval_kind: SourceApprovalKind,
    pub canonical_project_root: String,
    pub base_git_head: String,
    pub selected_files_json: String,
    pub diff_or_op_digest: String,
    pub summary: String,
    pub requested_by: String,
    pub expires_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewSequentialTaskRunRow {
    pub exec_id: SequentialExecId,
    pub mission_id: MissionId,
    pub task_id: TaskId,
    pub project_id: ProjectId,
    pub attempt_no: u32,
    pub status: SequentialTaskRunStatus,
    pub base_git_head: String,
    pub approval_id: Option<String>,
    pub started_at: String,
}

#[derive(Debug, Clone)]
pub struct SequentialTaskRunPatch {
    pub exec_id: SequentialExecId,
    pub status: SequentialTaskRunStatus,
    pub is_active: Option<bool>,
    pub approval_id: Option<Option<String>>,
    pub commit_approval_id: Option<Option<String>>,
    pub agent_exec_id: Option<Option<ProcessExecutionId>>,
    pub test_exec_id: Option<Option<ProcessExecutionId>>,
    pub post_agent_validation_status: Option<Option<ValidationStatus>>,
    pub post_agent_validation_digest: Option<Option<String>>,
    pub commit_sha: Option<Option<String>>,
    pub error_code: Option<Option<String>>,
    pub error_message: Option<Option<String>>,
    pub finished_at: Option<Option<String>>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewProcessExecutionRow {
    pub proc_id: ProcessExecutionId,
    pub project_id: ProjectId,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub exec_id: Option<SequentialExecId>,
    pub job_id: Option<AsyncJobId>,
    pub kind: ProcessExecutionKind,
    pub executable: String,
    pub args_json: String,
    pub working_dir: String,
    pub started_at: String,
}

#[derive(Debug, Clone)]
pub struct ProcessExecutionPatch {
    pub proc_id: ProcessExecutionId,
    pub status: ProcessExecutionStatus,
    pub exit_code: Option<Option<i32>>,
    pub stdout_redacted: String,
    pub stderr_redacted: String,
    pub output_truncated: bool,
    pub failure_reason: Option<Option<String>>,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewGitCommitRow {
    pub commit_record_id: GitCommitRecordId,
    pub project_id: ProjectId,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub exec_id: Option<SequentialExecId>,
    pub approval_id: String,
    pub branch_name: String,
    pub base_head_sha: String,
    pub commit_sha: String,
    pub commit_message: String,
    pub staged_files_json: String,
    pub staged_diff_digest: String,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewAsyncJobRow {
    pub job_id: AsyncJobId,
    pub project_id: Option<ProjectId>,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub operation: String,
    pub actor: String,
    pub correlation_id: String,
    pub idempotency_key: Option<String>,
    pub payload_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct AsyncJobPatch {
    pub job_id: AsyncJobId,
    pub status: AsyncJobStatus,
    pub result_json: Option<Option<String>>,
    pub output_tail: Option<String>,
    pub error_code: Option<Option<String>>,
    pub error_message: Option<Option<String>>,
    pub started_at: Option<Option<String>>,
    pub finished_at: Option<Option<String>>,
    pub now_utc: String,
}

// ============================================================================
// Mission 03 Storage Row Types & Graph Fault Injection Hook
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyCheckOutcome {
    Acquired,
    AlreadyCompleted { response_json: Option<String> },
    InProgress,
}

pub use crate::daemon::singleton::VerifiedDeadOwnerProof;

/// Canonical SQLite singleton lock resource key ratified by REV-05 / ADR-0007.
pub const SINGLETON_LOCK_KEY: &str = "system:engine:singleton";

/// Owner prefix recorded on clean daemon shutdown (`release_singleton_lock_in_place`)
/// so the monotonic `fencing_token` row stays intact across restarts.
pub const SINGLETON_RELEASED_OWNER_PREFIX: &str = "released:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenewedLockInfo {
    pub resource_key: String,
    pub owner_id: String,
    pub fencing_token: i64,
    pub heartbeat_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionLockInfo {
    pub resource_key: String,
    pub owner_id: String,
    pub fencing_token: i64,
    pub heartbeat_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone)]
pub struct NewGraphRunRow {
    pub run_id: GraphRunId,
    pub project_id: ProjectId,
    pub task_id: Option<gantry_domain::TaskId>,
    pub graph_id: String,
    pub graph_version: String,
    pub definition_digest: String,
    pub source_path: Option<String>,
    pub compiler_version: String,
    pub compiled_plan_hash: String,
    pub definition_json: String,
    pub pinned_tools_json: String,
    pub pinned_providers_json: String,
    pub inputs_json: String,
    pub inputs_digest: String,
    pub budget_json: String,
    pub correlation_id: String,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct GraphRunSnapshotRow {
    pub summary: GraphRunSummary,
    pub source_path: Option<String>,
    pub definition_json: String,
    pub pinned_tools_json: String,
    pub pinned_providers_json: String,
    pub inputs_json: String,
    pub inputs_digest: String,
    pub budget_json: String,
    pub correlation_id: String,
    pub fencing_token: i64,
}

#[derive(Debug, Clone)]
pub struct NewNodeExecutionRow {
    pub node_exec_id: NodeExecutionId,
    pub run_id: GraphRunId,
    pub node_id: String,
    pub node_type: GraphNodeType,
    pub loop_path: String,
    pub attempt: u32,
    pub status: NodeExecutionStatus,
    pub input_json: Option<String>,
    pub side_effect_class: Option<SideEffectClass>,
    pub is_idempotent: bool,
    pub started_at: Option<String>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewToolInvocationRow {
    pub invocation_id: ToolInvocationId,
    pub run_id: GraphRunId,
    pub node_exec_id: NodeExecutionId,
    pub tool_id: String,
    pub tool_version: String,
    pub side_effect_class: SideEffectClass,
    pub is_idempotent: bool,
    pub args_summary_redacted: String,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
    pub output_digest: Option<String>,
    pub invoked_at: String,
}

#[derive(Debug, Clone)]
pub struct NewRunValidationReportRow {
    pub report_id: ValidationReportId,
    pub project_id: ProjectId,
    pub run_id: GraphRunId,
    pub validator_id: String,
    pub status: ValidationStatus,
    pub violations_json: String,
    pub report_digest: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewCheckpointRow {
    pub checkpoint_id: CheckpointId,
    pub run_id: GraphRunId,
    pub journal_seq: i64,
    pub state_json: String,
    pub state_digest: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewNodeApprovalRequestRow {
    pub approval_id: ApprovalRequestId,
    pub project_id: ProjectId,
    pub node_exec_id: NodeExecutionId,
    pub approval_mode: ApprovalMode,
    pub bound_hash: String,
    pub pre_image_hashes_json: String,
    pub scope_summary: String,
    pub expires_at: String,
    pub now_utc: String,
}

/// Deterministic crash/fault injection boundaries for Graph Runtime recovery tests (§7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphFaultPoint {
    BeforeNodeIntent,
    AfterNodeIntentBeforeExec,
    AfterSideEffectBeforePersist,
    AfterResultPersistBeforeCheckpoint,
    AfterCheckpoint,
}

pub trait GraphFaultHook: Send + Sync {
    fn check(&self, point: GraphFaultPoint, node_id: &str) -> AppResult<()>;
}

pub struct NoopGraphFaultHook;

impl GraphFaultHook for NoopGraphFaultHook {
    fn check(&self, _point: GraphFaultPoint, _node_id: &str) -> AppResult<()> {
        Ok(())
    }
}

#[cfg(feature = "test-fault-injection")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopFaultPoint {
    AfterGraphRunBeforeInsertTaskAttempt,
    FailOrphanGraphRunCancel,
    AfterCancelLocksAcquiredBeforeCancel,
}

#[cfg(feature = "test-fault-injection")]
pub trait LoopFaultHook: Send + Sync {
    fn check(&self, point: LoopFaultPoint) -> AppResult<()>;
}

// ============================================================================
// Mission 04 Storage Row & Patch Types
// ============================================================================

#[derive(Debug, Clone)]
pub struct NewMissionRow {
    pub mission_id: MissionId,
    pub project_id: ProjectId,
    pub snapshot_id: HarnessSnapshotId,
    pub title: String,
    pub goal: String,
    pub retry_budget: u32,
    pub default_validator_id: String,
    pub plan_origin: PlanOrigin,
    pub execution_policy_json: String,
    pub created_by: String,
    pub idempotency_key: Option<String>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct MissionStatePatch {
    pub mission_id: MissionId,
    pub expected_version: Option<u32>,
    pub status: MissionStatus,
    pub plan_hash: Option<Option<String>>,
    pub plan_frozen_at: Option<Option<String>>,
    pub retries_used: Option<u32>,
    pub active_task_id: Option<Option<TaskId>>,
    pub pause_requested: Option<bool>,
    pub paused_from_status: Option<Option<MissionStatus>>,
    pub blocked_reason: Option<Option<String>>,
    pub last_error_code: Option<Option<String>>,
    pub last_error_message: Option<Option<String>>,
    pub fencing_token: Option<i64>,
    pub started_at: Option<Option<String>>,
    pub completed_at: Option<Option<String>>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewTaskRow {
    pub task_id: TaskId,
    pub mission_id: MissionId,
    pub seq_no: u32,
    pub title: String,
    pub acceptance_criteria: String,
    pub assigned_graph_ref: Option<String>,
    pub max_attempts: u32,
    pub validator_id: String,
    pub validation_payload_json: String,
    pub graph_path: Option<String>,
    pub graph_id: Option<String>,
    pub graph_version: Option<String>,
    pub graph_definition_digest: Option<String>,
    pub graph_inputs_json: String,
    pub granted_permissions_json: String,
    pub idempotency_key: Option<String>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct BindTaskGraphRow {
    pub task_id: TaskId,
    pub expected_version: u32,
    pub assigned_graph_ref: String,
    pub graph_path: Option<String>,
    pub graph_id: String,
    pub graph_version: String,
    pub graph_definition_digest: String,
    pub graph_inputs_json: String,
    pub granted_permissions_json: String,
    pub validator_id: Option<String>,
    pub validation_payload_json: Option<String>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct TaskStatePatch {
    pub task_id: TaskId,
    pub status: TaskStatus,
    pub attempt_count: Option<u32>,
    pub latest_run_id: Option<Option<GraphRunId>>,
    pub latest_evaluation_id: Option<Option<EvaluationId>>,
    pub latest_validation_report_id: Option<Option<ValidationReportId>>,
    pub blocked_reason: Option<Option<String>>,
    pub last_error_code: Option<Option<String>>,
    pub last_error_message: Option<Option<String>>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewTaskAttemptRow {
    pub attempt_id: TaskAttemptId,
    pub mission_id: MissionId,
    pub task_id: TaskId,
    pub attempt_no: u32,
    pub run_id: GraphRunId,
    pub status: String,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct TaskAttemptPatch {
    pub attempt_id: TaskAttemptId,
    pub status: String,
    pub is_active: Option<bool>,
    pub validation_report_id: Option<Option<ValidationReportId>>,
    pub validation_status: Option<Option<ValidationStatus>>,
    pub validation_digest: Option<Option<String>>,
    pub evaluation_id: Option<Option<EvaluationId>>,
    pub retry_safety_decision: Option<Option<RetrySafetyDecision>>,
    pub retry_safety_reason: Option<Option<String>>,
    pub retry_safety_evidence_json: Option<Option<String>>,
    pub error_code: Option<Option<String>>,
    pub error_message: Option<Option<String>>,
    pub finished_at: Option<Option<String>>,
    pub now_utc: String,
}

#[derive(Debug, Clone)]
pub struct NewLoopEvaluationRow {
    pub evaluation_id: EvaluationId,
    pub mission_id: MissionId,
    pub task_id: Option<TaskId>,
    pub attempt_no: u32,
    pub verdict: EvaluationVerdict,
    pub summary: String,
    pub evidence_json: String,
    pub evaluated_at: String,
    pub run_id: Option<GraphRunId>,
    pub attempt_id: Option<TaskAttemptId>,
    pub validation_report_id: Option<ValidationReportId>,
    pub validation_status: Option<ValidationStatus>,
    pub validation_digest: Option<String>,
    pub retry_safety_decision: RetrySafetyDecision,
    pub retry_allowed: bool,
    pub retry_reason: String,
    pub reason_code: String,
    pub stage: String,
    pub next_mission_status: MissionStatus,
    pub next_task_status: TaskStatus,
}
