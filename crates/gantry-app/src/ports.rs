use gantry_domain::{
    ApprovalMode, ApprovalRequestId, ApprovalRequestStatus, ChangeItemId, ChangeOperationKind,
    ChangeRequestId, ChangeRequestStatus, HarnessSnapshotId, ItemApplyState, PlanOrigin, ProjectId,
    ProjectStatus, ScanId, UtcTimestamp, ValidationReportId, ValidationStatus,
};
use gantry_harness::{ClassifiedArtifact, HarnessSourceFile};
use serde::{Deserialize, Serialize};

use crate::dto::{
    ApprovalDecisionRecord, ApprovalRequestRecord, AuditEventRecord, ChangeItemRecord,
    ChangeRequestSummary, HarnessArtifactSummary, HarnessSnapshotSummary, HarnessValidationResult,
    JournalEntryRecord, ProjectRecord,
};
use crate::error::AppResult;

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
}
