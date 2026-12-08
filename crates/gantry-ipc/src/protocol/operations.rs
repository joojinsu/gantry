use serde::{Deserialize, Serialize};

use crate::client_error::{IpcClientError, IpcClientResult, IpcLocalErrorCode};
use crate::protocol::safe_error::IpcSafeErrorEnvelope;
use crate::protocol::version::ProtocolVersion;

/// Execution and admission class for each Unary v1 [`IpcOperation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcOperationClass {
    ControlPlane,
    ShortBoundedQuery,
    ShortBoundedMutation,
    HeavyBoundedQuery,
    HeavyBoundedMutation,
}

/// Complete 66-operation catalog for IPC Unary v1.0 (`3` control-plane + `63` `PlatformApi`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcOperation {
    // Control-plane (3)
    EnginePing,
    EngineStatus,
    EngineShutdown,

    // Short-Bounded Query (34)
    GetPlatformInfo,
    ListProjects,
    GetProject,
    GetHarnessOverview,
    ListHarnessArtifacts,
    GetHarnessArtifact,
    GetHarnessSnapshot,
    GetHarnessChangeRequest,
    ListHarnessChangeRequests,
    GetChangePlanDiff,
    GetChangeApplyStatus,
    InspectHarnessRecovery,
    ListAuditEvents,
    GetGraphDefinition,
    ValidateGraphDefinition,
    GetGraphRun,
    ListGraphRuns,
    InspectGraphRecovery,
    ListTools,
    GetTool,
    ValidateToolDefinition,
    ListProviderProfiles,
    GetProviderProfile,
    ValidateProviderProfile,
    PollEvents,
    ListMissions,
    GetMission,
    InspectMissionRecovery,
    ListTasks,
    GetTask,
    ListTaskAttempts,
    GetLoopStatus,
    ListLoopEvaluations,
    InspectRetrySafety,
    GetActiveProject,
    GetProjectExecutionConfig,
    ListSourceApprovals,
    GetSourceApproval,
    ListSequentialTaskRuns,
    GetSequentialTaskRun,
    ListProcessExecutions,
    GetProcessExecution,
    GitInspectRepo,
    GitStatus,
    GitDiff,
    ListGitCommits,
    GetAsyncJob,
    ListAsyncJobs,
    ReadAsyncJobOutput,

    // Short-Bounded Persistent-Idempotent Mutation (4)
    CreateMission,
    CreateTask,
    PauseMission,
    CancelMission,

    // Short-Bounded Non-Persistent-Idempotent Mutation (24)
    RegisterProject,
    UpdateProjectMetadata,
    ArchiveProject,
    ReactivateProject,
    CreateHarnessChangeRequest,
    GrantApproval,
    DenyApproval,
    CancelGraphRun,
    RegisterTool,
    SetToolAvailability,
    RegisterProviderProfile,
    UpdateMission,
    UpdateTask,
    ReorderTasks,
    BindTaskGraph,
    SelectActiveProject,
    UpdateProjectExecutionConfig,
    ApproveSourceOperation,
    DenySourceOperation,
    GitStageFiles,
    RequestGitCommitApproval,
    ExecuteApprovedGitCommit,
    StartAsyncJob,
    CancelAsyncJob,

    // Heavy-Bounded Query (2)
    GetStorageStatus,
    ListGraphDefinitions,

    // Heavy-Bounded Mutation (9)
    ScanProjectHarness,
    ValidateHarness,
    OnboardProjectHarness,
    ValidateHarnessChangeRequest,
    SetChangePlan,
    ApplyApprovedHarnessChange,
    CreateRollbackChangeRequest,
    RecoverHarnessChange,
    ValidateMissionPlan,
}

impl IpcOperation {
    pub const ALL: [Self; 91] = [
        // Control-plane (3)
        Self::EnginePing,
        Self::EngineStatus,
        Self::EngineShutdown,
        // Short-Bounded Query (34)
        Self::GetPlatformInfo,
        Self::ListProjects,
        Self::GetProject,
        Self::GetHarnessOverview,
        Self::ListHarnessArtifacts,
        Self::GetHarnessArtifact,
        Self::GetHarnessSnapshot,
        Self::GetHarnessChangeRequest,
        Self::ListHarnessChangeRequests,
        Self::GetChangePlanDiff,
        Self::GetChangeApplyStatus,
        Self::InspectHarnessRecovery,
        Self::ListAuditEvents,
        Self::GetGraphDefinition,
        Self::ValidateGraphDefinition,
        Self::GetGraphRun,
        Self::ListGraphRuns,
        Self::InspectGraphRecovery,
        Self::ListTools,
        Self::GetTool,
        Self::ValidateToolDefinition,
        Self::ListProviderProfiles,
        Self::GetProviderProfile,
        Self::ValidateProviderProfile,
        Self::PollEvents,
        Self::ListMissions,
        Self::GetMission,
        Self::InspectMissionRecovery,
        Self::ListTasks,
        Self::GetTask,
        Self::ListTaskAttempts,
        Self::GetLoopStatus,
        Self::ListLoopEvaluations,
        Self::InspectRetrySafety,
        Self::GetActiveProject,
        Self::GetProjectExecutionConfig,
        Self::ListSourceApprovals,
        Self::GetSourceApproval,
        Self::ListSequentialTaskRuns,
        Self::GetSequentialTaskRun,
        Self::ListProcessExecutions,
        Self::GetProcessExecution,
        Self::GitInspectRepo,
        Self::GitStatus,
        Self::GitDiff,
        Self::ListGitCommits,
        Self::GetAsyncJob,
        Self::ListAsyncJobs,
        Self::ReadAsyncJobOutput,
        // Short-Bounded Persistent-Idempotent Mutation (4)
        Self::CreateMission,
        Self::CreateTask,
        Self::PauseMission,
        Self::CancelMission,
        // Short-Bounded Non-Persistent-Idempotent Mutation (24)
        Self::RegisterProject,
        Self::UpdateProjectMetadata,
        Self::ArchiveProject,
        Self::ReactivateProject,
        Self::CreateHarnessChangeRequest,
        Self::GrantApproval,
        Self::DenyApproval,
        Self::CancelGraphRun,
        Self::RegisterTool,
        Self::SetToolAvailability,
        Self::RegisterProviderProfile,
        Self::UpdateMission,
        Self::UpdateTask,
        Self::ReorderTasks,
        Self::BindTaskGraph,
        Self::SelectActiveProject,
        Self::UpdateProjectExecutionConfig,
        Self::ApproveSourceOperation,
        Self::DenySourceOperation,
        Self::GitStageFiles,
        Self::RequestGitCommitApproval,
        Self::ExecuteApprovedGitCommit,
        Self::StartAsyncJob,
        Self::CancelAsyncJob,
        // Heavy-Bounded Query (2)
        Self::GetStorageStatus,
        Self::ListGraphDefinitions,
        // Heavy-Bounded Mutation (9)
        Self::ScanProjectHarness,
        Self::ValidateHarness,
        Self::OnboardProjectHarness,
        Self::ValidateHarnessChangeRequest,
        Self::SetChangePlan,
        Self::ApplyApprovedHarnessChange,
        Self::CreateRollbackChangeRequest,
        Self::RecoverHarnessChange,
        Self::ValidateMissionPlan,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EnginePing => "engine_ping",
            Self::EngineStatus => "engine_status",
            Self::EngineShutdown => "engine_shutdown",
            Self::GetPlatformInfo => "get_platform_info",
            Self::ListProjects => "list_projects",
            Self::GetProject => "get_project",
            Self::GetHarnessOverview => "get_harness_overview",
            Self::ListHarnessArtifacts => "list_harness_artifacts",
            Self::GetHarnessArtifact => "get_harness_artifact",
            Self::GetHarnessSnapshot => "get_harness_snapshot",
            Self::GetHarnessChangeRequest => "get_harness_change_request",
            Self::ListHarnessChangeRequests => "list_harness_change_requests",
            Self::GetChangePlanDiff => "get_change_plan_diff",
            Self::GetChangeApplyStatus => "get_change_apply_status",
            Self::InspectHarnessRecovery => "inspect_harness_recovery",
            Self::ListAuditEvents => "list_audit_events",
            Self::GetGraphDefinition => "get_graph_definition",
            Self::ValidateGraphDefinition => "validate_graph_definition",
            Self::GetGraphRun => "get_graph_run",
            Self::ListGraphRuns => "list_graph_runs",
            Self::InspectGraphRecovery => "inspect_graph_recovery",
            Self::ListTools => "list_tools",
            Self::GetTool => "get_tool",
            Self::ValidateToolDefinition => "validate_tool_definition",
            Self::ListProviderProfiles => "list_provider_profiles",
            Self::GetProviderProfile => "get_provider_profile",
            Self::ValidateProviderProfile => "validate_provider_profile",
            Self::PollEvents => "poll_events",
            Self::ListMissions => "list_missions",
            Self::GetMission => "get_mission",
            Self::InspectMissionRecovery => "inspect_mission_recovery",
            Self::ListTasks => "list_tasks",
            Self::GetTask => "get_task",
            Self::ListTaskAttempts => "list_task_attempts",
            Self::GetLoopStatus => "get_loop_status",
            Self::ListLoopEvaluations => "list_loop_evaluations",
            Self::InspectRetrySafety => "inspect_retry_safety",
            Self::GetActiveProject => "get_active_project",
            Self::GetProjectExecutionConfig => "get_project_execution_config",
            Self::ListSourceApprovals => "list_source_approvals",
            Self::GetSourceApproval => "get_source_approval",
            Self::ListSequentialTaskRuns => "list_sequential_task_runs",
            Self::GetSequentialTaskRun => "get_sequential_task_run",
            Self::ListProcessExecutions => "list_process_executions",
            Self::GetProcessExecution => "get_process_execution",
            Self::GitInspectRepo => "git_inspect_repo",
            Self::GitStatus => "git_status",
            Self::GitDiff => "git_diff",
            Self::ListGitCommits => "list_git_commits",
            Self::GetAsyncJob => "get_async_job",
            Self::ListAsyncJobs => "list_async_jobs",
            Self::ReadAsyncJobOutput => "read_async_job_output",
            Self::CreateMission => "create_mission",
            Self::CreateTask => "create_task",
            Self::PauseMission => "pause_mission",
            Self::CancelMission => "cancel_mission",
            Self::RegisterProject => "register_project",
            Self::UpdateProjectMetadata => "update_project_metadata",
            Self::ArchiveProject => "archive_project",
            Self::ReactivateProject => "reactivate_project",
            Self::CreateHarnessChangeRequest => "create_harness_change_request",
            Self::GrantApproval => "grant_approval",
            Self::DenyApproval => "deny_approval",
            Self::CancelGraphRun => "cancel_graph_run",
            Self::RegisterTool => "register_tool",
            Self::SetToolAvailability => "set_tool_availability",
            Self::RegisterProviderProfile => "register_provider_profile",
            Self::UpdateMission => "update_mission",
            Self::UpdateTask => "update_task",
            Self::ReorderTasks => "reorder_tasks",
            Self::BindTaskGraph => "bind_task_graph",
            Self::SelectActiveProject => "select_active_project",
            Self::UpdateProjectExecutionConfig => "update_project_execution_config",
            Self::ApproveSourceOperation => "approve_source_operation",
            Self::DenySourceOperation => "deny_source_operation",
            Self::GitStageFiles => "git_stage_files",
            Self::RequestGitCommitApproval => "request_git_commit_approval",
            Self::ExecuteApprovedGitCommit => "execute_approved_git_commit",
            Self::StartAsyncJob => "start_async_job",
            Self::CancelAsyncJob => "cancel_async_job",
            Self::GetStorageStatus => "get_storage_status",
            Self::ListGraphDefinitions => "list_graph_definitions",
            Self::ScanProjectHarness => "scan_project_harness",
            Self::ValidateHarness => "validate_harness",
            Self::OnboardProjectHarness => "onboard_project_harness",
            Self::ValidateHarnessChangeRequest => "validate_harness_change_request",
            Self::SetChangePlan => "set_change_plan",
            Self::ApplyApprovedHarnessChange => "apply_approved_harness_change",
            Self::CreateRollbackChangeRequest => "create_rollback_change_request",
            Self::RecoverHarnessChange => "recover_harness_change",
            Self::ValidateMissionPlan => "validate_mission_plan",
        }
    }

    pub fn parse_wire_name(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.as_str() == raw)
    }

    pub const fn class(self) -> IpcOperationClass {
        match self {
            Self::EnginePing | Self::EngineStatus | Self::EngineShutdown => {
                IpcOperationClass::ControlPlane
            }
            Self::GetPlatformInfo
            | Self::ListProjects
            | Self::GetProject
            | Self::GetHarnessOverview
            | Self::ListHarnessArtifacts
            | Self::GetHarnessArtifact
            | Self::GetHarnessSnapshot
            | Self::GetHarnessChangeRequest
            | Self::ListHarnessChangeRequests
            | Self::GetChangePlanDiff
            | Self::GetChangeApplyStatus
            | Self::InspectHarnessRecovery
            | Self::ListAuditEvents
            | Self::GetGraphDefinition
            | Self::ValidateGraphDefinition
            | Self::GetGraphRun
            | Self::ListGraphRuns
            | Self::InspectGraphRecovery
            | Self::ListTools
            | Self::GetTool
            | Self::ValidateToolDefinition
            | Self::ListProviderProfiles
            | Self::GetProviderProfile
            | Self::ValidateProviderProfile
            | Self::PollEvents
            | Self::ListMissions
            | Self::GetMission
            | Self::InspectMissionRecovery
            | Self::ListTasks
            | Self::GetTask
            | Self::ListTaskAttempts
            | Self::GetLoopStatus
            | Self::ListLoopEvaluations
            | Self::InspectRetrySafety
            | Self::GetActiveProject
            | Self::GetProjectExecutionConfig
            | Self::ListSourceApprovals
            | Self::GetSourceApproval
            | Self::ListSequentialTaskRuns
            | Self::GetSequentialTaskRun
            | Self::ListProcessExecutions
            | Self::GetProcessExecution
            | Self::GitInspectRepo
            | Self::GitStatus
            | Self::GitDiff
            | Self::ListGitCommits
            | Self::GetAsyncJob
            | Self::ListAsyncJobs
            | Self::ReadAsyncJobOutput => IpcOperationClass::ShortBoundedQuery,
            Self::CreateMission
            | Self::CreateTask
            | Self::PauseMission
            | Self::CancelMission
            | Self::RegisterProject
            | Self::UpdateProjectMetadata
            | Self::ArchiveProject
            | Self::ReactivateProject
            | Self::CreateHarnessChangeRequest
            | Self::GrantApproval
            | Self::DenyApproval
            | Self::CancelGraphRun
            | Self::RegisterTool
            | Self::SetToolAvailability
            | Self::RegisterProviderProfile
            | Self::UpdateMission
            | Self::UpdateTask
            | Self::ReorderTasks
            | Self::BindTaskGraph
            | Self::SelectActiveProject
            | Self::UpdateProjectExecutionConfig
            | Self::ApproveSourceOperation
            | Self::DenySourceOperation
            | Self::GitStageFiles
            | Self::RequestGitCommitApproval
            | Self::ExecuteApprovedGitCommit
            | Self::StartAsyncJob
            | Self::CancelAsyncJob => IpcOperationClass::ShortBoundedMutation,
            Self::GetStorageStatus | Self::ListGraphDefinitions => {
                IpcOperationClass::HeavyBoundedQuery
            }
            Self::ScanProjectHarness
            | Self::ValidateHarness
            | Self::OnboardProjectHarness
            | Self::ValidateHarnessChangeRequest
            | Self::SetChangePlan
            | Self::ApplyApprovedHarnessChange
            | Self::CreateRollbackChangeRequest
            | Self::RecoverHarnessChange
            | Self::ValidateMissionPlan => IpcOperationClass::HeavyBoundedMutation,
        }
    }

    pub const fn is_control_plane(self) -> bool {
        matches!(self.class(), IpcOperationClass::ControlPlane)
    }

    pub const fn is_platform_api(self) -> bool {
        !self.is_control_plane()
    }

    pub const fn is_query(self) -> bool {
        matches!(
            self,
            Self::EnginePing
                | Self::EngineStatus
                | Self::GetPlatformInfo
                | Self::ListProjects
                | Self::GetProject
                | Self::GetHarnessOverview
                | Self::ListHarnessArtifacts
                | Self::GetHarnessArtifact
                | Self::GetHarnessSnapshot
                | Self::GetHarnessChangeRequest
                | Self::ListHarnessChangeRequests
                | Self::GetChangePlanDiff
                | Self::GetChangeApplyStatus
                | Self::InspectHarnessRecovery
                | Self::ListAuditEvents
                | Self::GetGraphDefinition
                | Self::ValidateGraphDefinition
                | Self::GetGraphRun
                | Self::ListGraphRuns
                | Self::InspectGraphRecovery
                | Self::ListTools
                | Self::GetTool
                | Self::ValidateToolDefinition
                | Self::ListProviderProfiles
                | Self::GetProviderProfile
                | Self::ValidateProviderProfile
                | Self::PollEvents
                | Self::ListMissions
                | Self::GetMission
                | Self::InspectMissionRecovery
                | Self::ListTasks
                | Self::GetTask
                | Self::ListTaskAttempts
                | Self::GetLoopStatus
                | Self::ListLoopEvaluations
                | Self::InspectRetrySafety
                | Self::GetActiveProject
                | Self::GetProjectExecutionConfig
                | Self::ListSourceApprovals
                | Self::GetSourceApproval
                | Self::ListSequentialTaskRuns
                | Self::GetSequentialTaskRun
                | Self::ListProcessExecutions
                | Self::GetProcessExecution
                | Self::GitInspectRepo
                | Self::GitStatus
                | Self::GitDiff
                | Self::ListGitCommits
                | Self::GetAsyncJob
                | Self::ListAsyncJobs
                | Self::ReadAsyncJobOutput
                | Self::GetStorageStatus
                | Self::ListGraphDefinitions
        )
    }

    pub const fn is_mutation(self) -> bool {
        !self.is_query()
    }

    /// Only the 4 persistent-idempotent Unary v1 mutations backed by `execute_idempotent`
    /// (`idempotency_keys` table) permit safe retry after dispatch when an `idempotency_key`
    /// is supplied.
    pub const fn supports_persistent_idempotency(self) -> bool {
        matches!(
            self,
            Self::CreateMission | Self::CreateTask | Self::PauseMission | Self::CancelMission
        )
    }

    pub const fn requires_heavy_admission(self) -> bool {
        matches!(
            self.class(),
            IpcOperationClass::HeavyBoundedQuery | IpcOperationClass::HeavyBoundedMutation
        )
    }
}

/// Closed 8-operation set excluded from Unary v1 and reserved for B-2.2d `async_jobs_v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcludedAsyncJobOperation {
    StartGraphRun,
    ResumeGraphRun,
    RecoverGraphRun,
    StartMission,
    AdvanceMission,
    ResumeMission,
    RecoverMission,
    RequestTaskRetry,
}

impl ExcludedAsyncJobOperation {
    pub const ALL: [Self; 8] = [
        Self::StartGraphRun,
        Self::ResumeGraphRun,
        Self::RecoverGraphRun,
        Self::StartMission,
        Self::AdvanceMission,
        Self::ResumeMission,
        Self::RecoverMission,
        Self::RequestTaskRetry,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StartGraphRun => "start_graph_run",
            Self::ResumeGraphRun => "resume_graph_run",
            Self::RecoverGraphRun => "recover_graph_run",
            Self::StartMission => "start_mission",
            Self::AdvanceMission => "advance_mission",
            Self::ResumeMission => "resume_mission",
            Self::RecoverMission => "recover_mission",
            Self::RequestTaskRetry => "request_task_retry",
        }
    }

    pub fn parse_wire_name(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.as_str() == raw)
    }

    /// Fail-closed v1.0 wire rejection for job-required operations.
    pub fn rejection_envelope(self) -> IpcSafeErrorEnvelope {
        IpcSafeErrorEnvelope::async_job_api_required()
    }
}

/// Event Push operations deferred to B-2.3b (`event_push_v1`), outside Unary v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeferredEventPushOperation {
    SubscribeEvents,
    UnsubscribeEvents,
}

impl DeferredEventPushOperation {
    pub const ALL: [Self; 2] = [Self::SubscribeEvents, Self::UnsubscribeEvents];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SubscribeEvents => "subscribe_events",
            Self::UnsubscribeEvents => "unsubscribe_events",
        }
    }

    pub fn parse_wire_name(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.as_str() == raw)
    }
}

/// Exhaustive v1.0 classification of all 71 `PlatformApi` operations (`63` Unary + `8` Job-Required).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformApiDisposition {
    UnaryV1(IpcOperation),
    AsyncJobApiRequired(ExcludedAsyncJobOperation),
}

pub fn classify_platform_api_operation(name: &str) -> Option<PlatformApiDisposition> {
    if let Some(op) = IpcOperation::parse_wire_name(name) {
        if op.is_platform_api() {
            return Some(PlatformApiDisposition::UnaryV1(op));
        }
        return None;
    }
    ExcludedAsyncJobOperation::parse_wire_name(name)
        .map(PlatformApiDisposition::AsyncJobApiRequired)
}

/// Bounded IPC caller context permitted over local Named Pipe (never allows `SystemRecovery`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcActorContext {
    CliUser,
    GuiUser,
}

/// Unary v1.0 wire request envelope grounded in ADR-0008 §4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcRequestEnvelope {
    pub protocol_version: ProtocolVersion,
    pub request_id: String,
    pub correlation_id: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub actor: IpcActorContext,
    pub operation: IpcOperation,
    pub payload: serde_json::Value,
}

/// Pre-parse Unary v1.0 wire request envelope holding `operation` as a raw `String` so the
/// server dispatcher can map excluded `JOB_REQUIRED` ops -> `IpcAsyncJobApiRequired` and
/// deferred event-push ops -> `IpcUnsupportedCapability` instead of serde parse failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcWireRequestEnvelope {
    pub protocol_version: ProtocolVersion,
    pub request_id: String,
    pub correlation_id: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub actor: IpcActorContext,
    pub operation: String,
    pub payload: serde_json::Value,
}

/// Hard wire size limit for internal `IpcShutdownAckReceipt` transport-control frames (1,024 B).
pub const MAX_SHUTDOWN_ACK_RECEIPT_BYTES: usize = 1_024;

/// Discriminator tag for internal [`IpcShutdownAckReceipt`] control frames (not an `IpcOperation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShutdownAckReceiptKind {
    #[serde(rename = "shutdown_ack_receipt")]
    ShutdownAckReceipt,
}

/// Internal post-ACK transport-control receipt sent best-effort by `LocalIpcClient` after reading
/// and validating `EngineShutdownAck`. Not part of `IpcOperation` or `PlatformApi`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcShutdownAckReceipt {
    pub control_kind: ShutdownAckReceiptKind,
    pub protocol_version: ProtocolVersion,
    pub request_id: String,
    pub correlation_id: String,
}

impl IpcShutdownAckReceipt {
    pub fn validate_against(
        &self,
        expected_version: ProtocolVersion,
        expected_request_id: &str,
        expected_correlation_id: &str,
    ) -> bool {
        self.control_kind == ShutdownAckReceiptKind::ShutdownAckReceipt
            && self.protocol_version == expected_version
            && self.request_id == expected_request_id
            && self.correlation_id == expected_correlation_id
    }
}

/// Unary v1.0 wire response envelope carrying either payload or [`IpcSafeErrorEnvelope`].
///
/// Raw `gantry_app::AppError` is never serialized onto this envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcResponseEnvelope {
    pub request_id: String,
    pub correlation_id: String,
    pub ok: bool,
    pub payload: Option<serde_json::Value>,
    pub error: Option<IpcSafeErrorEnvelope>,
}

impl IpcResponseEnvelope {
    pub fn ok(
        request_id: impl Into<String>,
        correlation_id: impl Into<String>,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            correlation_id: correlation_id.into(),
            ok: true,
            payload: Some(payload),
            error: None,
        }
    }

    pub fn err(
        request_id: impl Into<String>,
        correlation_id: impl Into<String>,
        error: IpcSafeErrorEnvelope,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            correlation_id: correlation_id.into(),
            ok: false,
            payload: None,
            error: Some(error),
        }
    }

    /// `AUD-S1B-03` mandatory response-envelope invariant validator invoked at client decode
    /// strictly before application/caller consumption.
    pub fn validate_and_into_result(
        self,
        expected_request_id: &str,
        expected_correlation_id: &str,
    ) -> IpcClientResult<serde_json::Value> {
        if self.request_id != expected_request_id || self.correlation_id != expected_correlation_id
        {
            return Err(IpcClientError::ProtocolViolation {
                code: IpcLocalErrorCode::FrameDecodingInvalid,
                after_dispatch: true,
            });
        }
        match (self.ok, self.payload, self.error) {
            (true, Some(payload), None) => Ok(payload),
            (false, None, Some(err)) => Err(IpcClientError::Remote(err)),
            _ => Err(IpcClientError::ProtocolViolation {
                code: IpcLocalErrorCode::FrameDecodingInvalid,
                after_dispatch: true,
            }),
        }
    }
}

/// Wire shutdown mode for `IpcOperation::EngineShutdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum IpcShutdownMode {
    RefuseIfBusy,
    Drain { timeout_secs: u64 },
}

/// Minimum control-plane response DTO for `IpcOperation::EnginePing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnginePingResponse {
    pub instance_id: String,
    pub daemon_state: crate::protocol::handshake::IpcDaemonState,
    pub uptime_ms: u64,
}

/// Minimum control-plane response DTO for `IpcOperation::EngineStatus`.
///
/// Explicitly distinct from `get_storage_status` and must never invoke `PRAGMA quick_check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineStatusSnapshot {
    pub instance_id: String,
    pub profile_hash: String,
    pub daemon_state: crate::protocol::handshake::IpcDaemonState,
    pub shutdown_phase: String,
    pub pid: u32,
    pub singleton_fencing_token: i64,
    pub latest_event_seq: i64,
    pub active_heavy_ops: usize,
}

/// Minimum control-plane response DTO for `IpcOperation::EngineShutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineShutdownAck {
    pub accepted: bool,
    pub shutdown_phase: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_error::IpcDispatchPhase;
    use crate::protocol::safe_error::{IpcErrorCategory, IpcErrorCode};
    use crate::protocol::version::CURRENT_PROTOCOL_VERSION;

    #[test]
    fn aud_s1b_03_rejects_all_contradictory_shapes_and_id_mismatches() {
        let safe_err = IpcSafeErrorEnvelope::from_fixed(
            IpcErrorCategory::Domain,
            IpcErrorCode::DomainError,
            false,
            false,
            None,
        );

        let invalid_cases = [
            IpcResponseEnvelope {
                request_id: "req-1".into(),
                correlation_id: "cor-1".into(),
                ok: true,
                payload: None,
                error: None,
            },
            IpcResponseEnvelope {
                request_id: "req-1".into(),
                correlation_id: "cor-1".into(),
                ok: true,
                payload: None,
                error: Some(safe_err.clone()),
            },
            IpcResponseEnvelope {
                request_id: "req-1".into(),
                correlation_id: "cor-1".into(),
                ok: true,
                payload: Some(serde_json::json!({"ok": true})),
                error: Some(safe_err.clone()),
            },
            IpcResponseEnvelope {
                request_id: "req-1".into(),
                correlation_id: "cor-1".into(),
                ok: false,
                payload: Some(serde_json::json!({"x": 1})),
                error: None,
            },
            IpcResponseEnvelope {
                request_id: "req-1".into(),
                correlation_id: "cor-1".into(),
                ok: false,
                payload: Some(serde_json::json!({"x": 1})),
                error: Some(safe_err.clone()),
            },
            IpcResponseEnvelope {
                request_id: "req-1".into(),
                correlation_id: "cor-1".into(),
                ok: false,
                payload: None,
                error: None,
            },
            // Mismatched IDs on valid shapes also fail closed
            IpcResponseEnvelope::ok("req-wrong", "cor-1", serde_json::json!({})),
            IpcResponseEnvelope::err("req-1", "cor-wrong", safe_err),
        ];

        for bad in invalid_cases {
            let err = bad
                .validate_and_into_result("req-1", "cor-1")
                .expect_err("invalid envelope must fail closed");
            assert_eq!(err.phase(), IpcDispatchPhase::DispatchedOutcomeUnknown);
            assert!(!err.retryable());
            assert!(err.outcome_unknown());
            assert!(matches!(
                err,
                IpcClientError::ProtocolViolation {
                    code: IpcLocalErrorCode::FrameDecodingInvalid,
                    after_dispatch: true
                }
            ));
        }

        let valid_ok = IpcResponseEnvelope::ok("req-1", "cor-1", serde_json::json!({"v": 42}))
            .validate_and_into_result("req-1", "cor-1")
            .expect("valid ok");
        assert_eq!(valid_ok["v"], 42);
    }

    #[test]
    fn shutdown_ack_receipt_contract_and_deny_unknown_fields() {
        let receipt = IpcShutdownAckReceipt {
            control_kind: ShutdownAckReceiptKind::ShutdownAckReceipt,
            protocol_version: CURRENT_PROTOCOL_VERSION,
            request_id: "req-9".into(),
            correlation_id: "cor-9".into(),
        };
        assert!(receipt.validate_against(CURRENT_PROTOCOL_VERSION, "req-9", "cor-9"));
        assert!(!receipt.validate_against(ProtocolVersion::new(2, 0), "req-9", "cor-9"));
        assert!(!receipt.validate_against(CURRENT_PROTOCOL_VERSION, "req-x", "cor-9"));
        assert!(!receipt.validate_against(CURRENT_PROTOCOL_VERSION, "req-9", "cor-x"));

        let json = serde_json::to_string(&receipt).expect("serialize receipt");
        assert!(json.len() <= MAX_SHUTDOWN_ACK_RECEIPT_BYTES);
        assert!(serde_json::from_str::<IpcShutdownAckReceipt>(&json).is_ok());
        assert!(IpcOperation::parse_wire_name("shutdown_ack_receipt").is_none());
        assert_eq!(IpcOperation::ALL.len(), 91);

        let extra = format!(
            r#"{{"control_kind":"shutdown_ack_receipt","protocol_version":{},"request_id":"req-9","correlation_id":"cor-9","extra":1}}"#,
            serde_json::to_string(&CURRENT_PROTOCOL_VERSION).unwrap()
        );
        assert!(serde_json::from_str::<IpcShutdownAckReceipt>(&extra).is_err());
    }
}
