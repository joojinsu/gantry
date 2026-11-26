use gantry_domain::{
    CheckpointId, GraphRunId, GraphRunStatus, HarnessDiagnostic, NodeExecutionId,
    NodeExecutionStatus, ProjectId, SideEffectClass, TaskId, ToolInvocationId, ValidationStatus,
};
use gantry_graph::{
    AgentUsage, CompiledGraphPlan, GraphBudget, GraphDefinition, GraphNodeType, GraphRunUsage,
    ProviderAvailability, ProviderCapabilities, ProviderKind, SimpleSchema, ToolAvailability,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto::{ApprovalRequestRecord, JournalEntryRecord};

// ============================================================================
// Graph Definition & Validation DTOs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphDefinitionSummary {
    pub project_id: ProjectId,
    pub relative_path: String,
    pub graph_id: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub definition_digest: Option<String>,
    pub status: ValidationStatus,
    pub node_count: usize,
    pub edge_count: usize,
    pub diagnostics_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphDefinitionDetail {
    pub project_id: ProjectId,
    pub relative_path: String,
    pub raw_json: String,
    pub status: ValidationStatus,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub definition: Option<GraphDefinition>,
    pub plan: Option<CompiledGraphPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateGraphInput {
    pub project_id: ProjectId,
    pub relative_path: Option<String>,
    pub raw_json: Option<String>,
    #[serde(default = "default_true")]
    pub enforce_catalog: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphValidationResult {
    pub project_id: ProjectId,
    pub source_path: Option<String>,
    pub status: ValidationStatus,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub plan: Option<CompiledGraphPlan>,
}

// ============================================================================
// Graph Runtime Execution DTOs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartGraphRunInput {
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    /// Project-relative path under `.gantry/graphs/*.json` (preferred) OR inline `raw_json`.
    pub relative_path: Option<String>,
    pub raw_json: Option<String>,
    #[serde(default)]
    pub inputs: Value,
    /// Optional explicit permission scopes granted to ToolNodes for this run.
    #[serde(default)]
    pub granted_permissions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRunSummary {
    pub run_id: GraphRunId,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub graph_id: String,
    pub graph_version: String,
    pub definition_digest: String,
    pub compiled_plan_hash: String,
    pub compiler_version: String,
    pub status: GraphRunStatus,
    pub current_seq: i64,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub intervention_reason: Option<String>,
    pub usage: GraphRunUsage,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNodeExecutionRecord {
    pub node_exec_id: NodeExecutionId,
    pub run_id: GraphRunId,
    pub node_id: String,
    pub node_type: GraphNodeType,
    pub loop_path: String,
    pub attempt: u32,
    pub status: NodeExecutionStatus,
    pub output_digest: Option<String>,
    pub input_json: Option<Value>,
    pub output_json: Option<Value>,
    pub duration_ms: Option<u64>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub side_effect_class: Option<SideEffectClass>,
    pub is_idempotent: bool,
    pub provider_usage: Option<AgentUsage>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInvocationRecord {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub checkpoint_id: CheckpointId,
    pub run_id: GraphRunId,
    pub journal_seq: i64,
    pub state_json: String,
    pub state_digest: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphRunDetail {
    pub run: GraphRunSummary,
    pub source_path: Option<String>,
    pub pinned_tools: Vec<String>,
    pub pinned_providers: Vec<String>,
    pub inputs: Value,
    pub inputs_digest: String,
    pub budget: GraphBudget,
    pub definition: GraphDefinition,
    pub node_executions: Vec<GraphNodeExecutionRecord>,
    pub tool_invocations: Vec<ToolInvocationRecord>,
    pub checkpoints: Vec<CheckpointRecord>,
    pub approvals: Vec<ApprovalRequestRecord>,
    pub journal: Vec<JournalEntryRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRecoveryCandidate {
    pub run_id: GraphRunId,
    pub project_id: ProjectId,
    pub graph_id: String,
    pub status: GraphRunStatus,
    pub classification: String,
    pub reason: String,
    pub last_journal_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRecoveryInspection {
    pub candidates: Vec<GraphRecoveryCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeGraphRunInput {
    pub run_id: GraphRunId,
    #[serde(default)]
    pub granted_permissions: Vec<String>,
    /// Explicit operator resolution note when resuming from `NeedsIntervention`.
    #[serde(default)]
    pub intervention_resolution: Option<String>,
}

// ============================================================================
// Tool Registry DTOs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterToolInput {
    pub tool_id: String,
    pub version: String,
    pub project_id: Option<ProjectId>,
    pub display_name: String,
    pub description: String,
    pub input_schema: SimpleSchema,
    pub output_schema: SimpleSchema,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub required_permissions: Vec<String>,
    pub side_effect_class: SideEffectClass,
    pub is_idempotent: bool,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRecord {
    pub tool_id: String,
    pub version: String,
    pub project_id: Option<ProjectId>,
    pub display_name: String,
    pub description: String,
    pub input_schema: SimpleSchema,
    pub output_schema: SimpleSchema,
    pub capabilities: Vec<String>,
    pub required_permissions: Vec<String>,
    pub side_effect_class: SideEffectClass,
    pub is_idempotent: bool,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub availability: ToolAvailability,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetToolAvailabilityInput {
    pub tool_id: String,
    pub version: String,
    pub project_id: Option<ProjectId>,
    pub availability: ToolAvailability,
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolValidationResult {
    pub valid: bool,
    pub diagnostics: Vec<HarnessDiagnostic>,
}

// ============================================================================
// Agent Provider / Model Profile DTOs (ZERO raw secrets ever exposed)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterProviderProfileInput {
    pub profile_id: String,
    pub project_id: Option<ProjectId>,
    pub provider_id: String,
    pub provider_kind: ProviderKind,
    pub provider_version: String,
    pub model_id: String,
    pub display_name: String,
    pub secret_ref: Option<String>,
    pub capabilities: ProviderCapabilities,
}

/// Safe public view of a Provider Profile.
/// Exposes only `has_secret_ref` and `secret_ref_masked`; NEVER exposes secret values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfileRecord {
    pub profile_id: String,
    pub project_id: Option<ProjectId>,
    pub provider_id: String,
    pub provider_kind: ProviderKind,
    pub provider_version: String,
    pub model_id: String,
    pub display_name: String,
    pub has_secret_ref: bool,
    pub secret_ref_masked: Option<String>,
    pub capabilities: ProviderCapabilities,
    pub availability: ProviderAvailability,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderValidationResult {
    pub profile_id: String,
    pub valid: bool,
    pub diagnostics: Vec<HarnessDiagnostic>,
}

// ============================================================================
// Cursor-Based Event Stream DTOs (CLI & GUI Reconnect Catch-up)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub event_seq: i64,
    pub project_id: Option<ProjectId>,
    pub category: String,
    pub event_type: String,
    pub correlation_id: String,
    pub entity_ref: String,
    pub payload_json: String,
    pub emitted_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPollResult {
    pub after_seq: i64,
    pub latest_seq: i64,
    pub events: Vec<EventEnvelope>,
    pub resync_required: bool,
}
