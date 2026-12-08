use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use chrono::Duration;
use gantry_domain::{
    ApprovalDecisionId, ApprovalMode, ApprovalRequestId, ApprovalRequestStatus, ArtifactKind,
    AsyncJobId, ChangeItemId, ChangeOperationKind, ChangeOrigin, ChangeRequestId,
    ChangeRequestStatus, DiagnosticSeverity, ExpectedFileState, GraphRunId, GraphRunStatus,
    HarnessSnapshotId, ItemApplyState, MissionId, NodeExecutionStatus, PlanOrigin,
    ProcessExecutionId, ProjectId, ProjectStatus, ProtectionLevel, ScanId, SequentialExecId,
    TaskId, UtcTimestamp, ValidationReportId, ValidationStatus, ValidatorPort,
};
use gantry_graph::{AgentProviderPort, ToolExecutorPort};
use gantry_harness::{
    classify_artifact_path, compute_overall_status, compute_plan_hash, generate_unified_diff,
    is_binary_bytes, is_forbidden_relative_path, normalize_project_relative_path, parse_manifest,
    parse_policy, parse_reference_doc, parse_skill, parse_validator, resolve_protection_level,
    sha256_bytes, validate_harness_bundle, validate_proposed_change, AuthoritativeHarnessValidator,
    CanonicalPlanOpDigest, HarnessSourceFile, PolicyDocument, MAX_ARTIFACT_FILE_BYTES,
    MAX_PLAN_OPERATIONS, MAX_PLAN_TOTAL_BYTES,
};

use crate::commands::{ActorRef, DenyApprovalCommand, GrantApprovalCommand, RequestContext};
use crate::dto::{
    ApplyStatusSummary, ApprovalDecisionRecord, ApprovalRequestRecord, ArtifactCounts,
    AuditEventRecord, ChangeItemRecord, ChangePlanDiff, ChangeRequestDetail, ChangeRequestSummary,
    CreateChangeRequestInput, CreateRollbackRequestInput, FileDiffEntry, HarnessArtifactDetail,
    HarnessArtifactSummary, HarnessOverview, HarnessScanResult, HarnessSnapshotSummary,
    HarnessValidationResult, ProjectRecord, RecoveryCandidate, RecoveryInspection,
    RegisterProjectRequest, SetChangePlanInput, UpdateProjectMetadataRequest,
};
use crate::error::{AppError, AppResult};
use crate::graph_dto::{
    EventPollResult, GraphDefinitionDetail, GraphDefinitionSummary, GraphRecoveryInspection,
    GraphRunDetail, GraphRunSummary, GraphValidationResult, ProviderProfileRecord,
    ProviderValidationResult, RegisterProviderProfileInput, RegisterToolInput, ResumeGraphRunInput,
    SetToolAvailabilityInput, StartGraphRunInput, ToolRecord, ToolValidationResult,
    ValidateGraphInput,
};
use crate::loop_dto::{
    AdvanceMissionInput, BindTaskGraphInput, CreateMissionInput, CreateTaskInput,
    LoopEvaluationRecord, LoopStatusSummary, MissionDetail, MissionPlanValidationResult,
    MissionRecoveryInspection, MissionSummary, ReorderTasksInput, RequestTaskRetryInput,
    RetrySafetyInspection, TaskAttemptRecord, TaskRecord, UpdateMissionInput, UpdateTaskInput,
};
use crate::mvp_dto::{
    ApproveSourceOperationInput, AsyncJobOutputView, AsyncJobRecord, DenySourceOperationInput,
    ExecuteApprovedGitCommitInput, GitCommitRecord, GitDiffReport, GitRepoInfo, GitStageFilesInput,
    GitStatusReport, HarnessOnboardingReport, ProcessExecutionRecord, ProjectExecutionConfig,
    RequestGitCommitApprovalInput, RunProcessRequest, SequentialTaskRunRecord,
    SourceApprovalRecord, StartAsyncJobInput, UpdateProjectExecutionConfigInput,
};
use crate::ports::{
    ApplyFaultHook, ApplyFaultPoint, CommitScanPayload, FsApplyOperation, FsRollbackOperation,
    FsRollbackOutcome, GitPort, HarnessFsPort, NewApprovalRequestRow, NewAuditEventRow,
    NewChangeRequestRow, NewChangeValidationRow, NewEventStreamRow, NewProjectRow, NoopFaultHook,
    PlatformInfo, ProcessExecutorPort, ReplacePlanPayload, StoragePort, StorageStatus,
};

/// Number of canonical logical tables ratified by Mission 00 / REV-04.
pub const CANONICAL_TABLE_COUNT: usize = 20;

const LOCK_TTL_SECONDS: i64 = 120;
const APPROVAL_TTL_MINUTES: i64 = 60;

/// Transport-neutral Application API contract (ADR-0002, ADR-0003).
/// CLI and Tauri Desktop GUI MUST call this exact trait.
pub trait PlatformApi: Send + Sync {
    // Platform & Storage
    fn get_platform_info(&self, ctx: &RequestContext) -> AppResult<PlatformInfo>;
    fn get_storage_status(&self, ctx: &RequestContext) -> AppResult<StorageStatus>;

    // Project Registry (§12.1)
    fn register_project(
        &self,
        ctx: &RequestContext,
        req: RegisterProjectRequest,
    ) -> AppResult<ProjectRecord>;
    fn list_projects(&self, ctx: &RequestContext) -> AppResult<Vec<ProjectRecord>>;
    fn get_project(&self, ctx: &RequestContext, project_id: &ProjectId)
        -> AppResult<ProjectRecord>;
    fn update_project_metadata(
        &self,
        ctx: &RequestContext,
        req: UpdateProjectMetadataRequest,
    ) -> AppResult<ProjectRecord>;
    fn archive_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord>;
    fn reactivate_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord>;
    fn scan_project_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessScanResult>;

    // Harness Core (§12.2)
    fn get_harness_overview(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessOverview>;
    fn list_harness_artifacts(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<HarnessArtifactSummary>>;
    fn get_harness_artifact(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<HarnessArtifactDetail>;
    fn validate_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessValidationResult>;
    fn get_harness_snapshot(
        &self,
        ctx: &RequestContext,
        snapshot_id: &HarnessSnapshotId,
    ) -> AppResult<HarnessSnapshotSummary>;

    // Change Governance (§12.3)
    fn create_harness_change_request(
        &self,
        ctx: &RequestContext,
        req: CreateChangeRequestInput,
    ) -> AppResult<ChangeRequestSummary>;
    fn get_harness_change_request(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ChangeRequestDetail>;
    fn list_harness_change_requests(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>>;
    fn set_change_plan(
        &self,
        ctx: &RequestContext,
        req: SetChangePlanInput,
    ) -> AppResult<ChangeRequestDetail>;
    fn get_change_plan_diff(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ChangePlanDiff>;
    fn validate_harness_change_request(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<HarnessValidationResult>;
    fn grant_approval(
        &self,
        ctx: &RequestContext,
        cmd: GrantApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord>;
    fn deny_approval(
        &self,
        ctx: &RequestContext,
        cmd: DenyApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord>;
    fn apply_approved_harness_change(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary>;
    fn create_rollback_change_request(
        &self,
        ctx: &RequestContext,
        req: CreateRollbackRequestInput,
    ) -> AppResult<ChangeRequestDetail>;
    fn get_change_apply_status(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary>;
    fn inspect_harness_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<RecoveryInspection>;
    fn recover_harness_change(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary>;
    fn list_audit_events(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        limit: usize,
    ) -> AppResult<Vec<AuditEventRecord>>;

    // Graph Definitions & Static Compilation (Mission 03)
    fn list_graph_definitions(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GraphDefinitionSummary>>;
    fn get_graph_definition(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<GraphDefinitionDetail>;
    fn validate_graph_definition(
        &self,
        ctx: &RequestContext,
        req: ValidateGraphInput,
    ) -> AppResult<GraphValidationResult>;

    // Graph Execution Runtime & Recovery (Mission 03)
    fn start_graph_run(
        &self,
        ctx: &RequestContext,
        req: StartGraphRunInput,
    ) -> AppResult<GraphRunDetail>;
    fn get_graph_run(&self, ctx: &RequestContext, run_id: &GraphRunId)
        -> AppResult<GraphRunDetail>;
    fn list_graph_runs(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>>;
    fn cancel_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
    ) -> AppResult<GraphRunDetail>;
    fn resume_graph_run(
        &self,
        ctx: &RequestContext,
        req: ResumeGraphRunInput,
    ) -> AppResult<GraphRunDetail>;
    fn inspect_graph_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<GraphRecoveryInspection>;
    fn recover_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        granted_permissions: Vec<String>,
    ) -> AppResult<GraphRunDetail>;

    // Tool Registry (Mission 03)
    fn register_tool(&self, ctx: &RequestContext, req: RegisterToolInput) -> AppResult<ToolRecord>;
    fn list_tools(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ToolRecord>>;
    fn get_tool(
        &self,
        ctx: &RequestContext,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ToolRecord>;
    fn validate_tool_definition(
        &self,
        ctx: &RequestContext,
        req: RegisterToolInput,
    ) -> AppResult<ToolValidationResult>;
    fn set_tool_availability(
        &self,
        ctx: &RequestContext,
        req: SetToolAvailabilityInput,
    ) -> AppResult<ToolRecord>;

    // Agent Provider & Model Profiles (Mission 03)
    fn register_provider_profile(
        &self,
        ctx: &RequestContext,
        req: RegisterProviderProfileInput,
    ) -> AppResult<ProviderProfileRecord>;
    fn list_provider_profiles(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ProviderProfileRecord>>;
    fn get_provider_profile(
        &self,
        ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderProfileRecord>;
    fn validate_provider_profile(
        &self,
        ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderValidationResult>;

    // Cursor-Based Event Stream Catch-Up (CLI & GUI Reconnect)
    fn poll_events(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        after_seq: i64,
        limit: usize,
    ) -> AppResult<EventPollResult>;

    // Engineering Loop, Mission & Task Orchestration (Mission 04)
    fn create_mission(
        &self,
        ctx: &RequestContext,
        req: CreateMissionInput,
    ) -> AppResult<MissionSummary>;
    fn list_missions(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<MissionSummary>>;
    fn get_mission(&self, ctx: &RequestContext, mission_id: &MissionId)
        -> AppResult<MissionDetail>;
    fn update_mission(
        &self,
        ctx: &RequestContext,
        req: UpdateMissionInput,
    ) -> AppResult<MissionSummary>;
    fn validate_mission_plan(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionPlanValidationResult>;
    fn start_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail>;
    fn advance_mission(
        &self,
        ctx: &RequestContext,
        req: AdvanceMissionInput,
    ) -> AppResult<MissionDetail>;
    fn pause_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionSummary>;
    fn resume_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail>;
    fn cancel_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail>;
    fn inspect_mission_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<MissionRecoveryInspection>;
    fn recover_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail>;

    fn create_task(&self, ctx: &RequestContext, req: CreateTaskInput) -> AppResult<TaskRecord>;
    fn list_tasks(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskRecord>>;
    fn get_task(&self, ctx: &RequestContext, task_id: &TaskId) -> AppResult<TaskRecord>;
    fn update_task(&self, ctx: &RequestContext, req: UpdateTaskInput) -> AppResult<TaskRecord>;
    fn reorder_tasks(
        &self,
        ctx: &RequestContext,
        req: ReorderTasksInput,
    ) -> AppResult<Vec<TaskRecord>>;
    fn bind_task_graph(
        &self,
        ctx: &RequestContext,
        req: BindTaskGraphInput,
    ) -> AppResult<TaskRecord>;
    fn list_task_attempts(
        &self,
        ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<Vec<TaskAttemptRecord>>;
    fn request_task_retry(
        &self,
        ctx: &RequestContext,
        req: RequestTaskRetryInput,
    ) -> AppResult<MissionDetail>;

    fn get_loop_status(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<LoopStatusSummary>;
    fn list_loop_evaluations(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<LoopEvaluationRecord>>;
    fn inspect_retry_safety(
        &self,
        ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<RetrySafetyInspection>;

    // Personal MVP: Harness Onboarding, Active Project Selection & Execution Config
    fn onboard_project_harness(
        &self,
        _ctx: &RequestContext,
        _project_id: &ProjectId,
    ) -> AppResult<HarnessOnboardingReport> {
        Err(AppError::Configuration {
            message: "mvp operation onboard_project_harness not implemented".to_string(),
        })
    }
    fn select_active_project(
        &self,
        _ctx: &RequestContext,
        _project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        Err(AppError::Configuration {
            message: "mvp operation select_active_project not implemented".to_string(),
        })
    }
    fn get_active_project(&self, _ctx: &RequestContext) -> AppResult<Option<ProjectRecord>> {
        Err(AppError::Configuration {
            message: "mvp operation get_active_project not implemented".to_string(),
        })
    }
    fn get_project_execution_config(
        &self,
        _ctx: &RequestContext,
        _project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        Err(AppError::Configuration {
            message: "mvp operation get_project_execution_config not implemented".to_string(),
        })
    }
    fn update_project_execution_config(
        &self,
        _ctx: &RequestContext,
        _req: UpdateProjectExecutionConfigInput,
    ) -> AppResult<ProjectExecutionConfig> {
        Err(AppError::Configuration {
            message: "mvp operation update_project_execution_config not implemented".to_string(),
        })
    }

    // Personal MVP: Source Approvals & Sequential Task Runs
    fn list_source_approvals(
        &self,
        _ctx: &RequestContext,
        _project_id: Option<&ProjectId>,
        _mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        Err(AppError::Configuration {
            message: "mvp operation list_source_approvals not implemented".to_string(),
        })
    }
    fn get_source_approval(
        &self,
        _ctx: &RequestContext,
        _approval_id: &str,
    ) -> AppResult<SourceApprovalRecord> {
        Err(AppError::Configuration {
            message: "mvp operation get_source_approval not implemented".to_string(),
        })
    }
    fn approve_source_operation(
        &self,
        _ctx: &RequestContext,
        _req: ApproveSourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        Err(AppError::Configuration {
            message: "mvp operation approve_source_operation not implemented".to_string(),
        })
    }
    fn deny_source_operation(
        &self,
        _ctx: &RequestContext,
        _req: DenySourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        Err(AppError::Configuration {
            message: "mvp operation deny_source_operation not implemented".to_string(),
        })
    }
    fn list_sequential_task_runs(
        &self,
        _ctx: &RequestContext,
        _mission_id: Option<&MissionId>,
        _task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        Err(AppError::Configuration {
            message: "mvp operation list_sequential_task_runs not implemented".to_string(),
        })
    }
    fn get_sequential_task_run(
        &self,
        _ctx: &RequestContext,
        _exec_id: &SequentialExecId,
    ) -> AppResult<SequentialTaskRunRecord> {
        Err(AppError::Configuration {
            message: "mvp operation get_sequential_task_run not implemented".to_string(),
        })
    }

    // Personal MVP: Real Process Runner (Agent CLI & Project Test Runner)
    fn run_agent_process(
        &self,
        _ctx: &RequestContext,
        _req: RunProcessRequest,
    ) -> AppResult<ProcessExecutionRecord> {
        Err(AppError::Configuration {
            message: "mvp operation run_agent_process not implemented".to_string(),
        })
    }
    fn run_test_command(
        &self,
        _ctx: &RequestContext,
        _req: RunProcessRequest,
    ) -> AppResult<ProcessExecutionRecord> {
        Err(AppError::Configuration {
            message: "mvp operation run_test_command not implemented".to_string(),
        })
    }
    fn list_process_executions(
        &self,
        _ctx: &RequestContext,
        _project_id: Option<&ProjectId>,
        _mission_id: Option<&MissionId>,
        _task_id: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        Err(AppError::Configuration {
            message: "mvp operation list_process_executions not implemented".to_string(),
        })
    }
    fn get_process_execution(
        &self,
        _ctx: &RequestContext,
        _proc_id: &ProcessExecutionId,
    ) -> AppResult<ProcessExecutionRecord> {
        Err(AppError::Configuration {
            message: "mvp operation get_process_execution not implemented".to_string(),
        })
    }

    // Personal MVP: Git Adapter (inspect / status / diff / stage / commit approval / local commit; no push)
    fn git_inspect_repo(
        &self,
        _ctx: &RequestContext,
        _project_id: &ProjectId,
    ) -> AppResult<GitRepoInfo> {
        Err(AppError::Configuration {
            message: "mvp operation git_inspect_repo not implemented".to_string(),
        })
    }
    fn git_status(
        &self,
        _ctx: &RequestContext,
        _project_id: &ProjectId,
    ) -> AppResult<GitStatusReport> {
        Err(AppError::Configuration {
            message: "mvp operation git_status not implemented".to_string(),
        })
    }
    fn git_diff(
        &self,
        _ctx: &RequestContext,
        _project_id: &ProjectId,
        _staged: bool,
        _files: Vec<String>,
    ) -> AppResult<GitDiffReport> {
        Err(AppError::Configuration {
            message: "mvp operation git_diff not implemented".to_string(),
        })
    }
    fn git_stage_files(
        &self,
        _ctx: &RequestContext,
        _req: GitStageFilesInput,
    ) -> AppResult<(GitStatusReport, GitDiffReport)> {
        Err(AppError::Configuration {
            message: "mvp operation git_stage_files not implemented".to_string(),
        })
    }
    fn request_git_commit_approval(
        &self,
        _ctx: &RequestContext,
        _req: RequestGitCommitApprovalInput,
    ) -> AppResult<SourceApprovalRecord> {
        Err(AppError::Configuration {
            message: "mvp operation request_git_commit_approval not implemented".to_string(),
        })
    }
    fn execute_approved_git_commit(
        &self,
        _ctx: &RequestContext,
        _req: ExecuteApprovedGitCommitInput,
    ) -> AppResult<GitCommitRecord> {
        Err(AppError::Configuration {
            message: "mvp operation execute_approved_git_commit not implemented".to_string(),
        })
    }
    fn list_git_commits(
        &self,
        _ctx: &RequestContext,
        _project_id: &ProjectId,
    ) -> AppResult<Vec<GitCommitRecord>> {
        Err(AppError::Configuration {
            message: "mvp operation list_git_commits not implemented".to_string(),
        })
    }

    // Personal MVP: Daemon Async Jobs
    fn start_async_job(
        &self,
        _ctx: &RequestContext,
        _req: StartAsyncJobInput,
    ) -> AppResult<AsyncJobRecord> {
        Err(AppError::Configuration {
            message: "mvp operation start_async_job not implemented".to_string(),
        })
    }
    fn get_async_job(
        &self,
        _ctx: &RequestContext,
        _job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        Err(AppError::Configuration {
            message: "mvp operation get_async_job not implemented".to_string(),
        })
    }
    fn list_async_jobs(
        &self,
        _ctx: &RequestContext,
        _mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<AsyncJobRecord>> {
        Err(AppError::Configuration {
            message: "mvp operation list_async_jobs not implemented".to_string(),
        })
    }
    fn read_async_job_output(
        &self,
        _ctx: &RequestContext,
        _job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobOutputView> {
        Err(AppError::Configuration {
            message: "mvp operation read_async_job_output not implemented".to_string(),
        })
    }
    fn cancel_async_job(
        &self,
        _ctx: &RequestContext,
        _job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        Err(AppError::Configuration {
            message: "mvp operation cancel_async_job not implemented".to_string(),
        })
    }
}

/// Shared Application composition service wired by CLI and Desktop composition roots.
pub struct PlatformApp {
    pub(crate) storage: Arc<dyn StoragePort>,
    pub(crate) fs: Arc<dyn HarnessFsPort>,
    pub(crate) validator: Arc<dyn ValidatorPort>,
    pub(crate) tool_executor: Option<Arc<dyn ToolExecutorPort>>,
    pub(crate) agent_provider: Option<Arc<dyn AgentProviderPort>>,
    pub(crate) process_executor: Option<Arc<dyn ProcessExecutorPort>>,
    pub(crate) git_port: Option<Arc<dyn GitPort>>,
    pub(crate) active_agent_exec: Arc<AtomicBool>,
    pub(crate) active_job_cancels: Arc<Mutex<BTreeMap<String, Arc<AtomicBool>>>>,
    pub(crate) product_version: String,
    pub(crate) execution_mode: String,
}

impl PlatformApp {
    pub fn new(storage: Arc<dyn StoragePort>, fs: Arc<dyn HarnessFsPort>) -> Self {
        Self {
            storage,
            fs,
            validator: Arc::new(AuthoritativeHarnessValidator::new()),
            tool_executor: None,
            agent_provider: None,
            process_executor: None,
            git_port: None,
            active_agent_exec: Arc::new(AtomicBool::new(false)),
            active_job_cancels: Arc::new(Mutex::new(BTreeMap::new())),
            product_version: env!("CARGO_PKG_VERSION").to_string(),
            execution_mode: "EmbeddedLibrary (Hybrid Seam Ready)".to_string(),
        }
    }

    /// Composes `PlatformApp` with Graph Runtime tool executor and agent provider ports,
    /// using the single authoritative `AuthoritativeHarnessValidator` (REV-01).
    pub fn with_runtime(
        storage: Arc<dyn StoragePort>,
        fs: Arc<dyn HarnessFsPort>,
        tool_executor: Arc<dyn ToolExecutorPort>,
        agent_provider: Arc<dyn AgentProviderPort>,
    ) -> Self {
        Self {
            storage,
            fs,
            validator: Arc::new(AuthoritativeHarnessValidator::new()),
            tool_executor: Some(tool_executor),
            agent_provider: Some(agent_provider),
            process_executor: None,
            git_port: None,
            active_agent_exec: Arc::new(AtomicBool::new(false)),
            active_job_cancels: Arc::new(Mutex::new(BTreeMap::new())),
            product_version: env!("CARGO_PKG_VERSION").to_string(),
            execution_mode: "EmbeddedLibrary (Hybrid Seam Ready)".to_string(),
        }
    }

    /// Attaches real local supervised process execution and Git ports for Personal MVP workflows.
    pub fn with_mvp_adapters(
        mut self,
        process_executor: Arc<dyn ProcessExecutorPort>,
        git_port: Arc<dyn GitPort>,
    ) -> Self {
        self.process_executor = Some(process_executor);
        self.git_port = Some(git_port);
        self
    }

    pub fn with_execution_mode(mut self, execution_mode: impl Into<String>) -> Self {
        let mode = execution_mode.into();
        if !mode.trim().is_empty() {
            self.execution_mode = mode;
        }
        self
    }

    pub fn with_validator(mut self, validator: Arc<dyn ValidatorPort>) -> Self {
        self.validator = validator;
        self
    }

    /// Returns the authoritative `ValidatorPort` shared by Graph `ValidatorNode` and Loop `Validating` (REV-01).
    pub fn validator_port(&self) -> Arc<dyn ValidatorPort> {
        Arc::clone(&self.validator)
    }

    pub fn with_version(
        storage: Arc<dyn StoragePort>,
        fs: Arc<dyn HarnessFsPort>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            storage,
            fs,
            validator: Arc::new(AuthoritativeHarnessValidator::new()),
            tool_executor: None,
            agent_provider: None,
            process_executor: None,
            git_port: None,
            active_agent_exec: Arc::new(AtomicBool::new(false)),
            active_job_cancels: Arc::new(Mutex::new(BTreeMap::new())),
            product_version: version.into(),
            execution_mode: "EmbeddedLibrary (Hybrid Seam Ready)".to_string(),
        }
    }

    /// Executes `apply_approved_harness_change` with an injectable fault hook for deterministic
    /// crash/recovery testing across all 9 durable boundaries (§16.3).
    pub fn apply_approved_harness_change_with_fault_hook(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
        fault_hook: &dyn ApplyFaultHook,
    ) -> AppResult<ApplyStatusSummary> {
        let change = self.require_change_request(change_id)?;
        let project = self.require_project(&change.project_id)?;

        if project.status != ProjectStatus::Active {
            return Err(AppError::PolicyViolation {
                rule: "PROJECT_ARCHIVED".to_string(),
                message: format!(
                    "cannot apply changes to archived project {}",
                    project.project_id
                ),
            });
        }
        if change.status != ChangeRequestStatus::Approved {
            return Err(AppError::ApprovalError {
                message: format!(
                    "change {} must be Approved before apply (current status: {:?})",
                    change_id, change.status
                ),
            });
        }
        if change.requires_intervention {
            return Err(AppError::Conflict {
                kind: "NEEDS_INTERVENTION".to_string(),
                message: format!("change {change_id} requires manual recovery/intervention"),
            });
        }

        let plan_hash = change
            .plan_hash
            .clone()
            .ok_or_else(|| AppError::ValidationFailed {
                message: "change request has no finalized plan_hash".to_string(),
                diagnostics: vec![],
            })?;

        // Check existing journal to prevent re-applying a completed or ambiguous apply.
        let prior_journal = self.storage.list_change_journal(change_id)?;
        if prior_journal
            .iter()
            .any(|j| j.entry_type == "ApplyCommitted" || j.entry_type == "ApplyIntent")
        {
            return Err(AppError::Conflict {
                kind: "APPLY_ALREADY_STARTED".to_string(),
                message: format!(
                    "change {change_id} already has apply journal entries; inspect recovery instead"
                ),
            });
        }

        // Verify valid non-expired approval bound to exact plan_hash.
        let approvals = self.storage.list_approvals_for_change(change_id)?;
        let now = UtcTimestamp::now();
        let active_approval = approvals
            .iter()
            .find(|a| {
                a.status == ApprovalRequestStatus::Approved
                    && a.bound_hash == plan_hash
                    && UtcTimestamp::parse_rfc3339(&a.expires_at)
                        .map(|exp| exp >= now)
                        .unwrap_or(false)
            })
            .ok_or_else(|| AppError::ApprovalError {
                message: format!(
                    "no valid unexpired approval bound to plan_hash '{plan_hash}' for {change_id}"
                ),
            })?;

        let items = self.storage.list_change_items(change_id)?;
        if items.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "cannot apply an empty change plan".to_string(),
                diagnostics: vec![],
            });
        }

        // Acquire project Harness execution lock.
        let lock_key = format!("project:{}:harness", project.project_id);
        let owner_id = format!("{}:{}", ctx.client_id, ctx.correlation_id);
        let now_str = now.to_rfc3339_utc();
        let fencing_token = self.storage.acquire_execution_lock(
            &lock_key,
            Some(&project.project_id),
            &owner_id,
            LOCK_TTL_SECONDS,
            &now_str,
        )?;

        let result = self.execute_apply_under_lock(
            ctx,
            &project,
            &change,
            active_approval,
            &plan_hash,
            &items,
            fencing_token,
            fault_hook,
        );

        let _ = self.storage.release_execution_lock(&lock_key, &owner_id);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_apply_under_lock(
        &self,
        ctx: &RequestContext,
        project: &ProjectRecord,
        change: &ChangeRequestSummary,
        approval: &ApprovalRequestRecord,
        plan_hash: &str,
        items: &[ChangeItemRecord],
        fencing_token: i64,
        fault_hook: &dyn ApplyFaultHook,
    ) -> AppResult<ApplyStatusSummary> {
        let change_id = &change.change_id;

        // Re-verify live filesystem pre-images (TOCTOU protection §8.4).
        let mut live_pre_hashes: BTreeMap<String, Option<String>> = BTreeMap::new();
        for item in items {
            let current = self
                .fs
                .read_project_file(&project.root_path, &item.relative_path)?;
            let current_hash = current.as_ref().map(|b| sha256_bytes(b));
            match item.operation {
                ChangeOperationKind::Create => {
                    if current_hash.is_some() {
                        let now_s = UtcTimestamp::now().to_rfc3339_utc();
                        self.storage.update_change_status(
                            change_id,
                            ChangeRequestStatus::StaleConflict,
                            None,
                            None,
                            &now_s,
                        )?;
                        self.record_audit(
                            ctx,
                            Some(&project.project_id),
                            "change.apply",
                            change_id.as_str(),
                            "BLOCKED",
                            "StaleConflict",
                            &format!("Create target already exists: {}", item.relative_path),
                        );
                        return Err(AppError::Conflict {
                            kind: "STALE_CREATE_CONFLICT".to_string(),
                            message: format!(
                                "target '{}' already exists on disk since plan approval",
                                item.relative_path
                            ),
                        });
                    }
                }
                ChangeOperationKind::Modify | ChangeOperationKind::Delete => {
                    if current_hash != item.pre_image_sha256 {
                        let now_s = UtcTimestamp::now().to_rfc3339_utc();
                        self.storage.update_change_status(
                            change_id,
                            ChangeRequestStatus::StaleConflict,
                            None,
                            None,
                            &now_s,
                        )?;
                        self.record_audit(
                            ctx,
                            Some(&project.project_id),
                            "change.apply",
                            change_id.as_str(),
                            "BLOCKED",
                            "StaleConflict",
                            &format!("Pre-image hash changed for {}", item.relative_path),
                        );
                        return Err(AppError::Conflict {
                            kind: "STALE_HASH_CONFLICT".to_string(),
                            message: format!(
                                "file '{}' changed on disk after approval (expected {:?}, found {:?})",
                                item.relative_path, item.pre_image_sha256, current_hash
                            ),
                        });
                    }
                }
            }
            live_pre_hashes.insert(item.relative_path.clone(), current_hash);
        }

        // Re-verify approval pre_image_hashes_json matches live hashes.
        let expected_pre_json =
            serde_json::to_string(&live_pre_hashes).expect("serialize pre_hashes");
        if approval.pre_image_hashes_json != expected_pre_json {
            let now_s = UtcTimestamp::now().to_rfc3339_utc();
            self.storage.update_change_status(
                change_id,
                ChangeRequestStatus::StaleConflict,
                None,
                None,
                &now_s,
            )?;
            return Err(AppError::Conflict {
                kind: "APPROVAL_PRE_IMAGE_MISMATCH".to_string(),
                message: "live pre-image hashes do not match approved snapshot".to_string(),
            });
        }

        // Re-check policy & proposed Harness state before mutating disk.
        let revalidation = self.evaluate_proposed_harness_state(project, items)?;
        if revalidation.status == ValidationStatus::Fail {
            return Err(AppError::PolicyViolation {
                rule: "PRE_APPLY_POLICY_CHECK".to_string(),
                message: "re-validation failed immediately before apply".to_string(),
            });
        }

        // Fault point 1: Before staging (no target mutation has occurred).
        fault_hook.check(ApplyFaultPoint::BeforeStaging)?;

        // Transition status Approved -> Applying.
        let start_str = UtcTimestamp::now().to_rfc3339_utc();
        self.storage.update_change_status(
            change_id,
            ChangeRequestStatus::Applying,
            Some(false),
            None,
            &start_str,
        )?;

        // Verify staged files exist & match post_image_sha256 for Create/Modify.
        for item in items {
            if matches!(
                item.operation,
                ChangeOperationKind::Create | ChangeOperationKind::Modify
            ) {
                let staged_rel =
                    item.staged_rel_path
                        .as_deref()
                        .ok_or_else(|| AppError::Storage {
                            operation: "verify_staged".to_string(),
                            message: format!(
                                "missing staged file reference for {}",
                                item.relative_path
                            ),
                        })?;
                let bytes = self.fs.read_internal_file(&project.root_path, staged_rel)?;
                let actual = sha256_bytes(&bytes);
                if Some(actual.as_str()) != item.post_image_sha256.as_deref() {
                    return Err(AppError::Conflict {
                        kind: "STAGED_TAMPERED".to_string(),
                        message: format!(
                            "staged content hash mismatch for '{}' (possible tampering)",
                            item.relative_path
                        ),
                    });
                }
                self.storage.update_change_item_apply_state(
                    &item.item_id,
                    ItemApplyState::Staged,
                    None,
                )?;
            }
        }
        if let Err(err) = fault_hook.check(ApplyFaultPoint::AfterStagingNewFile) {
            return self.abort_before_mutation(ctx, project, change_id, err);
        }

        // Create byte-exact backups for Modify and Delete operations.
        let mut backup_paths: BTreeMap<String, String> = BTreeMap::new();
        for item in items {
            if matches!(
                item.operation,
                ChangeOperationKind::Modify | ChangeOperationKind::Delete
            ) {
                let pre_sha =
                    item.pre_image_sha256
                        .as_deref()
                        .ok_or_else(|| AppError::ValidationFailed {
                            message: format!("missing pre_image_sha256 for {}", item.relative_path),
                            diagnostics: vec![],
                        })?;
                let backup_rel = self.fs.create_pre_image_backup(
                    &project.root_path,
                    change_id.as_str(),
                    item.seq_order,
                    &item.relative_path,
                    pre_sha,
                )?;
                self.storage.update_change_item_apply_state(
                    &item.item_id,
                    ItemApplyState::BackedUp,
                    Some(&backup_rel),
                )?;
                backup_paths.insert(item.relative_path.clone(), backup_rel);
            }
        }
        if let Err(err) = fault_hook.check(ApplyFaultPoint::AfterBackupCreation) {
            return self.abort_before_mutation(ctx, project, change_id, err);
        }

        // Write durable ApplyIntent journal record before any destination mutation.
        let intent_payload = serde_json::json!({
            "plan_hash": plan_hash,
            "approval_id": approval.approval_id,
            "fencing_token": fencing_token,
            "operation_count": items.len(),
            "backup_paths": backup_paths,
        });
        self.storage.append_change_journal(
            change_id,
            "ApplyIntent",
            &intent_payload.to_string(),
            &UtcTimestamp::now().to_rfc3339_utc(),
        )?;
        if let Err(err) = fault_hook.check(ApplyFaultPoint::AfterApplyIntentJournal) {
            return self.rollback_after_intent(
                ctx,
                project,
                change_id,
                items,
                &backup_paths,
                &[],
                fault_hook,
                err,
            );
        }

        // Apply each operation in deterministic seq_order.
        let mut applied_indices: Vec<usize> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let fs_op = FsApplyOperation {
                relative_path: item.relative_path.clone(),
                operation: item.operation,
                expected_pre_sha256: item.pre_image_sha256.clone(),
                expected_post_sha256: item.post_image_sha256.clone(),
                staged_rel_path: item.staged_rel_path.clone(),
            };

            let apply_res = self.fs.apply_operation(&project.root_path, &fs_op);
            match apply_res {
                Ok(post_hash) => {
                    applied_indices.push(idx);

                    // Fault injection right after disk mutation before completion journal write.
                    if matches!(
                        item.operation,
                        ChangeOperationKind::Create | ChangeOperationKind::Modify
                    ) {
                        if let Err(err) =
                            fault_hook.check(ApplyFaultPoint::AfterDestinationReplaceBeforeComplete)
                        {
                            return self.rollback_after_intent(
                                ctx,
                                project,
                                change_id,
                                items,
                                &backup_paths,
                                &applied_indices,
                                fault_hook,
                                err,
                            );
                        }
                    } else if item.operation == ChangeOperationKind::Delete {
                        if let Err(err) =
                            fault_hook.check(ApplyFaultPoint::AfterDeleteBeforeComplete)
                        {
                            return self.rollback_after_intent(
                                ctx,
                                project,
                                change_id,
                                items,
                                &backup_paths,
                                &applied_indices,
                                fault_hook,
                                err,
                            );
                        }
                    }

                    let op_payload = serde_json::json!({
                        "item_id": item.item_id,
                        "seq_order": item.seq_order,
                        "relative_path": item.relative_path,
                        "operation": item.operation.as_str(),
                        "pre_image_sha256": item.pre_image_sha256,
                        "post_image_sha256": post_hash,
                    });
                    self.storage.append_change_journal(
                        change_id,
                        "OperationApplied",
                        &op_payload.to_string(),
                        &UtcTimestamp::now().to_rfc3339_utc(),
                    )?;
                    self.storage.update_change_item_apply_state(
                        &item.item_id,
                        ItemApplyState::Applied,
                        None,
                    )?;

                    if idx == 0 && items.len() > 1 {
                        if let Err(err) = fault_hook.check(ApplyFaultPoint::AfterFirstOperation) {
                            return self.rollback_after_intent(
                                ctx,
                                project,
                                change_id,
                                items,
                                &backup_paths,
                                &applied_indices,
                                fault_hook,
                                err,
                            );
                        }
                    }
                }
                Err(err) => {
                    let _ = self.storage.update_change_item_apply_state(
                        &item.item_id,
                        ItemApplyState::Failed,
                        None,
                    );
                    return self.rollback_after_intent(
                        ctx,
                        project,
                        change_id,
                        items,
                        &backup_paths,
                        &applied_indices,
                        fault_hook,
                        err,
                    );
                }
            }
        }

        // All operations succeeded: commit journal, mark Applied, re-index Harness, audit & emit event.
        let done_str = UtcTimestamp::now().to_rfc3339_utc();
        self.storage.append_change_journal(
            change_id,
            "ApplyCommitted",
            &serde_json::json!({ "plan_hash": plan_hash, "applied_count": items.len() })
                .to_string(),
            &done_str,
        )?;
        self.storage.update_change_status(
            change_id,
            ChangeRequestStatus::Applied,
            Some(false),
            None,
            &done_str,
        )?;

        // Refresh derived SQLite Harness index after filesystem mutation.
        let _ = self.scan_project_harness_internal(ctx, project);

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "change.apply",
            change_id.as_str(),
            "ALLOW",
            "Applied",
            plan_hash,
        );
        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Harness",
            "ChangeRequestApplied",
            change_id.as_str(),
            &serde_json::json!({ "change_id": change_id, "plan_hash": plan_hash }),
        );

        self.build_apply_status(change_id)
    }

    fn abort_before_mutation(
        &self,
        ctx: &RequestContext,
        project: &ProjectRecord,
        change_id: &ChangeRequestId,
        err: AppError,
    ) -> AppResult<ApplyStatusSummary> {
        let now_s = UtcTimestamp::now().to_rfc3339_utc();
        let _ = self.storage.append_change_journal(
            change_id,
            "ApplyAbortedBeforeMutation",
            &serde_json::json!({ "reason": err.to_string() }).to_string(),
            &now_s,
        );
        let _ = self.storage.update_change_status(
            change_id,
            ChangeRequestStatus::RolledBack,
            Some(false),
            None,
            &now_s,
        );
        self.record_audit(
            ctx,
            Some(&project.project_id),
            "change.apply",
            change_id.as_str(),
            "ABORTED",
            "RolledBack",
            &err.to_string(),
        );
        Err(err)
    }

    #[allow(clippy::too_many_arguments)]
    fn rollback_after_intent(
        &self,
        ctx: &RequestContext,
        project: &ProjectRecord,
        change_id: &ChangeRequestId,
        items: &[ChangeItemRecord],
        backup_paths: &BTreeMap<String, String>,
        applied_indices: &[usize],
        fault_hook: &dyn ApplyFaultHook,
        trigger_err: AppError,
    ) -> AppResult<ApplyStatusSummary> {
        let now_s = UtcTimestamp::now().to_rfc3339_utc();
        let _ = self.storage.append_change_journal(
            change_id,
            "ApplyRollbackStarted",
            &serde_json::json!({
                "trigger_error": trigger_err.to_string(),
                "applied_count": applied_indices.len(),
            })
            .to_string(),
            &now_s,
        );

        let mut intervention_reasons: Vec<String> = Vec::new();

        for &idx in applied_indices.iter().rev() {
            if let Err(rb_fault) = fault_hook.check(ApplyFaultPoint::DuringReverseRollback) {
                intervention_reasons.push(format!(
                    "rollback interrupted before '{}': {rb_fault}",
                    items[idx].relative_path
                ));
                let _ = self.storage.update_change_item_apply_state(
                    &items[idx].item_id,
                    ItemApplyState::NeedsIntervention,
                    None,
                );
                break;
            }

            let item = &items[idx];
            let rb_op = FsRollbackOperation {
                relative_path: item.relative_path.clone(),
                operation: item.operation,
                expected_pre_sha256: item.pre_image_sha256.clone(),
                expected_post_sha256: item.post_image_sha256.clone(),
                backup_rel_path: backup_paths
                    .get(&item.relative_path)
                    .cloned()
                    .or_else(|| item.backup_rel_path.clone()),
            };

            match self.fs.rollback_operation(&project.root_path, &rb_op) {
                Ok(FsRollbackOutcome::RolledBack) => {
                    let _ = self.storage.update_change_item_apply_state(
                        &item.item_id,
                        ItemApplyState::RolledBack,
                        None,
                    );
                    let _ = self.storage.append_change_journal(
                        change_id,
                        "OperationRolledBack",
                        &serde_json::json!({
                            "item_id": item.item_id,
                            "relative_path": item.relative_path,
                            "operation": item.operation.as_str(),
                        })
                        .to_string(),
                        &UtcTimestamp::now().to_rfc3339_utc(),
                    );
                }
                Ok(FsRollbackOutcome::NeedsIntervention(reason)) => {
                    intervention_reasons.push(reason);
                    let _ = self.storage.update_change_item_apply_state(
                        &item.item_id,
                        ItemApplyState::NeedsIntervention,
                        None,
                    );
                }
                Err(io_err) => {
                    intervention_reasons.push(format!(
                        "rollback I/O failure for '{}': {io_err}",
                        item.relative_path
                    ));
                    let _ = self.storage.update_change_item_apply_state(
                        &item.item_id,
                        ItemApplyState::NeedsIntervention,
                        None,
                    );
                }
            }
        }

        if intervention_reasons.is_empty() {
            if let Err(fin_fault) = fault_hook.check(ApplyFaultPoint::DuringRollbackFinalization) {
                intervention_reasons
                    .push(format!("rollback finalization interrupted: {fin_fault}"));
            }
        }

        let fin_str = UtcTimestamp::now().to_rfc3339_utc();
        if intervention_reasons.is_empty() {
            let _ = self.storage.append_change_journal(
                change_id,
                "ApplyRolledBack",
                &serde_json::json!({ "restored_count": applied_indices.len() }).to_string(),
                &fin_str,
            );
            let _ = self.storage.update_change_status(
                change_id,
                ChangeRequestStatus::RolledBack,
                Some(false),
                None,
                &fin_str,
            );
            self.record_audit(
                ctx,
                Some(&project.project_id),
                "change.apply_rollback",
                change_id.as_str(),
                "ROLLED_BACK",
                "RolledBack",
                &trigger_err.to_string(),
            );
        } else {
            let combined = intervention_reasons.join("; ");
            let _ = self.storage.append_change_journal(
                change_id,
                "NeedsIntervention",
                &serde_json::json!({ "reason": combined }).to_string(),
                &fin_str,
            );
            // Keep status `Applying` with `requires_intervention = 1` so recovery inspection finds it.
            let _ = self.storage.update_change_status(
                change_id,
                ChangeRequestStatus::Applying,
                Some(true),
                Some(&combined),
                &fin_str,
            );
            self.record_audit(
                ctx,
                Some(&project.project_id),
                "change.needs_intervention",
                change_id.as_str(),
                "ESCALATED",
                "NeedsIntervention",
                &combined,
            );
        }

        Err(trigger_err)
    }

    pub(crate) fn require_project(&self, project_id: &ProjectId) -> AppResult<ProjectRecord> {
        let mut rec = self
            .storage
            .get_project(project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Project".to_string(),
                id: project_id.to_string(),
            })?;
        rec.root_available = self.fs.is_root_available(&rec.root_path);
        Ok(rec)
    }

    fn require_change_request(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<ChangeRequestSummary> {
        self.storage
            .get_change_request(change_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ChangeRequest".to_string(),
                id: change_id.to_string(),
            })
    }

    fn build_apply_status(&self, change_id: &ChangeRequestId) -> AppResult<ApplyStatusSummary> {
        let change = self.require_change_request(change_id)?;
        let items = self.storage.list_change_items(change_id)?;
        let journal_entries = self.storage.list_change_journal(change_id)?;
        let applied_count = items
            .iter()
            .filter(|i| i.apply_state == ItemApplyState::Applied)
            .count();
        let rolled_back_count = items
            .iter()
            .filter(|i| i.apply_state == ItemApplyState::RolledBack)
            .count();
        let failed_count = items
            .iter()
            .filter(|i| {
                matches!(
                    i.apply_state,
                    ItemApplyState::Failed | ItemApplyState::NeedsIntervention
                )
            })
            .count();
        Ok(ApplyStatusSummary {
            change_id: change.change_id,
            status: change.status,
            plan_hash: change.plan_hash,
            requires_intervention: change.requires_intervention,
            intervention_reason: change.intervention_reason,
            applied_count,
            rolled_back_count,
            failed_count,
            items,
            journal_entries,
        })
    }

    fn evaluate_proposed_harness_state(
        &self,
        project: &ProjectRecord,
        items: &[ChangeItemRecord],
    ) -> AppResult<HarnessValidationResult> {
        let started_at = UtcTimestamp::now();
        let baseline_files = self.fs.scan_harness_files(&project.root_path)?;
        let baseline_state = validate_harness_bundle(&baseline_files, &project.adapter_profile);

        let mut overlay: BTreeMap<String, Vec<u8>> = baseline_files
            .into_iter()
            .map(|f| (f.relative_path, f.bytes))
            .collect();

        let mut op_pairs = Vec::new();
        for item in items {
            op_pairs.push((item.relative_path.clone(), item.operation));
            match item.operation {
                ChangeOperationKind::Delete => {
                    overlay.remove(&item.relative_path);
                }
                ChangeOperationKind::Create | ChangeOperationKind::Modify => {
                    let staged_rel = item.staged_rel_path.as_deref().ok_or_else(|| {
                        AppError::ValidationFailed {
                            message: format!("missing staged content for '{}'", item.relative_path),
                            diagnostics: vec![],
                        }
                    })?;
                    let bytes = self.fs.read_internal_file(&project.root_path, staged_rel)?;
                    overlay.insert(item.relative_path.clone(), bytes);
                }
            }
        }

        let proposed_files: Vec<HarnessSourceFile> = overlay
            .into_iter()
            .map(|(relative_path, bytes)| HarnessSourceFile {
                relative_path,
                bytes,
            })
            .collect();

        let proposed_state = validate_harness_bundle(&proposed_files, &project.adapter_profile);
        let mut all_diagnostics = proposed_state.diagnostics.clone();
        all_diagnostics.extend(validate_proposed_change(
            &baseline_state,
            &proposed_state,
            &op_pairs,
        ));

        let status = compute_overall_status(&all_diagnostics);
        let completed_at = UtcTimestamp::now();
        Ok(HarnessValidationResult {
            report_id: ValidationReportId::new(),
            project_id: project.project_id.clone(),
            scope: "ProposedChange".to_string(),
            snapshot_id: project.last_snapshot_id.clone(),
            change_id: items.first().map(|i| i.change_id.clone()),
            status,
            content_digest: proposed_state.content_digest,
            diagnostics: all_diagnostics,
            started_at,
            completed_at,
        })
    }

    fn scan_project_harness_internal(
        &self,
        ctx: &RequestContext,
        project: &ProjectRecord,
    ) -> AppResult<HarnessScanResult> {
        let scan_id = ScanId::new();
        let started_at = UtcTimestamp::now();
        let started_str = started_at.to_rfc3339_utc();

        if !self.fs.is_root_available(&project.root_path) {
            let err_json = serde_json::json!([{
                "code": "PROJECT_ROOT_UNAVAILABLE",
                "severity": "Error",
                "path": null,
                "line": null,
                "column": null,
                "message": "registered project root directory is currently unavailable"
            }])
            .to_string();
            let completed_str = UtcTimestamp::now().to_rfc3339_utc();
            let _ = self.storage.record_failed_scan(
                &scan_id,
                &project.project_id,
                &err_json,
                &started_str,
                &completed_str,
            );
            return Err(AppError::Filesystem {
                operation: "scan_project_harness".to_string(),
                message: format!(
                    "project root '{}' is currently unavailable",
                    project.display_root_path
                ),
            });
        }

        let files = match self.fs.scan_harness_files(&project.root_path) {
            Ok(f) => f,
            Err(err) => {
                let err_json = serde_json::json!([{
                    "code": "SCAN_IO_ERROR",
                    "severity": "Error",
                    "path": null,
                    "line": null,
                    "column": null,
                    "message": err.to_string()
                }])
                .to_string();
                let completed_str = UtcTimestamp::now().to_rfc3339_utc();
                let _ = self.storage.record_failed_scan(
                    &scan_id,
                    &project.project_id,
                    &err_json,
                    &started_str,
                    &completed_str,
                );
                self.record_audit(
                    ctx,
                    Some(&project.project_id),
                    "harness.scan",
                    project.project_id.as_str(),
                    "ERROR",
                    "Failed",
                    &err.to_string(),
                );
                return Err(err);
            }
        };

        let validated = validate_harness_bundle(&files, &project.adapter_profile);
        let warning_count = validated
            .diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Warn)
            .count();
        let error_count = validated
            .diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .count();

        let snapshot_id = HarnessSnapshotId::new();
        let validation_report_id = ValidationReportId::new();
        let manifest_version = validated
            .manifest
            .as_ref()
            .map(|m| m.version.clone())
            .unwrap_or_else(|| "0.0.0-uninitialized".to_string());
        let capabilities_json = serde_json::json!({
            "capabilities": validated.manifest.as_ref().map(|m| m.capabilities.clone()).unwrap_or_default(),
            "secret_refs": validated.manifest.as_ref().map(|m| m.secret_refs.clone()).unwrap_or_default(),
        })
        .to_string();

        let completed_at = UtcTimestamp::now();
        let completed_str = completed_at.to_rfc3339_utc();
        let diagnostics_json =
            serde_json::to_string(&validated.diagnostics).expect("serialize diagnostics");

        let payload = CommitScanPayload {
            scan_id: scan_id.clone(),
            project_id: project.project_id.clone(),
            snapshot_id: snapshot_id.clone(),
            validation_report_id: validation_report_id.clone(),
            manifest_version: manifest_version.clone(),
            content_digest: validated.content_digest.clone(),
            status: validated.status,
            warning_count,
            error_count,
            diagnostics_json,
            capabilities_json,
            artifacts: validated.artifacts,
            started_at: started_str,
            completed_at: completed_str,
        };

        let artifacts = self.storage.commit_harness_scan(&payload)?;

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "harness.scan",
            snapshot_id.as_str(),
            "ALLOW",
            validated.status.as_str(),
            &validated.content_digest,
        );
        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Harness",
            "HarnessIndexUpdated",
            snapshot_id.as_str(),
            &serde_json::json!({
                "snapshot_id": snapshot_id,
                "artifact_count": artifacts.len(),
                "status": validated.status.as_str(),
            }),
        );

        Ok(HarnessScanResult {
            scan_id,
            project_id: project.project_id.clone(),
            snapshot_id: Some(snapshot_id),
            validation_report_id,
            status: validated.status,
            manifest_version,
            content_digest: validated.content_digest,
            artifact_count: artifacts.len(),
            warning_count,
            error_count,
            diagnostics: validated.diagnostics,
            artifacts,
            started_at,
            completed_at,
        })
    }

    pub(crate) fn actor_label(actor: &ActorRef) -> String {
        match actor {
            ActorRef::CliUser => "cli_user".to_string(),
            ActorRef::GuiUser => "gui_user".to_string(),
            ActorRef::SystemRecovery => "system_recovery".to_string(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_audit(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        action: &str,
        target_ref: &str,
        policy_decision: &str,
        outcome: &str,
        detail_for_digest: &str,
    ) {
        let _ = self.storage.append_audit_event(&NewAuditEventRow {
            project_id: project_id.cloned(),
            correlation_id: ctx.correlation_id.to_string(),
            actor: Self::actor_label(&ctx.actor),
            action: action.to_string(),
            target_ref: target_ref.to_string(),
            policy_decision: policy_decision.to_string(),
            outcome: outcome.to_string(),
            details_digest: sha256_bytes(detail_for_digest.as_bytes()),
            created_at: UtcTimestamp::now().to_rfc3339_utc(),
        });
    }

    pub(crate) fn emit_event(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        category: &str,
        event_type: &str,
        entity_ref: &str,
        payload: &serde_json::Value,
    ) {
        let _ = self.storage.append_event_stream(&NewEventStreamRow {
            project_id: project_id.cloned(),
            category: category.to_string(),
            event_type: event_type.to_string(),
            correlation_id: ctx.correlation_id.to_string(),
            entity_ref: entity_ref.to_string(),
            payload_json: payload.to_string(),
            emitted_at: UtcTimestamp::now().to_rfc3339_utc(),
        });
    }
}

impl PlatformApi for PlatformApp {
    fn get_platform_info(&self, _ctx: &RequestContext) -> AppResult<PlatformInfo> {
        Ok(PlatformInfo {
            product_name: "Gantry Engineering Platform".to_string(),
            version: self.product_version.clone(),
            package_prefix: "gantry-".to_string(),
            execution_mode: self.execution_mode.clone(),
            architecture_layers: vec![
                "Project Harness (gantry-harness)".to_string(),
                "Engineering Loop (gantry-loop)".to_string(),
                "Graph Runtime (gantry-graph)".to_string(),
            ],
            canonical_table_count: CANONICAL_TABLE_COUNT,
            server_time_utc: UtcTimestamp::now(),
        })
    }

    fn get_storage_status(&self, _ctx: &RequestContext) -> AppResult<StorageStatus> {
        self.storage.get_storage_status()
    }

    fn register_project(
        &self,
        ctx: &RequestContext,
        req: RegisterProjectRequest,
    ) -> AppResult<ProjectRecord> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "project name must not be empty".to_string(),
                diagnostics: vec![],
            });
        }
        let adapter_profile = req.adapter_profile.trim();
        if adapter_profile.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "adapter_profile must not be empty".to_string(),
                diagnostics: vec![],
            });
        }

        let canonical = self.fs.canonicalize_project_root(&req.root_path)?;
        let project_id = ProjectId::new();
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();

        let mut rec = self.storage.insert_project(&NewProjectRow {
            project_id: project_id.clone(),
            name: name.to_string(),
            root_path: canonical.storage_root_path,
            display_root_path: canonical.display_root_path,
            canonical_root_key: canonical.canonical_root_key,
            adapter_profile: adapter_profile.to_string(),
            description: req.description.trim().to_string(),
            now_utc,
        })?;
        rec.root_available = true;
        if self.has_v5_mvp_schema() {
            let _ = self.ensure_project_execution_config_impl(&rec)?;
        }

        self.record_audit(
            ctx,
            Some(&rec.project_id),
            "project.register",
            rec.project_id.as_str(),
            "ALLOW",
            "Registered",
            &rec.canonical_root_key,
        );
        self.emit_event(
            ctx,
            Some(&rec.project_id),
            "System",
            "ProjectRegistered",
            rec.project_id.as_str(),
            &serde_json::json!({ "project_id": rec.project_id, "name": rec.name }),
        );
        Ok(rec)
    }

    fn list_projects(&self, _ctx: &RequestContext) -> AppResult<Vec<ProjectRecord>> {
        let mut list = self.storage.list_projects()?;
        for p in &mut list {
            p.root_available = self.fs.is_root_available(&p.root_path);
        }
        Ok(list)
    }

    fn get_project(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord> {
        self.require_project(project_id)
    }

    fn update_project_metadata(
        &self,
        ctx: &RequestContext,
        req: UpdateProjectMetadataRequest,
    ) -> AppResult<ProjectRecord> {
        if let Some(ref name) = req.name {
            if name.trim().is_empty() {
                return Err(AppError::ValidationFailed {
                    message: "project name must not be empty".to_string(),
                    diagnostics: vec![],
                });
            }
        }
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let mut rec = self.storage.update_project_metadata(
            &req.project_id,
            req.name.as_deref().map(str::trim),
            req.adapter_profile.as_deref().map(str::trim),
            req.description.as_deref().map(str::trim),
            &now_utc,
        )?;
        rec.root_available = self.fs.is_root_available(&rec.root_path);

        self.record_audit(
            ctx,
            Some(&rec.project_id),
            "project.update_metadata",
            rec.project_id.as_str(),
            "ALLOW",
            "Updated",
            &rec.name,
        );
        Ok(rec)
    }

    fn archive_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord> {
        let current = self.require_project(project_id)?;
        let next = current.status.transition_to(ProjectStatus::Archived)?;
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let mut rec = self
            .storage
            .set_project_status(project_id, next, &now_utc)?;
        rec.root_available = self.fs.is_root_available(&rec.root_path);

        self.record_audit(
            ctx,
            Some(project_id),
            "project.archive",
            project_id.as_str(),
            "ALLOW",
            "Archived",
            "history preserved",
        );
        Ok(rec)
    }

    fn reactivate_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectRecord> {
        let current = self.require_project(project_id)?;
        let next = current.status.transition_to(ProjectStatus::Active)?;
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let mut rec = self
            .storage
            .set_project_status(project_id, next, &now_utc)?;
        rec.root_available = self.fs.is_root_available(&rec.root_path);

        self.record_audit(
            ctx,
            Some(project_id),
            "project.reactivate",
            project_id.as_str(),
            "ALLOW",
            "Active",
            "reactivated",
        );
        Ok(rec)
    }

    fn scan_project_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessScanResult> {
        let project = self.require_project(project_id)?;
        let lock_key = format!("project:{}:harness", project.project_id);
        let owner_id = format!("{}:{}", ctx.client_id, ctx.correlation_id);
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        self.storage.acquire_execution_lock(
            &lock_key,
            Some(&project.project_id),
            &owner_id,
            LOCK_TTL_SECONDS,
            &now_str,
        )?;
        let res = self.scan_project_harness_internal(ctx, &project);
        let _ = self.storage.release_execution_lock(&lock_key, &owner_id);
        res
    }

    fn get_harness_overview(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessOverview> {
        let project = self.require_project(project_id)?;
        let artifacts = self.storage.list_harness_artifacts(project_id)?;
        let latest_snapshot = self.storage.get_latest_snapshot(project_id)?;
        let latest_validation = self.storage.get_latest_baseline_validation(project_id)?;

        let mut counts = ArtifactCounts {
            total: artifacts.len(),
            ..ArtifactCounts::default()
        };
        let mut manifest_present = false;
        let mut manifest_version = None;
        for a in &artifacts {
            match a.kind {
                ArtifactKind::Manifest => {
                    counts.manifest += 1;
                    manifest_present = true;
                    manifest_version = a.semver.clone();
                }
                ArtifactKind::Policy => counts.policy += 1,
                ArtifactKind::Validator => counts.validator += 1,
                ArtifactKind::Skill => counts.skill += 1,
                ArtifactKind::ReferenceDoc => counts.reference_doc += 1,
                ArtifactKind::GraphTemplate => counts.graph_template += 1,
                ArtifactKind::AdapterConfig => counts.adapter_config += 1,
            }
        }

        let (latest_validation_status, diagnostics) = match latest_validation {
            Some(v) => (Some(v.status), v.diagnostics),
            None => (None, vec![]),
        };

        Ok(HarnessOverview {
            project,
            latest_snapshot,
            latest_validation_status,
            manifest_present,
            manifest_version,
            artifact_counts: counts,
            diagnostics,
        })
    }

    fn list_harness_artifacts(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<HarnessArtifactSummary>> {
        let _ = self.require_project(project_id)?;
        self.storage.list_harness_artifacts(project_id)
    }

    fn get_harness_artifact(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<HarnessArtifactDetail> {
        let project = self.require_project(project_id)?;
        let norm_path = normalize_project_relative_path(relative_path)?;
        let summary = self
            .storage
            .get_harness_artifact(project_id, &norm_path)?
            .ok_or_else(|| AppError::NotFound {
                entity: "HarnessArtifact".to_string(),
                id: norm_path.clone(),
            })?;

        let raw_bytes = self
            .fs
            .read_project_file(&project.root_path, &norm_path)?
            .ok_or_else(|| AppError::NotFound {
                entity: "HarnessFileOnDisk".to_string(),
                id: norm_path.clone(),
            })?;
        let disk_sha256 = sha256_bytes(&raw_bytes);
        let drifted = disk_sha256 != summary.content_sha256;
        let source_text = String::from_utf8(raw_bytes).map_err(|_| AppError::ValidationFailed {
            message: format!("artifact '{norm_path}' is not valid UTF-8"),
            diagnostics: vec![],
        })?;

        let (parsed_metadata, diagnostics) = match summary.kind {
            ArtifactKind::Manifest => {
                let out = parse_manifest(&norm_path, &source_text);
                (
                    out.value.and_then(|v| serde_json::to_value(v).ok()),
                    out.diagnostics,
                )
            }
            ArtifactKind::Policy => {
                let out = parse_policy(&norm_path, &source_text);
                (
                    out.value.and_then(|v| serde_json::to_value(v).ok()),
                    out.diagnostics,
                )
            }
            ArtifactKind::Validator => {
                let out = parse_validator(&norm_path, &source_text);
                (
                    out.value.and_then(|v| serde_json::to_value(v).ok()),
                    out.diagnostics,
                )
            }
            ArtifactKind::Skill => {
                let out = parse_skill(&norm_path, &source_text);
                (
                    out.value
                        .and_then(|v| serde_json::to_value(v.frontmatter).ok()),
                    out.diagnostics,
                )
            }
            ArtifactKind::ReferenceDoc => {
                let out = parse_reference_doc(&norm_path, &source_text);
                (
                    out.value
                        .and_then(|v| v.frontmatter)
                        .and_then(|fm| serde_json::to_value(fm).ok()),
                    out.diagnostics,
                )
            }
            ArtifactKind::GraphTemplate | ArtifactKind::AdapterConfig => (None, vec![]),
        };

        Ok(HarnessArtifactDetail {
            summary,
            source_text,
            parsed_metadata,
            diagnostics,
            disk_sha256: Some(disk_sha256),
            drifted,
        })
    }

    fn validate_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessValidationResult> {
        let project = self.require_project(project_id)?;
        let started_at = UtcTimestamp::now();
        let files = self.fs.scan_harness_files(&project.root_path)?;
        let state = validate_harness_bundle(&files, &project.adapter_profile);
        let completed_at = UtcTimestamp::now();
        let report_id = ValidationReportId::new();
        let diagnostics_json =
            serde_json::to_string(&state.diagnostics).expect("serialize diagnostics");

        self.storage.record_baseline_validation(
            &report_id,
            &project.project_id,
            project.last_snapshot_id.as_ref(),
            state.status,
            &state.content_digest,
            &diagnostics_json,
            &started_at.to_rfc3339_utc(),
            &completed_at.to_rfc3339_utc(),
        )?;

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "harness.validate",
            report_id.as_str(),
            "ALLOW",
            state.status.as_str(),
            &state.content_digest,
        );

        Ok(HarnessValidationResult {
            report_id,
            project_id: project.project_id,
            scope: "Baseline".to_string(),
            snapshot_id: project.last_snapshot_id,
            change_id: None,
            status: state.status,
            content_digest: state.content_digest,
            diagnostics: state.diagnostics,
            started_at,
            completed_at,
        })
    }

    fn get_harness_snapshot(
        &self,
        _ctx: &RequestContext,
        snapshot_id: &HarnessSnapshotId,
    ) -> AppResult<HarnessSnapshotSummary> {
        self.storage
            .get_snapshot_by_id(snapshot_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "HarnessSnapshot".to_string(),
                id: snapshot_id.to_string(),
            })
    }

    fn create_harness_change_request(
        &self,
        ctx: &RequestContext,
        req: CreateChangeRequestInput,
    ) -> AppResult<ChangeRequestSummary> {
        let project = self.require_project(&req.project_id)?;
        if project.status != ProjectStatus::Active {
            return Err(AppError::PolicyViolation {
                rule: "PROJECT_ARCHIVED".to_string(),
                message: format!(
                    "cannot create change request for archived project {}",
                    project.project_id
                ),
            });
        }
        let prompt = req.prompt_or_summary.trim();
        if prompt.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "prompt_or_summary must not be empty".to_string(),
                diagnostics: vec![],
            });
        }

        // ADR-0004 & REV-06: AI natural-language and Rollback requests ALWAYS require ExplicitGate.
        let approval_mode = match req.origin {
            ChangeOrigin::AiNaturalLanguage | ChangeOrigin::Rollback => ApprovalMode::ExplicitGate,
            ChangeOrigin::DirectEdit => req
                .requested_approval_mode
                .unwrap_or(ApprovalMode::DirectUserCommit),
        };
        let plan_origin = match req.origin {
            ChangeOrigin::Rollback => PlanOrigin::RollbackGenerated,
            ChangeOrigin::DirectEdit | ChangeOrigin::AiNaturalLanguage => PlanOrigin::Manual,
        };

        let change_id = ChangeRequestId::new();
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        let origin_str = match req.origin {
            ChangeOrigin::DirectEdit => "DirectEdit",
            ChangeOrigin::AiNaturalLanguage => "AiNaturalLanguage",
            ChangeOrigin::Rollback => "Rollback",
        };

        let summary = self.storage.insert_change_request(&NewChangeRequestRow {
            change_id: change_id.clone(),
            project_id: project.project_id.clone(),
            base_snapshot_id: project.last_snapshot_id.clone(),
            origin_type: origin_str.to_string(),
            approval_mode,
            prompt_or_summary: prompt.to_string(),
            correlation_id: ctx.correlation_id.to_string(),
            plan_origin,
            rollback_source_change_id: None,
            created_by: Self::actor_label(&ctx.actor),
            now_utc,
        })?;

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "change.create",
            change_id.as_str(),
            "ALLOW",
            "Requested",
            prompt,
        );
        Ok(summary)
    }

    fn get_harness_change_request(
        &self,
        _ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ChangeRequestDetail> {
        let summary = self.require_change_request(change_id)?;
        let items = self.storage.list_change_items(change_id)?;
        let latest_validation = self.storage.get_latest_change_validation(change_id)?;
        let approvals = self.storage.list_approvals_for_change(change_id)?;
        let journal_entries = self.storage.list_change_journal(change_id)?;

        Ok(ChangeRequestDetail {
            summary,
            items,
            latest_validation,
            approvals,
            journal_entries,
        })
    }

    fn list_harness_change_requests(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>> {
        self.storage.list_change_requests(project_id)
    }

    fn set_change_plan(
        &self,
        ctx: &RequestContext,
        req: SetChangePlanInput,
    ) -> AppResult<ChangeRequestDetail> {
        let change = self.require_change_request(&req.change_id)?;
        let project = self.require_project(&change.project_id)?;

        if !change
            .status
            .can_transition_to(ChangeRequestStatus::Planned)
        {
            return Err(AppError::Conflict {
                kind: "INVALID_CHANGE_STATE".to_string(),
                message: format!(
                    "cannot update plan while change {} is in state {:?}",
                    change.change_id, change.status
                ),
            });
        }
        if req.operations.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "change plan must contain at least one operation".to_string(),
                diagnostics: vec![],
            });
        }
        if req.operations.len() > MAX_PLAN_OPERATIONS {
            return Err(AppError::ValidationFailed {
                message: format!("plan exceeds maximum operation count ({MAX_PLAN_OPERATIONS})"),
                diagnostics: vec![],
            });
        }

        // Load baseline Harness policies to classify protection levels.
        let baseline_files = self.fs.scan_harness_files(&project.root_path)?;
        let baseline_state = validate_harness_bundle(&baseline_files, &project.adapter_profile);
        let policy_refs: Vec<&PolicyDocument> = baseline_state.policies.values().collect();

        let mut seen_targets = HashSet::new();
        let mut total_bytes = 0usize;
        let mut items = Vec::with_capacity(req.operations.len());
        let mut digest_ops = Vec::with_capacity(req.operations.len());
        let mut touches_protected = false;

        for (idx, op) in req.operations.iter().enumerate() {
            let seq_order = (idx + 1) as u32;
            let norm_path = normalize_project_relative_path(&op.relative_path)?;
            if !seen_targets.insert(norm_path.clone()) {
                return Err(AppError::ValidationFailed {
                    message: format!("duplicate target path in plan: '{norm_path}'"),
                    diagnostics: vec![],
                });
            }
            if is_forbidden_relative_path(&norm_path) {
                return Err(AppError::PolicyViolation {
                    rule: "FORBIDDEN_PATH".to_string(),
                    message: format!("path '{norm_path}' is Forbidden and cannot be planned"),
                });
            }
            if classify_artifact_path(&norm_path).is_none() {
                return Err(AppError::ValidationFailed {
                    message: format!(
                        "path '{norm_path}' is not a supported Harness artifact path under .gantry/"
                    ),
                    diagnostics: vec![],
                });
            }

            let protection = resolve_protection_level(
                &norm_path,
                baseline_state.manifest.as_ref(),
                &policy_refs,
            );
            if protection == ProtectionLevel::Forbidden {
                return Err(AppError::PolicyViolation {
                    rule: "POLICY_FORBIDDEN".to_string(),
                    message: format!("policy forbids modifying '{norm_path}'"),
                });
            }
            let is_protected = protection == ProtectionLevel::Protected;
            if is_protected {
                touches_protected = true;
            }

            let existing_bytes = self.fs.read_project_file(&project.root_path, &norm_path)?;
            let old_size_bytes = existing_bytes.as_ref().map(|b| b.len() as u64);
            let pre_image_sha256 = existing_bytes.as_ref().map(|b| sha256_bytes(b));

            let (expected_state, proposed_bytes) =
                match op.operation {
                    ChangeOperationKind::Create => {
                        if existing_bytes.is_some() {
                            return Err(AppError::Conflict {
                                kind: "CREATE_TARGET_EXISTS".to_string(),
                                message: format!(
                                    "cannot plan Create for '{norm_path}': file already exists"
                                ),
                            });
                        }
                        let text = op.proposed_content.as_ref().ok_or_else(|| {
                            AppError::ValidationFailed {
                                message: format!(
                                    "Create operation for '{norm_path}' requires proposed_content"
                                ),
                                diagnostics: vec![],
                            }
                        })?;
                        (ExpectedFileState::Absent, Some(text.as_bytes().to_vec()))
                    }
                    ChangeOperationKind::Modify => {
                        if existing_bytes.is_none() {
                            return Err(AppError::Conflict {
                                kind: "MODIFY_TARGET_ABSENT".to_string(),
                                message: format!(
                                    "cannot plan Modify for '{norm_path}': file does not exist"
                                ),
                            });
                        }
                        let text = op.proposed_content.as_ref().ok_or_else(|| {
                            AppError::ValidationFailed {
                                message: format!(
                                    "Modify operation for '{norm_path}' requires proposed_content"
                                ),
                                diagnostics: vec![],
                            }
                        })?;
                        (ExpectedFileState::Present, Some(text.as_bytes().to_vec()))
                    }
                    ChangeOperationKind::Delete => {
                        if existing_bytes.is_none() {
                            return Err(AppError::Conflict {
                                kind: "DELETE_TARGET_ABSENT".to_string(),
                                message: format!(
                                    "cannot plan Delete for '{norm_path}': file does not exist"
                                ),
                            });
                        }
                        (ExpectedFileState::Present, None)
                    }
                };

            let mut new_size_bytes = None;
            let mut post_image_sha256 = None;
            let mut staged_rel_path = None;
            let mut is_binary = false;

            if let Some(ref b) = existing_bytes {
                if is_binary_bytes(b) {
                    return Err(AppError::ValidationFailed {
                        message: format!(
                            "binary Harness target '{norm_path}' is not supported for text plans"
                        ),
                        diagnostics: vec![],
                    });
                }
            }
            if let Some(ref new_bytes) = proposed_bytes {
                if new_bytes.len() > MAX_ARTIFACT_FILE_BYTES {
                    return Err(AppError::ValidationFailed {
                        message: format!(
                            "proposed file '{norm_path}' exceeds limit ({MAX_ARTIFACT_FILE_BYTES} bytes)"
                        ),
                        diagnostics: vec![],
                    });
                }
                total_bytes = total_bytes.saturating_add(new_bytes.len());
                if total_bytes > MAX_PLAN_TOTAL_BYTES {
                    return Err(AppError::ValidationFailed {
                        message: format!(
                            "total proposed plan size exceeds limit ({MAX_PLAN_TOTAL_BYTES} bytes)"
                        ),
                        diagnostics: vec![],
                    });
                }
                is_binary = is_binary_bytes(new_bytes);
                if is_binary {
                    return Err(AppError::ValidationFailed {
                        message: format!(
                            "binary proposed payload for '{norm_path}' is rejected by text governance"
                        ),
                        diagnostics: vec![],
                    });
                }
                new_size_bytes = Some(new_bytes.len() as u64);
                post_image_sha256 = Some(sha256_bytes(new_bytes));
                let staged = self.fs.stage_proposed_bytes(
                    &project.root_path,
                    change.change_id.as_str(),
                    seq_order,
                    new_bytes,
                )?;
                staged_rel_path = Some(staged);
            }

            let old_text = existing_bytes
                .as_deref()
                .and_then(|b| std::str::from_utf8(b).ok());
            let new_text = proposed_bytes
                .as_deref()
                .and_then(|b| std::str::from_utf8(b).ok());
            let diff_text = generate_unified_diff(&norm_path, op.operation, old_text, new_text);

            digest_ops.push(CanonicalPlanOpDigest {
                seq_order,
                relative_path: norm_path.clone(),
                operation: op.operation,
                pre_image_sha256: pre_image_sha256.clone(),
                post_image_sha256: post_image_sha256.clone(),
                is_binary,
            });

            items.push(ChangeItemRecord {
                item_id: ChangeItemId::new(),
                change_id: change.change_id.clone(),
                seq_order,
                relative_path: norm_path,
                operation: op.operation,
                expected_state,
                pre_image_sha256,
                post_image_sha256,
                old_size_bytes,
                new_size_bytes,
                diff_text: Some(diff_text),
                is_protected,
                is_binary,
                rationale: op.rationale.trim().to_string(),
                staged_rel_path,
                backup_rel_path: None,
                apply_state: ItemApplyState::Pending,
            });
        }

        let next_plan_version = change.plan_version + 1;
        let plan_hash = compute_plan_hash(
            change.change_id.as_str(),
            Some(baseline_state.content_digest.as_str()),
            next_plan_version,
            &digest_ops,
        );

        // Protected paths, AI requests, and Rollbacks ALWAYS require ExplicitGate.
        let effective_approval_mode = if touches_protected
            || matches!(
                change.origin,
                ChangeOrigin::AiNaturalLanguage | ChangeOrigin::Rollback
            ) {
            ApprovalMode::ExplicitGate
        } else {
            change.approval_mode
        };

        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        // Any mutation to the plan invalidates prior pending/approved approvals!
        self.storage
            .invalidate_pending_approvals(&change.change_id, &now_utc)?;

        self.storage.replace_change_plan(&ReplacePlanPayload {
            change_id: change.change_id.clone(),
            plan_origin: req.plan_origin,
            plan_version: next_plan_version,
            plan_hash: plan_hash.clone(),
            approval_mode: effective_approval_mode,
            status: ChangeRequestStatus::Planned,
            items,
            now_utc,
        })?;

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "change.plan_updated",
            change.change_id.as_str(),
            "ALLOW",
            "Planned",
            &plan_hash,
        );
        self.emit_event(
            ctx,
            Some(&project.project_id),
            "Harness",
            "ChangeRequestPlanned",
            change.change_id.as_str(),
            &serde_json::json!({
                "change_id": change.change_id,
                "plan_version": next_plan_version,
                "plan_hash": plan_hash,
                "plan_origin": req.plan_origin.as_str(),
            }),
        );

        self.get_harness_change_request(ctx, &change.change_id)
    }

    fn get_change_plan_diff(
        &self,
        _ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ChangePlanDiff> {
        let change = self.require_change_request(change_id)?;
        let plan_hash = change.plan_hash.ok_or_else(|| AppError::ValidationFailed {
            message: format!("change {change_id} has no plan yet"),
            diagnostics: vec![],
        })?;
        let items = self.storage.list_change_items(change_id)?;
        let files = items
            .into_iter()
            .map(|i| FileDiffEntry {
                seq_order: i.seq_order,
                relative_path: i.relative_path,
                operation: i.operation,
                is_protected: i.is_protected,
                is_binary: i.is_binary,
                pre_image_sha256: i.pre_image_sha256,
                post_image_sha256: i.post_image_sha256,
                old_size_bytes: i.old_size_bytes,
                new_size_bytes: i.new_size_bytes,
                unified_diff: i.diff_text.unwrap_or_default(),
                rationale: i.rationale,
            })
            .collect();

        Ok(ChangePlanDiff {
            change_id: change.change_id,
            plan_version: change.plan_version,
            plan_hash,
            plan_origin: change.plan_origin,
            files,
        })
    }

    fn validate_harness_change_request(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<HarnessValidationResult> {
        let change = self.require_change_request(change_id)?;
        let project = self.require_project(&change.project_id)?;
        let plan_hash = change
            .plan_hash
            .clone()
            .ok_or_else(|| AppError::ValidationFailed {
                message: format!("change {change_id} has no plan to validate"),
                diagnostics: vec![],
            })?;
        let items = self.storage.list_change_items(change_id)?;
        if items.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "change plan has no operations".to_string(),
                diagnostics: vec![],
            });
        }

        // Verify current live disk pre-image hashes still match the plan.
        let mut pre_image_map: BTreeMap<String, Option<String>> = BTreeMap::new();
        for item in &items {
            let current = self
                .fs
                .read_project_file(&project.root_path, &item.relative_path)?;
            let current_hash = current.as_ref().map(|b| sha256_bytes(b));
            if current_hash != item.pre_image_sha256 {
                return Err(AppError::Conflict {
                    kind: "STALE_HASH_CONFLICT".to_string(),
                    message: format!(
                        "file '{}' changed on disk since planning (expected {:?}, actual {:?})",
                        item.relative_path, item.pre_image_sha256, current_hash
                    ),
                });
            }
            pre_image_map.insert(item.relative_path.clone(), current_hash);
        }

        let mut report = self.evaluate_proposed_harness_state(&project, &items)?;
        report.change_id = Some(change.change_id.clone());

        let next_status = if report.status == ValidationStatus::Fail {
            ChangeRequestStatus::ValidationFailed
        } else {
            ChangeRequestStatus::PendingApproval
        };
        let now = UtcTimestamp::now();
        let now_str = now.to_rfc3339_utc();
        let violations_json =
            serde_json::to_string(&report.diagnostics).expect("serialize violations");

        self.storage
            .record_change_validation(&NewChangeValidationRow {
                report_id: report.report_id.clone(),
                project_id: project.project_id.clone(),
                change_id: change.change_id.clone(),
                validator_id: "gantry.harness.change_validator".to_string(),
                status: report.status,
                violations_json,
                report_digest: report.content_digest.clone(),
                plan_hash: plan_hash.clone(),
                next_change_status: next_status,
                now_utc: now_str.clone(),
            })?;

        // Create hash-bound ApprovalRequest when validation passes or warns (never on Fail).
        if next_status == ChangeRequestStatus::PendingApproval {
            self.storage
                .invalidate_pending_approvals(&change.change_id, &now_str)?;

            let expires_at = UtcTimestamp::from_datetime(
                now.as_datetime() + Duration::minutes(APPROVAL_TTL_MINUTES),
            )
            .to_rfc3339_utc();
            let scope_summary = format!(
                "{} operation(s), validation={}, report={}, plan_v={}",
                items.len(),
                report.status.as_str(),
                report.report_id,
                change.plan_version
            );
            let pre_image_hashes_json =
                serde_json::to_string(&pre_image_map).expect("serialize pre_image_map");

            let approval = self
                .storage
                .create_approval_request(&NewApprovalRequestRow {
                    approval_id: ApprovalRequestId::new(),
                    project_id: project.project_id.clone(),
                    change_id: change.change_id.clone(),
                    approval_mode: change.approval_mode,
                    bound_hash: plan_hash.clone(),
                    pre_image_hashes_json,
                    scope_summary,
                    expires_at,
                    now_utc: now_str,
                })?;

            self.emit_event(
                ctx,
                Some(&project.project_id),
                "Approval",
                "ApprovalRequested",
                approval.approval_id.as_str(),
                &serde_json::json!({
                    "approval_id": approval.approval_id,
                    "change_id": change.change_id,
                    "bound_hash": plan_hash,
                    "validation_status": report.status.as_str(),
                }),
            );
        }

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "change.validate",
            change.change_id.as_str(),
            if report.status == ValidationStatus::Fail {
                "DENY"
            } else {
                "ALLOW"
            },
            report.status.as_str(),
            &report.content_digest,
        );

        Ok(report)
    }

    fn grant_approval(
        &self,
        ctx: &RequestContext,
        cmd: GrantApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord> {
        let approval = self
            .storage
            .get_approval_request(&cmd.approval_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ApprovalRequest".to_string(),
                id: cmd.approval_id.to_string(),
            })?;

        if approval.status != ApprovalRequestStatus::Pending {
            return Err(AppError::Conflict {
                kind: "APPROVAL_NOT_PENDING".to_string(),
                message: format!(
                    "approval {} is in state {:?}, cannot grant",
                    approval.approval_id, approval.status
                ),
            });
        }

        let now = UtcTimestamp::now();
        if let Ok(exp) = UtcTimestamp::parse_rfc3339(&approval.expires_at) {
            if exp < now {
                return Err(AppError::ApprovalError {
                    message: format!("approval {} has expired", approval.approval_id),
                });
            }
        }

        if approval.bound_hash != cmd.expected_bound_hash {
            return Err(AppError::Conflict {
                kind: "APPROVAL_HASH_MISMATCH".to_string(),
                message: format!(
                    "approval bound_hash mismatch (expected {}, actual {})",
                    cmd.expected_bound_hash, approval.bound_hash
                ),
            });
        }

        // Verify change request is still PendingApproval, matches plan_hash, and passed validation.
        if let Some(ref change_id) = approval.change_id {
            let change = self.require_change_request(change_id)?;
            if change.status != ChangeRequestStatus::PendingApproval {
                return Err(AppError::Conflict {
                    kind: "CHANGE_NOT_PENDING_APPROVAL".to_string(),
                    message: format!(
                        "change {change_id} is in state {:?}, expected PendingApproval",
                        change.status
                    ),
                });
            }
            if change.plan_hash.as_deref() != Some(approval.bound_hash.as_str()) {
                return Err(AppError::Conflict {
                    kind: "STALE_PLAN_APPROVAL".to_string(),
                    message: "change plan was mutated after approval request creation".to_string(),
                });
            }
            if change.validation_status == Some(ValidationStatus::Fail)
                || change.validation_status.is_none()
            {
                return Err(AppError::ApprovalError {
                    message: "cannot grant approval for a failed or missing validation".to_string(),
                });
            }
            // Enforce ExplicitGate when required by change policy.
            if change.approval_mode == ApprovalMode::ExplicitGate
                && cmd.approval_mode != ApprovalMode::ExplicitGate
            {
                return Err(AppError::PolicyViolation {
                    rule: "EXPLICIT_GATE_REQUIRED".to_string(),
                    message: "this change requires ExplicitGate approval mode".to_string(),
                });
            }
        } else if approval.approval_mode == ApprovalMode::ExplicitGate
            && cmd.approval_mode != ApprovalMode::ExplicitGate
        {
            return Err(AppError::PolicyViolation {
                rule: "EXPLICIT_GATE_REQUIRED".to_string(),
                message: "this graph approval gate requires ExplicitGate approval mode".to_string(),
            });
        }

        let now_str = now.to_rfc3339_utc();
        let decision = ApprovalDecisionRecord {
            decision_id: ApprovalDecisionId::new(),
            approval_id: approval.approval_id.clone(),
            decision: "Approved".to_string(),
            approval_mode: cmd.approval_mode,
            bound_hash: approval.bound_hash.clone(),
            actor: Self::actor_label(&ctx.actor),
            rationale: cmd.rationale.trim().to_string(),
            decided_at: now_str.clone(),
        };

        self.storage.record_approval_decision(
            &decision,
            ApprovalRequestStatus::Approved,
            Some(ChangeRequestStatus::Approved),
            &now_str,
        )?;

        self.record_audit(
            ctx,
            Some(&approval.project_id),
            "approval.grant",
            approval.approval_id.as_str(),
            "ALLOW",
            "Approved",
            &approval.bound_hash,
        );
        self.emit_event(
            ctx,
            Some(&approval.project_id),
            "Approval",
            "ApprovalResolved",
            approval.approval_id.as_str(),
            &serde_json::json!({
                "approval_id": approval.approval_id,
                "decision": "Approved",
                "bound_hash": approval.bound_hash,
            }),
        );

        self.storage
            .get_approval_request(&approval.approval_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ApprovalRequest".to_string(),
                id: approval.approval_id.to_string(),
            })
    }

    fn deny_approval(
        &self,
        ctx: &RequestContext,
        cmd: DenyApprovalCommand,
    ) -> AppResult<ApprovalRequestRecord> {
        let approval = self
            .storage
            .get_approval_request(&cmd.approval_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ApprovalRequest".to_string(),
                id: cmd.approval_id.to_string(),
            })?;

        if approval.status != ApprovalRequestStatus::Pending {
            return Err(AppError::Conflict {
                kind: "APPROVAL_NOT_PENDING".to_string(),
                message: format!(
                    "approval {} is in state {:?}, cannot deny",
                    approval.approval_id, approval.status
                ),
            });
        }
        if approval.bound_hash != cmd.expected_bound_hash {
            return Err(AppError::Conflict {
                kind: "APPROVAL_HASH_MISMATCH".to_string(),
                message: "approval bound_hash mismatch".to_string(),
            });
        }

        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let decision = ApprovalDecisionRecord {
            decision_id: ApprovalDecisionId::new(),
            approval_id: approval.approval_id.clone(),
            decision: "Rejected".to_string(),
            approval_mode: approval.approval_mode,
            bound_hash: approval.bound_hash.clone(),
            actor: Self::actor_label(&ctx.actor),
            rationale: cmd.rationale.trim().to_string(),
            decided_at: now_str.clone(),
        };

        self.storage.record_approval_decision(
            &decision,
            ApprovalRequestStatus::Rejected,
            Some(ChangeRequestStatus::Rejected),
            &now_str,
        )?;

        // If this approval belonged to a Graph ApprovalGateNode, cancel node and waiting run cleanly.
        if let Some(ref node_exec_id) = approval.node_exec_id {
            let _ = self.storage.update_node_execution(
                node_exec_id,
                NodeExecutionStatus::Cancelled,
                None,
                None,
                None,
                Some("APPROVAL_DENIED"),
                Some(cmd.rationale.trim()),
                None,
                Some(&now_str),
                &now_str,
            );
            let runs = self.storage.list_graph_runs(Some(&approval.project_id))?;
            for r in runs {
                if r.status == GraphRunStatus::WaitingApproval {
                    let execs = self.storage.list_node_executions(&r.run_id)?;
                    if execs.iter().any(|e| &e.node_exec_id == node_exec_id) {
                        if let Ok(j) = self.storage.append_graph_journal(
                            &r.run_id,
                            "ApprovalDenied",
                            &serde_json::json!({
                                "approval_id": approval.approval_id,
                                "rationale": cmd.rationale.trim(),
                            })
                            .to_string(),
                            &now_str,
                        ) {
                            let _ = self.storage.update_graph_run_state(
                                &r.run_id,
                                GraphRunStatus::Cancelled,
                                j.journal_seq,
                                &r.usage,
                                Some("APPROVAL_DENIED"),
                                Some(cmd.rationale.trim()),
                                None,
                                None,
                                &now_str,
                            );
                        }
                        break;
                    }
                }
            }
        }

        self.record_audit(
            ctx,
            Some(&approval.project_id),
            "approval.deny",
            approval.approval_id.as_str(),
            "DENY",
            "Rejected",
            &cmd.rationale,
        );
        self.emit_event(
            ctx,
            Some(&approval.project_id),
            "Approval",
            "ApprovalResolved",
            approval.approval_id.as_str(),
            &serde_json::json!({
                "approval_id": approval.approval_id,
                "decision": "Rejected",
            }),
        );

        self.storage
            .get_approval_request(&approval.approval_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ApprovalRequest".to_string(),
                id: approval.approval_id.to_string(),
            })
    }

    fn apply_approved_harness_change(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.apply_approved_harness_change_with_fault_hook(ctx, change_id, &NoopFaultHook)
    }

    fn create_rollback_change_request(
        &self,
        ctx: &RequestContext,
        req: CreateRollbackRequestInput,
    ) -> AppResult<ChangeRequestDetail> {
        let source = self.require_change_request(&req.source_change_id)?;
        if source.status != ChangeRequestStatus::Applied {
            return Err(AppError::Conflict {
                kind: "ROLLBACK_SOURCE_NOT_APPLIED".to_string(),
                message: format!(
                    "only Applied change requests can be rolled back (status: {:?})",
                    source.status
                ),
            });
        }
        let project = self.require_project(&source.project_id)?;
        let source_items = self.storage.list_change_items(&source.change_id)?;
        if source_items.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "source change has no items to roll back".to_string(),
                diagnostics: vec![],
            });
        }

        // Verify current target files still match the state produced by the source apply
        // and construct inverse operations from verified backups.
        let mut inverse_ops = Vec::with_capacity(source_items.len());
        for item in source_items.iter().rev() {
            let live_bytes = self
                .fs
                .read_project_file(&project.root_path, &item.relative_path)?;
            let live_sha = live_bytes.as_ref().map(|b| sha256_bytes(b));

            match item.operation {
                ChangeOperationKind::Create => {
                    if live_sha != item.post_image_sha256 {
                        return Err(AppError::Conflict {
                            kind: "ROLLBACK_TARGET_DIVERGED".to_string(),
                            message: format!(
                                "cannot create rollback: created file '{}' diverged on disk",
                                item.relative_path
                            ),
                        });
                    }
                    inverse_ops.push(crate::dto::ChangePlanOperationInput {
                        relative_path: item.relative_path.clone(),
                        operation: ChangeOperationKind::Delete,
                        proposed_content: None,
                        rationale: format!(
                            "Rollback Create from {}: {}",
                            source.change_id,
                            req.rationale.trim()
                        ),
                    });
                }
                ChangeOperationKind::Modify => {
                    if live_sha != item.post_image_sha256 {
                        return Err(AppError::Conflict {
                            kind: "ROLLBACK_TARGET_DIVERGED".to_string(),
                            message: format!(
                                "cannot create rollback: modified file '{}' diverged on disk",
                                item.relative_path
                            ),
                        });
                    }
                    let backup_rel =
                        item.backup_rel_path
                            .as_deref()
                            .ok_or_else(|| AppError::Conflict {
                                kind: "ROLLBACK_BACKUP_MISSING".to_string(),
                                message: format!(
                                    "no verified backup recorded for '{}'",
                                    item.relative_path
                                ),
                            })?;
                    let old_bytes = self.fs.read_internal_file(&project.root_path, backup_rel)?;
                    if Some(sha256_bytes(&old_bytes)) != item.pre_image_sha256 {
                        return Err(AppError::Conflict {
                            kind: "ROLLBACK_BACKUP_CORRUPT".to_string(),
                            message: format!(
                                "backup integrity check failed for '{}'",
                                item.relative_path
                            ),
                        });
                    }
                    let old_text =
                        String::from_utf8(old_bytes).map_err(|_| AppError::ValidationFailed {
                            message: format!(
                                "backup for '{}' is not valid UTF-8",
                                item.relative_path
                            ),
                            diagnostics: vec![],
                        })?;
                    inverse_ops.push(crate::dto::ChangePlanOperationInput {
                        relative_path: item.relative_path.clone(),
                        operation: ChangeOperationKind::Modify,
                        proposed_content: Some(old_text),
                        rationale: format!(
                            "Rollback Modify from {}: {}",
                            source.change_id,
                            req.rationale.trim()
                        ),
                    });
                }
                ChangeOperationKind::Delete => {
                    if live_sha.is_some() {
                        return Err(AppError::Conflict {
                            kind: "ROLLBACK_TARGET_DIVERGED".to_string(),
                            message: format!(
                                "cannot create rollback: deleted file '{}' was recreated on disk",
                                item.relative_path
                            ),
                        });
                    }
                    let backup_rel =
                        item.backup_rel_path
                            .as_deref()
                            .ok_or_else(|| AppError::Conflict {
                                kind: "ROLLBACK_BACKUP_MISSING".to_string(),
                                message: format!(
                                    "no verified backup recorded for deleted file '{}'",
                                    item.relative_path
                                ),
                            })?;
                    let old_bytes = self.fs.read_internal_file(&project.root_path, backup_rel)?;
                    if Some(sha256_bytes(&old_bytes)) != item.pre_image_sha256 {
                        return Err(AppError::Conflict {
                            kind: "ROLLBACK_BACKUP_CORRUPT".to_string(),
                            message: format!(
                                "backup integrity check failed for '{}'",
                                item.relative_path
                            ),
                        });
                    }
                    let old_text =
                        String::from_utf8(old_bytes).map_err(|_| AppError::ValidationFailed {
                            message: format!(
                                "backup for '{}' is not valid UTF-8",
                                item.relative_path
                            ),
                            diagnostics: vec![],
                        })?;
                    inverse_ops.push(crate::dto::ChangePlanOperationInput {
                        relative_path: item.relative_path.clone(),
                        operation: ChangeOperationKind::Create,
                        proposed_content: Some(old_text),
                        rationale: format!(
                            "Rollback Delete from {}: {}",
                            source.change_id,
                            req.rationale.trim()
                        ),
                    });
                }
            }
        }

        // Create new governed rollback ChangeRequest linked to source_change_id.
        let rollback_id = ChangeRequestId::new();
        let now_utc = UtcTimestamp::now().to_rfc3339_utc();
        self.storage.insert_change_request(&NewChangeRequestRow {
            change_id: rollback_id.clone(),
            project_id: project.project_id.clone(),
            base_snapshot_id: project.last_snapshot_id.clone(),
            origin_type: "Rollback".to_string(),
            approval_mode: ApprovalMode::ExplicitGate,
            prompt_or_summary: format!(
                "Rollback of {}: {}",
                source.change_id,
                req.rationale.trim()
            ),
            correlation_id: ctx.correlation_id.to_string(),
            plan_origin: PlanOrigin::RollbackGenerated,
            rollback_source_change_id: Some(source.change_id.clone()),
            created_by: Self::actor_label(&ctx.actor),
            now_utc,
        })?;

        self.record_audit(
            ctx,
            Some(&project.project_id),
            "change.rollback_created",
            rollback_id.as_str(),
            "ALLOW",
            "Requested",
            source.change_id.as_str(),
        );
        self.record_audit(
            ctx,
            Some(&project.project_id),
            "change.rollback_linked",
            source.change_id.as_str(),
            "ALLOW",
            "RollbackCreated",
            rollback_id.as_str(),
        );

        self.set_change_plan(
            ctx,
            SetChangePlanInput {
                change_id: rollback_id,
                plan_origin: PlanOrigin::RollbackGenerated,
                operations: inverse_ops,
            },
        )
    }

    fn get_change_apply_status(
        &self,
        _ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        self.build_apply_status(change_id)
    }

    fn inspect_harness_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<RecoveryInspection> {
        let rows = self.storage.list_recovery_change_requests(project_id)?;
        let mut candidates = Vec::new();
        for ch in rows {
            let items = self.storage.list_change_items(&ch.change_id)?;
            let journal = self.storage.list_change_journal(&ch.change_id)?;
            let tail_type = journal.last().map(|j| j.entry_type.clone());
            let recommended_action = if ch.requires_intervention {
                "Inspect backups and disk hashes before running recover_harness_change".to_string()
            } else {
                "Run recover_harness_change to verify and rollback/finalize safely".to_string()
            };
            let item_states = items
                .into_iter()
                .map(|i| (i.relative_path, i.apply_state))
                .collect();
            candidates.push(RecoveryCandidate {
                change_id: ch.change_id,
                project_id: ch.project_id,
                status: ch.status,
                requires_intervention: ch.requires_intervention,
                intervention_reason: ch.intervention_reason,
                recommended_action,
                journal_tail_type: tail_type,
                item_states,
            });
        }

        self.record_audit(
            ctx,
            project_id,
            "recovery.inspect",
            project_id.map(|p| p.as_str()).unwrap_or("all"),
            "ALLOW",
            &format!("{} candidate(s)", candidates.len()),
            "recovery_scan",
        );

        Ok(RecoveryInspection {
            project_id: project_id.cloned(),
            candidates,
            checked_at: UtcTimestamp::now(),
        })
    }

    /// Idempotent crash recovery for an interrupted or intervention-flagged Harness apply.
    /// Never overwrites unrecognized user edits; preserves backups whenever safety cannot be proven.
    fn recover_harness_change(
        &self,
        ctx: &RequestContext,
        change_id: &ChangeRequestId,
    ) -> AppResult<ApplyStatusSummary> {
        let change = self.require_change_request(change_id)?;
        if matches!(
            change.status,
            ChangeRequestStatus::Applied | ChangeRequestStatus::RolledBack
        ) && !change.requires_intervention
        {
            return self.build_apply_status(change_id);
        }

        let project = self.require_project(&change.project_id)?;
        let items = self.storage.list_change_items(change_id)?;

        // Check if every operation already matches its post-image state on disk.
        let mut all_post_match = !items.is_empty();
        for item in &items {
            let live = self
                .fs
                .read_project_file(&project.root_path, &item.relative_path)?;
            let live_sha = live.as_ref().map(|b| sha256_bytes(b));
            let matches_post = match item.operation {
                ChangeOperationKind::Create | ChangeOperationKind::Modify => {
                    live_sha == item.post_image_sha256
                }
                ChangeOperationKind::Delete => live_sha.is_none(),
            };
            if !matches_post {
                all_post_match = false;
                break;
            }
        }

        if all_post_match && !change.requires_intervention {
            let now_s = UtcTimestamp::now().to_rfc3339_utc();
            for item in &items {
                let _ = self.storage.update_change_item_apply_state(
                    &item.item_id,
                    ItemApplyState::Applied,
                    None,
                );
            }
            self.storage.append_change_journal(
                change_id,
                "RecoveryCommittedPostImage",
                &serde_json::json!({ "verified_items": items.len() }).to_string(),
                &now_s,
            )?;
            self.storage.update_change_status(
                change_id,
                ChangeRequestStatus::Applied,
                Some(false),
                None,
                &now_s,
            )?;
            let _ = self.scan_project_harness_internal(ctx, &project);
            self.record_audit(
                ctx,
                Some(&project.project_id),
                "recovery.complete",
                change_id.as_str(),
                "ALLOW",
                "Applied",
                "all post-images verified",
            );
            return self.build_apply_status(change_id);
        }

        // Otherwise attempt verified reverse-order rollback of any mutated items.
        let mut intervention_reasons = Vec::new();
        for item in items.iter().rev() {
            let live = self
                .fs
                .read_project_file(&project.root_path, &item.relative_path)?;
            let live_sha = live.as_ref().map(|b| sha256_bytes(b));
            // Already at original pre-image state -> idempotently mark RolledBack.
            if live_sha == item.pre_image_sha256 {
                let _ = self.storage.update_change_item_apply_state(
                    &item.item_id,
                    ItemApplyState::RolledBack,
                    None,
                );
                continue;
            }

            let rb_op = FsRollbackOperation {
                relative_path: item.relative_path.clone(),
                operation: item.operation,
                expected_pre_sha256: item.pre_image_sha256.clone(),
                expected_post_sha256: item.post_image_sha256.clone(),
                backup_rel_path: item.backup_rel_path.clone(),
            };
            match self.fs.rollback_operation(&project.root_path, &rb_op)? {
                FsRollbackOutcome::RolledBack => {
                    let _ = self.storage.update_change_item_apply_state(
                        &item.item_id,
                        ItemApplyState::RolledBack,
                        None,
                    );
                }
                FsRollbackOutcome::NeedsIntervention(reason) => {
                    intervention_reasons.push(reason);
                    let _ = self.storage.update_change_item_apply_state(
                        &item.item_id,
                        ItemApplyState::NeedsIntervention,
                        None,
                    );
                }
            }
        }

        let now_s = UtcTimestamp::now().to_rfc3339_utc();
        if intervention_reasons.is_empty() {
            self.storage.append_change_journal(
                change_id,
                "RecoveryRolledBack",
                &serde_json::json!({ "restored_items": items.len() }).to_string(),
                &now_s,
            )?;
            self.storage.update_change_status(
                change_id,
                ChangeRequestStatus::RolledBack,
                Some(false),
                None,
                &now_s,
            )?;
            self.record_audit(
                ctx,
                Some(&project.project_id),
                "recovery.complete",
                change_id.as_str(),
                "ALLOW",
                "RolledBack",
                "all items verified at pre-image",
            );
        } else {
            let combined = intervention_reasons.join("; ");
            self.storage.append_change_journal(
                change_id,
                "NeedsIntervention",
                &serde_json::json!({ "reason": combined }).to_string(),
                &now_s,
            )?;
            self.storage.update_change_status(
                change_id,
                ChangeRequestStatus::Applying,
                Some(true),
                Some(&combined),
                &now_s,
            )?;
            self.record_audit(
                ctx,
                Some(&project.project_id),
                "recovery.needs_intervention",
                change_id.as_str(),
                "ESCALATED",
                "NeedsIntervention",
                &combined,
            );
        }

        self.build_apply_status(change_id)
    }

    fn list_audit_events(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        limit: usize,
    ) -> AppResult<Vec<AuditEventRecord>> {
        self.storage
            .list_audit_events(project_id, limit.clamp(1, 500))
    }

    fn list_graph_definitions(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GraphDefinitionSummary>> {
        self.list_graph_definitions_impl(ctx, project_id)
    }

    fn get_graph_definition(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<GraphDefinitionDetail> {
        self.get_graph_definition_impl(ctx, project_id, relative_path)
    }

    fn validate_graph_definition(
        &self,
        ctx: &RequestContext,
        req: ValidateGraphInput,
    ) -> AppResult<GraphValidationResult> {
        self.validate_graph_definition_impl(ctx, req)
    }

    fn start_graph_run(
        &self,
        ctx: &RequestContext,
        req: StartGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        self.start_graph_run_impl(ctx, req)
    }

    fn get_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
    ) -> AppResult<GraphRunDetail> {
        self.get_graph_run_impl(ctx, run_id)
    }

    fn list_graph_runs(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>> {
        self.list_graph_runs_impl(ctx, project_id)
    }

    fn cancel_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
    ) -> AppResult<GraphRunDetail> {
        self.cancel_graph_run_impl(ctx, run_id)
    }

    fn resume_graph_run(
        &self,
        ctx: &RequestContext,
        req: ResumeGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        self.resume_graph_run_impl(ctx, req)
    }

    fn inspect_graph_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<GraphRecoveryInspection> {
        self.inspect_graph_recovery_impl(ctx, project_id)
    }

    fn recover_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        granted_permissions: Vec<String>,
    ) -> AppResult<GraphRunDetail> {
        self.recover_graph_run_impl(ctx, run_id, &granted_permissions)
    }

    fn register_tool(&self, ctx: &RequestContext, req: RegisterToolInput) -> AppResult<ToolRecord> {
        self.register_tool_impl(ctx, req)
    }

    fn list_tools(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ToolRecord>> {
        self.list_tools_impl(ctx, project_id)
    }

    fn get_tool(
        &self,
        ctx: &RequestContext,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ToolRecord> {
        self.get_tool_impl(ctx, tool_id, version, project_id)
    }

    fn validate_tool_definition(
        &self,
        _ctx: &RequestContext,
        req: RegisterToolInput,
    ) -> AppResult<ToolValidationResult> {
        Ok(self.validate_tool_definition_impl(&req))
    }

    fn set_tool_availability(
        &self,
        ctx: &RequestContext,
        req: SetToolAvailabilityInput,
    ) -> AppResult<ToolRecord> {
        self.set_tool_availability_impl(ctx, req)
    }

    fn register_provider_profile(
        &self,
        ctx: &RequestContext,
        req: RegisterProviderProfileInput,
    ) -> AppResult<ProviderProfileRecord> {
        self.register_provider_profile_impl(ctx, req)
    }

    fn list_provider_profiles(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ProviderProfileRecord>> {
        self.list_provider_profiles_impl(ctx, project_id)
    }

    fn get_provider_profile(
        &self,
        ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderProfileRecord> {
        self.get_provider_profile_impl(ctx, profile_id, project_id)
    }

    fn validate_provider_profile(
        &self,
        ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderValidationResult> {
        self.validate_provider_profile_impl(ctx, profile_id, project_id)
    }

    fn poll_events(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        after_seq: i64,
        limit: usize,
    ) -> AppResult<EventPollResult> {
        self.poll_events_impl(ctx, project_id, after_seq, limit)
    }

    fn create_mission(
        &self,
        ctx: &RequestContext,
        req: CreateMissionInput,
    ) -> AppResult<MissionSummary> {
        self.create_mission_impl(ctx, req)
    }

    fn list_missions(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<MissionSummary>> {
        self.list_missions_impl(ctx, project_id)
    }

    fn get_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.get_mission_impl(ctx, mission_id)
    }

    fn update_mission(
        &self,
        ctx: &RequestContext,
        req: UpdateMissionInput,
    ) -> AppResult<MissionSummary> {
        self.update_mission_impl(ctx, req)
    }

    fn validate_mission_plan(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionPlanValidationResult> {
        self.validate_mission_plan_impl(ctx, mission_id)
    }

    fn start_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.start_mission_impl(ctx, mission_id)
    }

    fn advance_mission(
        &self,
        ctx: &RequestContext,
        req: AdvanceMissionInput,
    ) -> AppResult<MissionDetail> {
        self.advance_mission_impl(ctx, req)
    }

    fn pause_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionSummary> {
        self.pause_mission_impl(ctx, mission_id)
    }

    fn resume_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.resume_mission_impl(ctx, mission_id)
    }

    fn cancel_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.cancel_mission_impl(ctx, mission_id)
    }

    fn inspect_mission_recovery(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<MissionRecoveryInspection> {
        self.inspect_mission_recovery_impl(ctx, project_id)
    }

    fn recover_mission(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<MissionDetail> {
        self.recover_mission_impl(ctx, mission_id)
    }

    fn create_task(&self, ctx: &RequestContext, req: CreateTaskInput) -> AppResult<TaskRecord> {
        self.create_task_impl(ctx, req)
    }

    fn list_tasks(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskRecord>> {
        self.list_tasks_impl(ctx, mission_id)
    }

    fn get_task(&self, ctx: &RequestContext, task_id: &TaskId) -> AppResult<TaskRecord> {
        self.get_task_impl(ctx, task_id)
    }

    fn update_task(&self, ctx: &RequestContext, req: UpdateTaskInput) -> AppResult<TaskRecord> {
        self.update_task_impl(ctx, req)
    }

    fn reorder_tasks(
        &self,
        ctx: &RequestContext,
        req: ReorderTasksInput,
    ) -> AppResult<Vec<TaskRecord>> {
        self.reorder_tasks_impl(ctx, req)
    }

    fn bind_task_graph(
        &self,
        ctx: &RequestContext,
        req: BindTaskGraphInput,
    ) -> AppResult<TaskRecord> {
        self.bind_task_graph_impl(ctx, req)
    }

    fn list_task_attempts(
        &self,
        ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<Vec<TaskAttemptRecord>> {
        self.list_task_attempts_impl(ctx, task_id)
    }

    fn request_task_retry(
        &self,
        ctx: &RequestContext,
        req: RequestTaskRetryInput,
    ) -> AppResult<MissionDetail> {
        self.request_task_retry_impl(ctx, req)
    }

    fn get_loop_status(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<LoopStatusSummary> {
        self.get_loop_status_impl(ctx, mission_id)
    }

    fn list_loop_evaluations(
        &self,
        ctx: &RequestContext,
        mission_id: &MissionId,
    ) -> AppResult<Vec<LoopEvaluationRecord>> {
        self.list_loop_evaluations_impl(ctx, mission_id)
    }

    fn inspect_retry_safety(
        &self,
        ctx: &RequestContext,
        task_id: &TaskId,
    ) -> AppResult<RetrySafetyInspection> {
        self.inspect_retry_safety_impl(ctx, task_id)
    }

    fn onboard_project_harness(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<HarnessOnboardingReport> {
        self.onboard_project_harness_impl(ctx, project_id)
    }

    fn select_active_project(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        self.select_active_project_impl(ctx, project_id)
    }

    fn get_active_project(&self, ctx: &RequestContext) -> AppResult<Option<ProjectRecord>> {
        self.get_active_project_impl(ctx)
    }

    fn get_project_execution_config(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<ProjectExecutionConfig> {
        self.get_project_execution_config_impl(ctx, project_id)
    }

    fn update_project_execution_config(
        &self,
        ctx: &RequestContext,
        req: UpdateProjectExecutionConfigInput,
    ) -> AppResult<ProjectExecutionConfig> {
        self.update_project_execution_config_impl(ctx, req)
    }

    fn list_source_approvals(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        self.list_source_approvals_impl(ctx, project_id, mission_id)
    }

    fn get_source_approval(
        &self,
        ctx: &RequestContext,
        approval_id: &str,
    ) -> AppResult<SourceApprovalRecord> {
        self.get_source_approval_impl(ctx, approval_id)
    }

    fn approve_source_operation(
        &self,
        ctx: &RequestContext,
        req: ApproveSourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.approve_source_operation_impl(ctx, req)
    }

    fn deny_source_operation(
        &self,
        ctx: &RequestContext,
        req: DenySourceOperationInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.deny_source_operation_impl(ctx, req)
    }

    fn list_sequential_task_runs(
        &self,
        ctx: &RequestContext,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        self.list_sequential_task_runs_impl(ctx, mission_id, task_id)
    }

    fn get_sequential_task_run(
        &self,
        ctx: &RequestContext,
        exec_id: &SequentialExecId,
    ) -> AppResult<SequentialTaskRunRecord> {
        self.get_sequential_task_run_impl(ctx, exec_id)
    }

    fn run_agent_process(
        &self,
        ctx: &RequestContext,
        req: RunProcessRequest,
    ) -> AppResult<ProcessExecutionRecord> {
        self.run_agent_process_impl(ctx, req, Arc::new(AtomicBool::new(false)), None)
    }

    fn run_test_command(
        &self,
        ctx: &RequestContext,
        req: RunProcessRequest,
    ) -> AppResult<ProcessExecutionRecord> {
        self.run_test_command_impl(ctx, req, Arc::new(AtomicBool::new(false)), None)
    }

    fn list_process_executions(
        &self,
        ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        self.list_process_executions_impl(ctx, project_id, mission_id, task_id)
    }

    fn get_process_execution(
        &self,
        ctx: &RequestContext,
        proc_id: &ProcessExecutionId,
    ) -> AppResult<ProcessExecutionRecord> {
        self.get_process_execution_impl(ctx, proc_id)
    }

    fn git_inspect_repo(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<GitRepoInfo> {
        self.git_inspect_repo_impl(ctx, project_id)
    }

    fn git_status(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<GitStatusReport> {
        self.git_status_impl(ctx, project_id)
    }

    fn git_diff(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        staged: bool,
        files: Vec<String>,
    ) -> AppResult<GitDiffReport> {
        self.git_diff_impl(ctx, project_id, staged, files)
    }

    fn git_stage_files(
        &self,
        ctx: &RequestContext,
        req: GitStageFilesInput,
    ) -> AppResult<(GitStatusReport, GitDiffReport)> {
        self.git_stage_files_impl(ctx, req)
    }

    fn request_git_commit_approval(
        &self,
        ctx: &RequestContext,
        req: RequestGitCommitApprovalInput,
    ) -> AppResult<SourceApprovalRecord> {
        self.request_git_commit_approval_impl(ctx, req)
    }

    fn execute_approved_git_commit(
        &self,
        ctx: &RequestContext,
        req: ExecuteApprovedGitCommitInput,
    ) -> AppResult<GitCommitRecord> {
        self.execute_approved_git_commit_impl(ctx, req)
    }

    fn list_git_commits(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GitCommitRecord>> {
        self.list_git_commits_impl(ctx, project_id)
    }

    fn start_async_job(
        &self,
        ctx: &RequestContext,
        req: StartAsyncJobInput,
    ) -> AppResult<AsyncJobRecord> {
        self.start_async_job_impl(ctx, req)
    }

    fn get_async_job(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        self.get_async_job_impl(ctx, job_id)
    }

    fn list_async_jobs(
        &self,
        ctx: &RequestContext,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<AsyncJobRecord>> {
        self.list_async_jobs_impl(ctx, mission_id)
    }

    fn read_async_job_output(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobOutputView> {
        self.read_async_job_output_impl(ctx, job_id)
    }

    fn cancel_async_job(
        &self,
        ctx: &RequestContext,
        job_id: &AsyncJobId,
    ) -> AppResult<AsyncJobRecord> {
        self.cancel_async_job_impl(ctx, job_id)
    }
}
