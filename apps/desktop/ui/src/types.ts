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

// ============================================================================
// Mission 03: Graph Studio, Runtime, Tool Registry, Provider Profiles & Events
// ============================================================================

export type GraphNodeType =
  | 'AgentNode'
  | 'ToolNode'
  | 'ValidatorNode'
  | 'ApprovalGateNode'
  | 'DecisionNode'
  | 'ParallelJoinNode'
  | 'BoundedLoopNode';

export type GraphRunStatus =
  | 'Created'
  | 'Queued'
  | 'Running'
  | 'WaitingApproval'
  | 'Cancelling'
  | 'Interrupted'
  | 'Recovering'
  | 'NeedsIntervention'
  | 'Succeeded'
  | 'Failed'
  | 'Cancelled';

export type NodeExecutionStatus =
  | 'Queued'
  | 'Running'
  | 'WaitingApproval'
  | 'Succeeded'
  | 'Failed'
  | 'Cancelled'
  | 'Skipped';

export type SideEffectClass = 'ReadOnly' | 'WorkspaceWrite' | 'ProcessExec' | 'ExternalNetwork';
export type ToolAvailability = 'Enabled' | 'Disabled' | 'Deprecated';
export type ProviderAvailability = 'Enabled' | 'Disabled';
export type ProviderKind =
  | 'Mock'
  | 'OpenAiCompatible'
  | 'AnthropicCompatible'
  | 'GeminiCompatible'
  | 'LocalOllama';

export interface GraphBudget {
  max_tokens: number;
  max_steps: number;
  max_elapsed_ms: number;
  max_parallelism: number;
  max_total_loop_iterations: number;
}

export interface GraphRunUsage {
  total_tokens: number;
  total_steps: number;
  elapsed_ms: number;
  total_loop_iterations: number;
  peak_parallelism: number;
}

export interface GraphNodeSpec {
  node_id: string;
  display_name: string;
  node_type: GraphNodeType;
  config: Record<string, unknown>;
}

export interface GraphEdgeSpec {
  edge_id: string;
  from_node: string;
  from_port: string;
  to_node: string;
  to_port: string;
  kind: { kind: string; branch?: string };
}

export interface GraphDefinition {
  schema_version: number;
  graph_id: string;
  name: string;
  version: string;
  description: string;
  budget: GraphBudget;
  nodes: GraphNodeSpec[];
  edges: GraphEdgeSpec[];
}

export interface CompiledGraphPlan {
  graph_id: string;
  graph_version: string;
  schema_version: number;
  compiler_version: string;
  canonical_json: string;
  definition_digest: string;
  compiled_plan_hash: string;
  topological_order: string[];
  entry_nodes: string[];
  terminal_nodes: string[];
  pinned_tool_refs: string[];
  pinned_provider_refs: string[];
  total_node_count: number;
  total_edge_count: number;
  max_nesting_depth: number;
}

export interface GraphDefinitionSummary {
  project_id: string;
  relative_path: string;
  graph_id: string | null;
  name: string | null;
  version: string | null;
  definition_digest: string | null;
  status: ValidationStatus;
  node_count: number;
  edge_count: number;
  diagnostics_count: number;
}

export interface GraphDefinitionDetail {
  project_id: string;
  relative_path: string;
  raw_json: string;
  status: ValidationStatus;
  diagnostics: HarnessDiagnostic[];
  definition: GraphDefinition | null;
  plan: CompiledGraphPlan | null;
}

export interface GraphValidationResult {
  project_id: string;
  source_path: string | null;
  status: ValidationStatus;
  diagnostics: HarnessDiagnostic[];
  plan: CompiledGraphPlan | null;
}

export interface GraphRunSummary {
  run_id: string;
  project_id: string;
  task_id: string | null;
  graph_id: string;
  graph_version: string;
  definition_digest: string;
  compiled_plan_hash: string;
  compiler_version: string;
  status: GraphRunStatus;
  current_seq: number;
  error_code: string | null;
  error_message: string | null;
  intervention_reason: string | null;
  usage: GraphRunUsage;
  created_at: string;
  updated_at: string;
}

export interface GraphNodeExecutionRecord {
  node_exec_id: string;
  run_id: string;
  node_id: string;
  node_type: GraphNodeType;
  loop_path: string;
  attempt: number;
  status: NodeExecutionStatus;
  output_digest: string | null;
  duration_ms: number | null;
  error_code: string | null;
  error_message: string | null;
  side_effect_class: SideEffectClass | null;
  is_idempotent: boolean;
  started_at: string | null;
  finished_at: string | null;
}

export interface ToolInvocationRecord {
  invocation_id: string;
  run_id: string;
  node_exec_id: string;
  tool_id: string;
  tool_version: string;
  side_effect_class: SideEffectClass;
  is_idempotent: boolean;
  args_summary_redacted: string;
  exit_code: number | null;
  duration_ms: number | null;
  output_digest: string | null;
  invoked_at: string;
}

export interface CheckpointRecord {
  checkpoint_id: string;
  run_id: string;
  journal_seq: number;
  state_json: string;
  state_digest: string;
  created_at: string;
}

export interface GraphRunDetail {
  run: GraphRunSummary;
  source_path: string | null;
  pinned_tools: string[];
  pinned_providers: string[];
  inputs: Record<string, unknown>;
  inputs_digest: string;
  budget: GraphBudget;
  definition: GraphDefinition;
  node_executions: GraphNodeExecutionRecord[];
  tool_invocations: ToolInvocationRecord[];
  checkpoints: CheckpointRecord[];
  approvals: ApprovalRequestRecord[];
  journal: JournalEntryRecord[];
}

export interface GraphRecoveryCandidate {
  run_id: string;
  project_id: string;
  graph_id: string;
  status: GraphRunStatus;
  classification: string;
  reason: string;
  last_journal_seq: number;
}

export interface GraphRecoveryInspection {
  candidates: GraphRecoveryCandidate[];
}

export interface SimpleSchema {
  root_type: string;
  required_fields: string[];
  properties: Record<string, string>;
  max_bytes: number | null;
}

export interface ToolRecord {
  tool_id: string;
  version: string;
  project_id: string | null;
  display_name: string;
  description: string;
  input_schema: SimpleSchema;
  output_schema: SimpleSchema;
  capabilities: string[];
  required_permissions: string[];
  side_effect_class: SideEffectClass;
  is_idempotent: boolean;
  timeout_ms: number;
  max_output_bytes: number;
  availability: ToolAvailability;
  created_at: string;
  updated_at: string;
}

export interface ProviderCapabilities {
  supports_streaming: boolean;
  supports_structured_output: boolean;
  supports_tool_calling: boolean;
  supports_multimodal: boolean;
  max_context_tokens: number;
  max_output_tokens: number;
  rate_limit_rpm: number | null;
}

export interface ProviderProfileRecord {
  profile_id: string;
  project_id: string | null;
  provider_id: string;
  provider_kind: ProviderKind;
  provider_version: string;
  model_id: string;
  display_name: string;
  has_secret_ref: boolean;
  secret_ref_masked: string | null;
  capabilities: ProviderCapabilities;
  availability: ProviderAvailability;
  created_at: string;
  updated_at: string;
}

export interface ProviderValidationResult {
  profile_id: string;
  valid: boolean;
  diagnostics: HarnessDiagnostic[];
}

export interface EventEnvelope {
  event_seq: number;
  project_id: string | null;
  category: string;
  event_type: string;
  correlation_id: string;
  entity_ref: string;
  payload_json: string;
  emitted_at: string;
}

export interface EventPollResult {
  after_seq: number;
  latest_seq: number;
  events: EventEnvelope[];
  resync_required: boolean;
}

// ============================================================================
// Mission 04: Engineering Loop, Missions, Tasks, Attempts & Retry Safety
// ============================================================================

export type MissionStatus =
  | 'Requested'
  | 'Analyzing'
  | 'Planning'
  | 'Executing'
  | 'Validating'
  | 'Evaluating'
  | 'Retrying'
  | 'Blocked'
  | 'Paused'
  | 'Completed'
  | 'Failed'
  | 'Cancelled';

export type TaskStatus =
  | 'Pending'
  | 'Queued'
  | 'Running'
  | 'Validating'
  | 'Retrying'
  | 'Blocked'
  | 'Completed'
  | 'Failed'
  | 'Cancelled';

export type EvaluationVerdict =
  | 'Pass'
  | 'RetryableFailure'
  | 'EscalationRequired'
  | 'TerminalFailure';

export type RetrySafetyDecision = 'SafeToRetry' | 'RequiresIntervention' | 'NotRetryable';

export interface MissionExecutionPolicy {
  stop_on_first_failure: boolean;
  skip_duplicate_same_validator: boolean;
}

export interface MissionSummary {
  mission_id: string;
  project_id: string;
  snapshot_id: string;
  title: string;
  goal: string;
  status: MissionStatus;
  retry_budget: number;
  retries_used: number;
  version: number;
  plan_origin: PlanOrigin;
  plan_hash: string | null;
  plan_frozen_at: string | null;
  default_validator_id: string;
  execution_policy: MissionExecutionPolicy;
  active_task_id: string | null;
  pause_requested: boolean;
  paused_from_status: MissionStatus | null;
  blocked_reason: string | null;
  last_error_code: string | null;
  last_error_message: string | null;
  fencing_token: number;
  created_by: string;
  started_at: string | null;
  completed_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface TaskRecord {
  task_id: string;
  mission_id: string;
  seq_no: number;
  title: string;
  acceptance_criteria: string;
  assigned_graph_ref: string | null;
  graph_path: string | null;
  graph_id: string | null;
  graph_version: string | null;
  graph_definition_digest: string | null;
  graph_inputs: Record<string, unknown>;
  granted_permissions: string[];
  validator_id: string;
  validation_payload: Record<string, unknown>;
  status: TaskStatus;
  attempt_count: number;
  max_attempts: number;
  latest_run_id: string | null;
  latest_evaluation_id: string | null;
  latest_validation_report_id: string | null;
  blocked_reason: string | null;
  last_error_code: string | null;
  last_error_message: string | null;
  version: number;
  created_at: string;
  updated_at: string;
}

export interface TaskAttemptRecord {
  attempt_id: string;
  mission_id: string;
  task_id: string;
  attempt_no: number;
  run_id: string;
  status: string;
  is_active: boolean;
  validation_report_id: string | null;
  validation_status: ValidationStatus | null;
  validation_digest: string | null;
  evaluation_id: string | null;
  retry_safety_decision: RetrySafetyDecision | null;
  retry_safety_reason: string | null;
  retry_safety_evidence: Record<string, unknown> | null;
  error_code: string | null;
  error_message: string | null;
  started_at: string;
  finished_at: string | null;
  updated_at: string;
}

export interface LoopEvaluationRecord {
  evaluation_id: string;
  mission_id: string;
  task_id: string | null;
  attempt_no: number;
  verdict: EvaluationVerdict;
  summary: string;
  evidence: Record<string, unknown>;
  evaluated_at: string;
  run_id: string | null;
  attempt_id: string | null;
  validation_report_id: string | null;
  validation_status: ValidationStatus | null;
  validation_digest: string | null;
  retry_safety_decision: RetrySafetyDecision;
  retry_allowed: boolean;
  retry_reason: string;
  reason_code: string;
  stage: string;
  next_mission_status: MissionStatus;
  next_task_status: TaskStatus;
}

export interface RunValidationReportRecord {
  report_id: string;
  project_id: string;
  run_id: string;
  validator_id: string;
  status: ValidationStatus;
  diagnostics: HarnessDiagnostic[];
  report_digest: string;
  created_at: string;
}

export interface RetrySafetyAssessment {
  decision: RetrySafetyDecision;
  reason_code: string;
  reason: string;
  non_idempotent_effect_observed: boolean;
  incomplete_non_idempotent_intent_observed: boolean;
}

export interface RetrySafetyInspection {
  task_id: string;
  mission_id: string;
  latest_attempt_no: number | null;
  latest_run_id: string | null;
  remaining_task_attempts: number;
  remaining_mission_retry_budget: number;
  assessment: RetrySafetyAssessment;
}

export interface MissionPlanValidationResult {
  mission_id: string;
  status: ValidationStatus;
  plan_hash: string;
  ordered_task_ids: string[];
  diagnostics: HarnessDiagnostic[];
}

export interface LoopStatusSummary {
  mission: MissionSummary;
  tasks: TaskRecord[];
  active_task: TaskRecord | null;
  latest_attempt: TaskAttemptRecord | null;
  latest_evaluation: LoopEvaluationRecord | null;
  latest_graph_run: GraphRunSummary | null;
  latest_retry_safety: RetrySafetyInspection | null;
}

export interface MissionRecoveryCandidate {
  mission_id: string;
  project_id: string;
  status: MissionStatus;
  active_task_id: string | null;
  active_run_id: string | null;
  active_run_status: GraphRunStatus | null;
  classification: string;
  reason: string;
}

export interface MissionRecoveryInspection {
  candidates: MissionRecoveryCandidate[];
}

export interface MissionDetail {
  mission: MissionSummary;
  tasks: TaskRecord[];
  attempts: TaskAttemptRecord[];
  evaluations: LoopEvaluationRecord[];
  graph_runs: GraphRunSummary[];
  validation_reports: RunValidationReportRecord[];
  audit_events: AuditEventRecord[];
  recent_events: EventEnvelope[];
}

export type HarnessOnboardingAction = 'InitializedNew' | 'AdoptedExisting';

export interface ProjectExecutionConfig {
  project_id: string;
  is_active_selected: boolean;
  is_git_repo: boolean;
  git_default_branch: string | null;
  agent_executable: string | null;
  agent_args: string[];
  agent_timeout_secs: number;
  test_executable: string | null;
  test_args: string[];
  test_timeout_secs: number;
  allow_self_approval: boolean;
  push_enabled: boolean;
  updated_at: string;
}

export interface GitRepoInfo {
  is_git_repo: boolean;
  canonical_root: string;
  current_branch: string;
  head_sha: string;
  is_dirty: boolean;
}

export interface GitStatusEntry {
  path: string;
  index_status: string;
  worktree_status: string;
  staged: boolean;
  modified_in_worktree: boolean;
  untracked: boolean;
}

export interface GitStatusReport {
  project_id: string;
  repo: GitRepoInfo;
  entries: GitStatusEntry[];
}

export interface GitDiffReport {
  project_id: string;
  head_sha: string;
  staged: boolean;
  selected_files: string[];
  diff_text: string;
  diff_digest: string;
}

export interface HarnessOnboardingReport {
  project: ProjectRecord;
  git_repo: GitRepoInfo;
  action: HarnessOnboardingAction;
  created_files: string[];
  scan: HarnessScanResult;
  validation: HarnessValidationResult;
  baseline_snapshot_id: string | null;
}

export type SourceApprovalKind = 'TaskExecution' | 'GitCommit';
export type SourceApprovalStatus = 'Pending' | 'Approved' | 'Rejected' | 'Expired' | 'Cancelled';

export interface SourceApprovalRecord {
  approval_id: string;
  project_id: string;
  mission_id: string | null;
  task_id: string | null;
  exec_id: string | null;
  approval_kind: SourceApprovalKind;
  status: SourceApprovalStatus;
  canonical_project_root: string;
  base_git_head: string;
  selected_files: string[];
  diff_or_op_digest: string;
  summary: string;
  requested_by: string;
  decided_by: string | null;
  decision_rationale: string | null;
  expires_at: string;
  created_at: string;
  decided_at: string | null;
}

export type SequentialTaskRunStatus =
  | 'Queued'
  | 'WaitingApproval'
  | 'Approved'
  | 'RunningAgent'
  | 'ValidatingHarness'
  | 'RunningTest'
  | 'WaitingCommitApproval'
  | 'Committing'
  | 'Completed'
  | 'Failed'
  | 'Cancelled'
  | 'NeedsIntervention';

export interface SequentialTaskRunRecord {
  exec_id: string;
  mission_id: string;
  task_id: string;
  project_id: string;
  attempt_no: number;
  status: SequentialTaskRunStatus;
  is_active: boolean;
  base_git_head: string;
  approval_id: string | null;
  commit_approval_id: string | null;
  agent_exec_id: string | null;
  test_exec_id: string | null;
  post_agent_validation_status: ValidationStatus | null;
  post_agent_validation_digest: string | null;
  commit_sha: string | null;
  error_code: string | null;
  error_message: string | null;
  started_at: string;
  finished_at: string | null;
  updated_at: string;
}

export type ProcessExecutionKind = 'Agent' | 'Test';
export type ProcessExecutionStatus =
  | 'Queued'
  | 'Running'
  | 'Succeeded'
  | 'Failed'
  | 'TimedOut'
  | 'Cancelled'
  | 'Interrupted';

export interface ProcessExecutionRecord {
  proc_id: string;
  project_id: string;
  mission_id: string | null;
  task_id: string | null;
  exec_id: string | null;
  job_id: string | null;
  kind: ProcessExecutionKind;
  executable: string;
  args: string[];
  working_dir: string;
  status: ProcessExecutionStatus;
  exit_code: number | null;
  stdout_redacted: string;
  stderr_redacted: string;
  output_truncated: boolean;
  failure_reason: string | null;
  started_at: string;
  finished_at: string | null;
  duration_ms: number | null;
  updated_at: string;
}

export interface GitCommitRecord {
  commit_record_id: string;
  project_id: string;
  mission_id: string | null;
  task_id: string | null;
  exec_id: string | null;
  approval_id: string;
  branch_name: string;
  base_head_sha: string;
  commit_sha: string;
  commit_message: string;
  staged_files: string[];
  staged_diff_digest: string;
  created_by: string;
  created_at: string;
}

export type AsyncJobStatus =
  | 'Queued'
  | 'Running'
  | 'Succeeded'
  | 'Failed'
  | 'Cancelled'
  | 'Interrupted';

export interface AsyncJobRecord {
  job_id: string;
  project_id: string | null;
  mission_id: string | null;
  task_id: string | null;
  operation: string;
  status: AsyncJobStatus;
  output_tail: string;
  result_json: string | null;
  error_code: string | null;
  error_message: string | null;
  actor: string;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  updated_at: string;
}

export interface AsyncJobOutputView {
  job_id: string;
  status: AsyncJobStatus;
  output_tail: string;
  result_json: string | null;
  error_code: string | null;
  error_message: string | null;
  updated_at: string;
}

export interface EngineStatusSnapshot {
  instance_id: string;
  profile_hash: string;
  daemon_state: string;
  shutdown_phase: string;
  pid: number;
  singleton_fencing_token: number;
  latest_event_seq: number;
  active_heavy_ops: number;
}
