use gantry_domain::{
    EvaluationId, EvaluationVerdict, GraphRunId, GraphRunStatus, HarnessDiagnostic,
    HarnessSnapshotId, MissionId, MissionStatus, PlanOrigin, ProjectId, TaskAttemptId, TaskId,
    TaskStatus, ValidationReportId, ValidationStatus,
};
use gantry_loop::{MissionExecutionPolicy, RetrySafetyAssessment, RetrySafetyDecision};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto::AuditEventRecord;
use crate::graph_dto::{EventEnvelope, GraphRunSummary};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateMissionInput {
    pub project_id: ProjectId,
    /// Optional explicit Harness snapshot to pin; defaults to the project's latest snapshot.
    pub snapshot_id: Option<HarnessSnapshotId>,
    pub title: String,
    pub goal: String,
    #[serde(default)]
    pub retry_budget: u32,
    #[serde(default = "default_validator_id")]
    pub default_validator_id: String,
    #[serde(default = "default_plan_origin")]
    pub plan_origin: PlanOrigin,
    #[serde(default)]
    pub execution_policy: MissionExecutionPolicy,
}

fn default_validator_id() -> String {
    "harness_bundle".to_string()
}

fn default_plan_origin() -> PlanOrigin {
    PlanOrigin::Manual
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMissionInput {
    pub mission_id: MissionId,
    pub expected_version: u32,
    pub title: Option<String>,
    pub goal: Option<String>,
    pub retry_budget: Option<u32>,
    pub default_validator_id: Option<String>,
    pub execution_policy: Option<MissionExecutionPolicy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateTaskInput {
    pub mission_id: MissionId,
    pub seq_no: Option<u32>,
    pub title: String,
    #[serde(default)]
    pub acceptance_criteria: String,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    pub validator_id: Option<String>,
    #[serde(default)]
    pub validation_payload: Value,
    #[serde(default)]
    pub graph_relative_path: Option<String>,
    #[serde(default)]
    pub graph_inputs: Value,
    #[serde(default)]
    pub granted_permissions: Vec<String>,
}

fn default_max_attempts() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateTaskInput {
    pub task_id: TaskId,
    pub expected_version: u32,
    pub title: Option<String>,
    pub acceptance_criteria: Option<String>,
    pub max_attempts: Option<u32>,
    pub validator_id: Option<String>,
    pub validation_payload: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderTasksInput {
    pub mission_id: MissionId,
    pub expected_mission_version: u32,
    pub ordered_task_ids: Vec<TaskId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BindTaskGraphInput {
    pub task_id: TaskId,
    pub expected_version: u32,
    /// Relative path under `.gantry/graphs/*.json` (preferred) OR raw_json.
    pub relative_path: Option<String>,
    pub raw_json: Option<String>,
    #[serde(default)]
    pub inputs: Value,
    #[serde(default)]
    pub granted_permissions: Vec<String>,
    pub validator_id: Option<String>,
    pub validation_payload: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvanceMissionInput {
    pub mission_id: MissionId,
    #[serde(default)]
    pub max_steps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestTaskRetryInput {
    pub task_id: TaskId,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionSummary {
    pub mission_id: MissionId,
    pub project_id: ProjectId,
    pub snapshot_id: HarnessSnapshotId,
    pub title: String,
    pub goal: String,
    pub status: MissionStatus,
    pub retry_budget: u32,
    pub retries_used: u32,
    pub version: u32,
    pub plan_origin: PlanOrigin,
    pub plan_hash: Option<String>,
    pub plan_frozen_at: Option<String>,
    pub default_validator_id: String,
    pub execution_policy: MissionExecutionPolicy,
    pub active_task_id: Option<TaskId>,
    pub pause_requested: bool,
    pub paused_from_status: Option<MissionStatus>,
    pub blocked_reason: Option<String>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub fencing_token: i64,
    pub created_by: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub task_id: TaskId,
    pub mission_id: MissionId,
    pub seq_no: u32,
    pub title: String,
    pub acceptance_criteria: String,
    pub assigned_graph_ref: Option<String>,
    pub graph_path: Option<String>,
    pub graph_id: Option<String>,
    pub graph_version: Option<String>,
    pub graph_definition_digest: Option<String>,
    pub graph_inputs: Value,
    pub granted_permissions: Vec<String>,
    pub validator_id: String,
    pub validation_payload: Value,
    pub status: TaskStatus,
    pub attempt_count: u32,
    pub max_attempts: u32,
    pub latest_run_id: Option<GraphRunId>,
    pub latest_evaluation_id: Option<EvaluationId>,
    pub latest_validation_report_id: Option<ValidationReportId>,
    pub blocked_reason: Option<String>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskAttemptRecord {
    pub attempt_id: TaskAttemptId,
    pub mission_id: MissionId,
    pub task_id: TaskId,
    pub attempt_no: u32,
    pub run_id: GraphRunId,
    pub status: String,
    pub is_active: bool,
    pub validation_report_id: Option<ValidationReportId>,
    pub validation_status: Option<ValidationStatus>,
    pub validation_digest: Option<String>,
    pub evaluation_id: Option<EvaluationId>,
    pub retry_safety_decision: Option<RetrySafetyDecision>,
    pub retry_safety_reason: Option<String>,
    pub retry_safety_evidence: Option<Value>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopEvaluationRecord {
    pub evaluation_id: EvaluationId,
    pub mission_id: MissionId,
    pub task_id: Option<TaskId>,
    pub attempt_no: u32,
    pub verdict: EvaluationVerdict,
    pub summary: String,
    pub evidence: Value,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunValidationReportRecord {
    pub report_id: ValidationReportId,
    pub project_id: ProjectId,
    pub run_id: GraphRunId,
    pub validator_id: String,
    pub status: ValidationStatus,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub report_digest: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionPlanValidationResult {
    pub mission_id: MissionId,
    pub status: ValidationStatus,
    pub plan_hash: String,
    pub ordered_task_ids: Vec<TaskId>,
    pub diagnostics: Vec<HarnessDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetrySafetyInspection {
    pub task_id: TaskId,
    pub mission_id: MissionId,
    pub latest_attempt_no: Option<u32>,
    pub latest_run_id: Option<GraphRunId>,
    pub remaining_task_attempts: u32,
    pub remaining_mission_retry_budget: u32,
    pub assessment: RetrySafetyAssessment,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopStatusSummary {
    pub mission: MissionSummary,
    pub tasks: Vec<TaskRecord>,
    pub active_task: Option<TaskRecord>,
    pub latest_attempt: Option<TaskAttemptRecord>,
    pub latest_evaluation: Option<LoopEvaluationRecord>,
    pub latest_graph_run: Option<GraphRunSummary>,
    pub latest_retry_safety: Option<RetrySafetyInspection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionRecoveryCandidate {
    pub mission_id: MissionId,
    pub project_id: ProjectId,
    pub status: MissionStatus,
    pub active_task_id: Option<TaskId>,
    pub active_run_id: Option<GraphRunId>,
    pub active_run_status: Option<GraphRunStatus>,
    pub classification: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionRecoveryInspection {
    pub candidates: Vec<MissionRecoveryCandidate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissionDetail {
    pub mission: MissionSummary,
    pub tasks: Vec<TaskRecord>,
    pub attempts: Vec<TaskAttemptRecord>,
    pub evaluations: Vec<LoopEvaluationRecord>,
    pub graph_runs: Vec<GraphRunSummary>,
    pub validation_reports: Vec<RunValidationReportRecord>,
    pub audit_events: Vec<AuditEventRecord>,
    pub recent_events: Vec<EventEnvelope>,
}
