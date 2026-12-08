use std::collections::BTreeMap;

use gantry_domain::{
    ApprovalRequestStatus, AsyncJobId, AsyncJobStatus, GitCommitRecordId, HarnessOnboardingAction,
    HarnessSnapshotId, MissionId, ProcessExecutionId, ProcessExecutionKind, ProcessExecutionStatus,
    ProjectId, SequentialExecId, SequentialTaskRunStatus, SourceApprovalKind, TaskId,
    ValidationStatus,
};
use serde::{Deserialize, Serialize};

use crate::dto::{HarnessScanResult, HarnessValidationResult, ProjectRecord};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectExecutionConfig {
    pub project_id: ProjectId,
    pub is_active_selected: bool,
    pub is_git_repo: bool,
    pub git_default_branch: Option<String>,
    pub agent_executable: Option<String>,
    pub agent_args: Vec<String>,
    pub agent_timeout_secs: u64,
    pub test_executable: Option<String>,
    pub test_args: Vec<String>,
    pub test_timeout_secs: u64,
    pub allow_self_approval: bool,
    pub push_enabled: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateProjectExecutionConfigInput {
    pub project_id: ProjectId,
    #[serde(default)]
    pub agent_executable: Option<String>,
    #[serde(default)]
    pub agent_args: Option<Vec<String>>,
    #[serde(default)]
    pub agent_timeout_secs: Option<u64>,
    #[serde(default)]
    pub test_executable: Option<String>,
    #[serde(default)]
    pub test_args: Option<Vec<String>>,
    #[serde(default)]
    pub test_timeout_secs: Option<u64>,
    #[serde(default)]
    pub allow_self_approval: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitRepoInfo {
    pub is_git_repo: bool,
    pub canonical_root: String,
    pub current_branch: String,
    pub head_sha: String,
    pub is_dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitStatusEntry {
    pub path: String,
    pub index_status: String,
    pub worktree_status: String,
    pub staged: bool,
    pub modified_in_worktree: bool,
    pub untracked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitStatusReport {
    pub project_id: ProjectId,
    pub repo: GitRepoInfo,
    pub entries: Vec<GitStatusEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitDiffReport {
    pub project_id: ProjectId,
    pub head_sha: String,
    pub staged: bool,
    pub selected_files: Vec<String>,
    pub diff_text: String,
    pub diff_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitStageFilesInput {
    pub project_id: ProjectId,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessOnboardingReport {
    pub project: ProjectRecord,
    pub git_repo: GitRepoInfo,
    pub action: HarnessOnboardingAction,
    pub created_files: Vec<String>,
    pub scan: HarnessScanResult,
    pub validation: HarnessValidationResult,
    pub baseline_snapshot_id: Option<HarnessSnapshotId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceApprovalRecord {
    pub approval_id: String,
    pub project_id: ProjectId,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub exec_id: Option<SequentialExecId>,
    pub approval_kind: SourceApprovalKind,
    pub status: ApprovalRequestStatus,
    pub canonical_project_root: String,
    pub base_git_head: String,
    pub selected_files: Vec<String>,
    pub diff_or_op_digest: String,
    pub summary: String,
    pub requested_by: String,
    pub decided_by: Option<String>,
    pub decision_rationale: Option<String>,
    pub expires_at: String,
    pub created_at: String,
    pub decided_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveSourceOperationInput {
    pub approval_id: String,
    pub expected_digest: String,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DenySourceOperationInput {
    pub approval_id: String,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SequentialTaskRunRecord {
    pub exec_id: SequentialExecId,
    pub mission_id: MissionId,
    pub task_id: TaskId,
    pub project_id: ProjectId,
    pub attempt_no: u32,
    pub status: SequentialTaskRunStatus,
    pub is_active: bool,
    pub base_git_head: String,
    pub approval_id: Option<String>,
    pub commit_approval_id: Option<String>,
    pub agent_exec_id: Option<ProcessExecutionId>,
    pub test_exec_id: Option<ProcessExecutionId>,
    pub post_agent_validation_status: Option<ValidationStatus>,
    pub post_agent_validation_digest: Option<String>,
    pub commit_sha: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessExecutionRecord {
    pub proc_id: ProcessExecutionId,
    pub project_id: ProjectId,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub exec_id: Option<SequentialExecId>,
    pub job_id: Option<AsyncJobId>,
    pub kind: ProcessExecutionKind,
    pub executable: String,
    pub args: Vec<String>,
    pub working_dir: String,
    pub status: ProcessExecutionStatus,
    pub exit_code: Option<i32>,
    pub stdout_redacted: String,
    pub stderr_redacted: String,
    pub output_truncated: bool,
    pub failure_reason: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunProcessRequest {
    pub project_id: ProjectId,
    #[serde(default)]
    pub mission_id: Option<MissionId>,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    #[serde(default)]
    pub exec_id: Option<SequentialExecId>,
    #[serde(default)]
    pub job_id: Option<AsyncJobId>,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub prompt_or_extra_args: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ProcessRunSpec {
    pub executable: String,
    pub args: Vec<String>,
    pub working_dir: String,
    pub timeout_secs: u64,
    pub extra_env: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ProcessRunOutcome {
    pub status: ProcessExecutionStatus,
    pub exit_code: Option<i32>,
    pub stdout_redacted: String,
    pub stderr_redacted: String,
    pub output_truncated: bool,
    pub failure_reason: Option<String>,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestGitCommitApprovalInput {
    pub project_id: ProjectId,
    #[serde(default)]
    pub mission_id: Option<MissionId>,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    #[serde(default)]
    pub exec_id: Option<SequentialExecId>,
    pub selected_files: Vec<String>,
    pub commit_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecuteApprovedGitCommitInput {
    pub project_id: ProjectId,
    pub approval_id: String,
    pub commit_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCommitRecord {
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
    pub staged_files: Vec<String>,
    pub staged_diff_digest: String,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsyncJobRecord {
    pub job_id: AsyncJobId,
    pub project_id: Option<ProjectId>,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub operation: String,
    pub status: AsyncJobStatus,
    pub actor: String,
    pub correlation_id: String,
    pub idempotency_key: Option<String>,
    pub payload_json: String,
    pub result_json: Option<String>,
    pub output_tail: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartAsyncJobInput {
    pub operation: String,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub mission_id: Option<MissionId>,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    #[serde(default = "default_empty_obj_json")]
    pub params_json: serde_json::Value,
}

fn default_empty_obj_json() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsyncJobOutputView {
    pub job_id: AsyncJobId,
    pub status: AsyncJobStatus,
    pub output_tail: String,
    pub result_json: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub updated_at: String,
}
