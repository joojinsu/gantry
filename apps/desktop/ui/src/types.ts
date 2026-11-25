export interface PlatformInfo {
  product_name: string;
  version: string;
  package_prefix: string;
  execution_mode: string;
  architecture_layers: string[];
  canonical_table_count: number;
  server_time_utc: string;
}

export interface AppliedMigrationInfo {
  version: number;
  name: string;
  checksum_sha256: string;
  applied_at: string;
}

export interface StorageStatus {
  driver: string;
  database_path: string;
  file_backed: boolean;
  journal_mode: string;
  foreign_keys_enabled: boolean;
  busy_timeout_ms: number;
  quick_check_ok: boolean;
  canonical_tables_expected: number;
  canonical_tables_present: number;
  missing_tables: string[];
  applied_migrations: AppliedMigrationInfo[];
  checked_at_utc: string;
}

export type ProjectStatus = 'Active' | 'Archived';
export type ValidationStatus = 'Pass' | 'Warn' | 'Fail';
export type DiagnosticSeverity = 'Info' | 'Warn' | 'Error';
export type ArtifactKind =
  | 'Manifest'
  | 'Policy'
  | 'Validator'
  | 'Skill'
  | 'ReferenceDoc'
  | 'GraphTemplate'
  | 'AdapterConfig';
export type ProtectionLevel = 'AllowedWrite' | 'Protected' | 'Forbidden';
export type ChangeOrigin = 'DirectEdit' | 'AiNaturalLanguage' | 'Rollback';
export type PlanOrigin = 'Manual' | 'Imported' | 'PlannerAdapter' | 'RollbackGenerated';
export type ApprovalMode = 'DirectUserCommit' | 'ExplicitGate';
export type ChangeOperationKind = 'Create' | 'Modify' | 'Delete';
export type ChangeRequestStatus =
  | 'Requested'
  | 'Planning'
  | 'Planned'
  | 'Validating'
  | 'ValidationFailed'
  | 'PendingApproval'
  | 'Approved'
  | 'Applying'
  | 'StaleConflict'
  | 'Applied'
  | 'Rejected'
  | 'Expired'
  | 'RolledBack';

export interface HarnessDiagnostic {
  code: string;
  severity: DiagnosticSeverity;
  path: string | null;
  line: number | null;
  column: number | null;
  message: string;
}

export interface ProjectRecord {
  project_id: string;
  name: string;
  root_path: string;
  display_root_path: string;
  canonical_root_key: string;
  adapter_profile: string;
  description: string;
  status: ProjectStatus;
  root_available: boolean;
  adapter_capabilities: string[];
  secret_refs: string[];
  last_scan_at: string | null;
  last_scan_status: string | null;
  last_snapshot_id: string | null;
  harness_health: ValidationStatus | null;
  created_at: string;
  updated_at: string;
}

export interface HarnessArtifactSummary {
  artifact_id: string;
  project_id: string;
  snapshot_id: string | null;
  kind: ArtifactKind;
  logical_key: string;
  relative_path: string;
  semver: string | null;
  content_sha256: string;
  protection_level: ProtectionLevel;
  indexed_at: string;
}

export interface HarnessArtifactDetail {
  summary: HarnessArtifactSummary;
  source_text: string;
  parsed_metadata: unknown;
  diagnostics: HarnessDiagnostic[];
  disk_sha256: string | null;
  drifted: boolean;
}

export interface HarnessSnapshotSummary {
  snapshot_id: string;
  project_id: string;
  manifest_version: string;
  content_digest: string;
  artifact_count: number;
  created_at: string;
}

export interface ArtifactCounts {
  total: number;
  manifest: number;
  policy: number;
  validator: number;
  skill: number;
  reference_doc: number;
  graph_template: number;
  adapter_config: number;
}

export interface HarnessOverview {
  project: ProjectRecord;
  latest_snapshot: HarnessSnapshotSummary | null;
  latest_validation_status: ValidationStatus | null;
  manifest_present: boolean;
  manifest_version: string | null;
  artifact_counts: ArtifactCounts;
  diagnostics: HarnessDiagnostic[];
}

export interface HarnessScanResult {
  scan_id: string;
  project_id: string;
  snapshot_id: string | null;
  validation_report_id: string;
  status: ValidationStatus;
  manifest_version: string;
  content_digest: string;
  artifact_count: number;
  warning_count: number;
  error_count: number;
  diagnostics: HarnessDiagnostic[];
  artifacts: HarnessArtifactSummary[];
  started_at: string;
  completed_at: string;
}

export interface HarnessValidationResult {
  report_id: string;
  project_id: string;
  scope: string;
  snapshot_id: string | null;
  change_id: string | null;
  status: ValidationStatus;
  content_digest: string;
  diagnostics: HarnessDiagnostic[];
  started_at: string;
  completed_at: string;
}

export interface ChangeItemRecord {
  item_id: string;
  change_id: string;
  seq_order: number;
  relative_path: string;
  operation: ChangeOperationKind;
  expected_state: 'Absent' | 'Present';
  pre_image_sha256: string | null;
  post_image_sha256: string | null;
  old_size_bytes: number | null;
  new_size_bytes: number | null;
  diff_text: string | null;
  is_protected: boolean;
  is_binary: boolean;
  rationale: string;
  apply_state: string;
}

export interface ApprovalDecisionRecord {
  decision_id: string;
  approval_id: string;
  decision: string;
  approval_mode: ApprovalMode;
  bound_hash: string;
  actor: string;
  rationale: string;
  decided_at: string;
}

export interface ApprovalRequestRecord {
  approval_id: string;
  project_id: string;
  change_id: string | null;
  approval_mode: ApprovalMode;
  bound_hash: string;
  pre_image_hashes_json: string;
  scope_summary: string;
  status: 'Pending' | 'Approved' | 'Rejected' | 'Expired' | 'Cancelled';
  expires_at: string;
  created_at: string;
  updated_at: string;
  decisions: ApprovalDecisionRecord[];
}

export interface JournalEntryRecord {
  journal_seq: number;
  journal_scope: string;
  change_id: string | null;
  entry_type: string;
  payload_json: string;
  prev_hash: string;
  entry_hash: string;
  recorded_at: string;
}

export interface ChangeRequestSummary {
  change_id: string;
  project_id: string;
  base_snapshot_id: string | null;
  origin: ChangeOrigin;
  plan_origin: PlanOrigin;
  plan_version: number;
  approval_mode: ApprovalMode;
  status: ChangeRequestStatus;
  prompt_or_summary: string;
  plan_hash: string | null;
  validation_report_id: string | null;
  validation_status: ValidationStatus | null;
  rollback_source_change_id: string | null;
  requires_intervention: boolean;
  intervention_reason: string | null;
  correlation_id: string;
  created_by: string;
  created_at: string;
  updated_at: string;
}

export interface ChangeRequestDetail {
  summary: ChangeRequestSummary;
  items: ChangeItemRecord[];
  latest_validation: HarnessValidationResult | null;
  approvals: ApprovalRequestRecord[];
  journal_entries: JournalEntryRecord[];
}

export interface FileDiffEntry {
  seq_order: number;
  relative_path: string;
  operation: ChangeOperationKind;
  is_protected: boolean;
  is_binary: boolean;
  pre_image_sha256: string | null;
  post_image_sha256: string | null;
  old_size_bytes: number | null;
  new_size_bytes: number | null;
  unified_diff: string;
  rationale: string;
}

export interface ChangePlanDiff {
  change_id: string;
  plan_version: number;
  plan_hash: string;
  plan_origin: PlanOrigin;
  files: FileDiffEntry[];
}

export interface ApplyStatusSummary {
  change_id: string;
  status: ChangeRequestStatus;
  plan_hash: string | null;
  requires_intervention: boolean;
  intervention_reason: string | null;
  applied_count: number;
  rolled_back_count: number;
  failed_count: number;
  items: ChangeItemRecord[];
  journal_entries: JournalEntryRecord[];
}

export interface RecoveryCandidate {
  change_id: string;
  project_id: string;
  status: ChangeRequestStatus;
  requires_intervention: boolean;
  intervention_reason: string | null;
  recommended_action: string;
  journal_tail_type: string | null;
  item_states: [string, string][];
}

export interface RecoveryInspection {
  project_id: string | null;
  candidates: RecoveryCandidate[];
  checked_at: string;
}

export interface AuditEventRecord {
  audit_seq: number;
  project_id: string | null;
  correlation_id: string;
  actor: string;
  action: string;
  target_ref: string;
  policy_decision: string;
  outcome: string;
  details_digest: string;
  created_at: string;
}
