use gantry_domain::{
    ApprovalDecisionId, ApprovalMode, ApprovalRequestId, ApprovalRequestStatus, ArtifactKind,
    ChangeItemId, ChangeOperationKind, ChangeOrigin, ChangeRequestId, ChangeRequestStatus,
    CorrelationId, ExpectedFileState, GraphRunId, HarnessArtifactId, HarnessDiagnostic,
    HarnessSnapshotId, ItemApplyState, NodeExecutionId, PlanOrigin, ProjectId, ProjectStatus,
    ProtectionLevel, ScanId, UtcTimestamp, ValidationReportId, ValidationStatus,
};
use serde::{Deserialize, Serialize};

// ============================================================================
// Project Registry DTOs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterProjectRequest {
    pub name: String,
    pub root_path: String,
    #[serde(default = "default_adapter_profile")]
    pub adapter_profile: String,
    #[serde(default)]
    pub description: String,
}

fn default_adapter_profile() -> String {
    "generic".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProjectMetadataRequest {
    pub project_id: ProjectId,
    pub name: Option<String>,
    pub adapter_profile: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub project_id: ProjectId,
    pub name: String,
    pub root_path: String,
    pub display_root_path: String,
    pub canonical_root_key: String,
    pub adapter_profile: String,
    pub description: String,
    pub status: ProjectStatus,
    pub root_available: bool,
    pub adapter_capabilities: Vec<String>,
    pub secret_refs: Vec<String>,
    pub last_scan_at: Option<String>,
    pub last_scan_status: Option<String>,
    pub last_snapshot_id: Option<HarnessSnapshotId>,
    pub harness_health: Option<ValidationStatus>,
    pub created_at: UtcTimestamp,
    pub updated_at: UtcTimestamp,
}

// ============================================================================
// Harness Inspection & Scan DTOs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessArtifactSummary {
    pub artifact_id: HarnessArtifactId,
    pub project_id: ProjectId,
    pub snapshot_id: Option<HarnessSnapshotId>,
    pub kind: ArtifactKind,
    pub logical_key: String,
    pub relative_path: String,
    pub semver: Option<String>,
    pub content_sha256: String,
    pub protection_level: ProtectionLevel,
    pub indexed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessArtifactDetail {
    pub summary: HarnessArtifactSummary,
    pub source_text: String,
    pub parsed_metadata: Option<serde_json::Value>,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub disk_sha256: Option<String>,
    pub drifted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessSnapshotSummary {
    pub snapshot_id: HarnessSnapshotId,
    pub project_id: ProjectId,
    pub manifest_version: String,
    pub content_digest: String,
    pub artifact_count: usize,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessScanResult {
    pub scan_id: ScanId,
    pub project_id: ProjectId,
    pub snapshot_id: Option<HarnessSnapshotId>,
    pub validation_report_id: ValidationReportId,
    pub status: ValidationStatus,
    pub manifest_version: String,
    pub content_digest: String,
    pub artifact_count: usize,
    pub warning_count: usize,
    pub error_count: usize,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub artifacts: Vec<HarnessArtifactSummary>,
    pub started_at: UtcTimestamp,
    pub completed_at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessOverview {
    pub project: ProjectRecord,
    pub latest_snapshot: Option<HarnessSnapshotSummary>,
    pub latest_validation_status: Option<ValidationStatus>,
    pub manifest_present: bool,
    pub manifest_version: Option<String>,
    pub artifact_counts: ArtifactCounts,
    pub diagnostics: Vec<HarnessDiagnostic>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactCounts {
    pub total: usize,
    pub manifest: usize,
    pub policy: usize,
    pub validator: usize,
    pub skill: usize,
    pub reference_doc: usize,
    pub graph_template: usize,
    pub adapter_config: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessValidationResult {
    pub report_id: ValidationReportId,
    pub project_id: ProjectId,
    pub scope: String,
    pub snapshot_id: Option<HarnessSnapshotId>,
    pub change_id: Option<ChangeRequestId>,
    pub status: ValidationStatus,
    pub content_digest: String,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub started_at: UtcTimestamp,
    pub completed_at: UtcTimestamp,
}

// ============================================================================
// Change Request, Plan, Diff, Approval, Apply, Rollback & Recovery DTOs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateChangeRequestInput {
    pub project_id: ProjectId,
    pub prompt_or_summary: String,
    pub origin: ChangeOrigin,
    #[serde(default)]
    pub requested_approval_mode: Option<ApprovalMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePlanOperationInput {
    pub relative_path: String,
    pub operation: ChangeOperationKind,
    pub proposed_content: Option<String>,
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetChangePlanInput {
    pub change_id: ChangeRequestId,
    pub plan_origin: PlanOrigin,
    pub operations: Vec<ChangePlanOperationInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeItemRecord {
    pub item_id: ChangeItemId,
    pub change_id: ChangeRequestId,
    pub seq_order: u32,
    pub relative_path: String,
    pub operation: ChangeOperationKind,
    pub expected_state: ExpectedFileState,
    pub pre_image_sha256: Option<String>,
    pub post_image_sha256: Option<String>,
    pub old_size_bytes: Option<u64>,
    pub new_size_bytes: Option<u64>,
    pub diff_text: Option<String>,
    pub is_protected: bool,
    pub is_binary: bool,
    pub rationale: String,
    pub staged_rel_path: Option<String>,
    pub backup_rel_path: Option<String>,
    pub apply_state: ItemApplyState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecisionRecord {
    pub decision_id: ApprovalDecisionId,
    pub approval_id: ApprovalRequestId,
    pub decision: String,
    pub approval_mode: ApprovalMode,
    pub bound_hash: String,
    pub actor: String,
    pub rationale: String,
    pub decided_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequestRecord {
    pub approval_id: ApprovalRequestId,
    pub project_id: ProjectId,
    pub change_id: Option<ChangeRequestId>,
    #[serde(default)]
    pub run_id: Option<GraphRunId>,
    #[serde(default)]
    pub node_exec_id: Option<NodeExecutionId>,
    pub approval_mode: ApprovalMode,
    pub bound_hash: String,
    pub pre_image_hashes_json: String,
    pub scope_summary: String,
    pub status: ApprovalRequestStatus,
    pub expires_at: String,
    pub created_at: String,
    pub updated_at: String,
    pub decisions: Vec<ApprovalDecisionRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequestSummary {
    pub change_id: ChangeRequestId,
    pub project_id: ProjectId,
    pub base_snapshot_id: Option<HarnessSnapshotId>,
    pub origin: ChangeOrigin,
    pub plan_origin: PlanOrigin,
    pub plan_version: u32,
    pub approval_mode: ApprovalMode,
    pub status: ChangeRequestStatus,
    pub prompt_or_summary: String,
    pub plan_hash: Option<String>,
    pub validation_report_id: Option<ValidationReportId>,
    pub validation_status: Option<ValidationStatus>,
    pub rollback_source_change_id: Option<ChangeRequestId>,
    pub requires_intervention: bool,
    pub intervention_reason: Option<String>,
    pub correlation_id: CorrelationId,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequestDetail {
    pub summary: ChangeRequestSummary,
    pub items: Vec<ChangeItemRecord>,
    pub latest_validation: Option<HarnessValidationResult>,
    pub approvals: Vec<ApprovalRequestRecord>,
    pub journal_entries: Vec<JournalEntryRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiffEntry {
    pub seq_order: u32,
    pub relative_path: String,
    pub operation: ChangeOperationKind,
    pub is_protected: bool,
    pub is_binary: bool,
    pub pre_image_sha256: Option<String>,
    pub post_image_sha256: Option<String>,
    pub old_size_bytes: Option<u64>,
    pub new_size_bytes: Option<u64>,
    pub unified_diff: String,
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePlanDiff {
    pub change_id: ChangeRequestId,
    pub plan_version: u32,
    pub plan_hash: String,
    pub plan_origin: PlanOrigin,
    pub files: Vec<FileDiffEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyStatusSummary {
    pub change_id: ChangeRequestId,
    pub status: ChangeRequestStatus,
    pub plan_hash: Option<String>,
    pub requires_intervention: bool,
    pub intervention_reason: Option<String>,
    pub applied_count: usize,
    pub rolled_back_count: usize,
    pub failed_count: usize,
    pub items: Vec<ChangeItemRecord>,
    pub journal_entries: Vec<JournalEntryRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntryRecord {
    pub journal_seq: i64,
    pub journal_scope: String,
    pub change_id: Option<ChangeRequestId>,
    pub entry_type: String,
    pub payload_json: String,
    pub prev_hash: String,
    pub entry_hash: String,
    pub recorded_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryCandidate {
    pub change_id: ChangeRequestId,
    pub project_id: ProjectId,
    pub status: ChangeRequestStatus,
    pub requires_intervention: bool,
    pub intervention_reason: Option<String>,
    pub recommended_action: String,
    pub journal_tail_type: Option<String>,
    pub item_states: Vec<(String, ItemApplyState)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryInspection {
    pub project_id: Option<ProjectId>,
    pub candidates: Vec<RecoveryCandidate>,
    pub checked_at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEventRecord {
    pub audit_seq: i64,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateRollbackRequestInput {
    pub source_change_id: ChangeRequestId,
    pub rationale: String,
}
