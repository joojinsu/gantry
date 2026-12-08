pub mod commands;
pub mod daemon;
pub mod dto;
pub mod error;
pub mod graph_dto;
pub mod graph_service;
pub mod loop_dto;
pub mod loop_service;
pub mod mvp_dto;
pub mod ports;
pub mod sequential_service;
pub mod service;

pub use commands::{
    ActorRef, ApprovalCommand, DenyApprovalCommand, GrantApprovalCommand, RequestContext,
};
pub use daemon::{
    ClockPort, DaemonBootContext, DaemonConfig, DaemonControlHandle, DaemonMode, DaemonState,
    DaemonStatusSnapshot, DaemonTransportHook, NoopTransportHook, OsSingletonGuard,
    OsSingletonPort, OwnedDaemonSession, ProcessLiveness, ProfileIdentityRef, ShutdownMode,
    ShutdownOutcome, SingletonAcquireOutcome, SingletonCoordinator, StartupRecoveryCoordinator,
    StartupRecoveryReport, SystemClock,
};
pub use dto::{
    ApplyStatusSummary, ApprovalDecisionRecord, ApprovalRequestRecord, ArtifactCounts,
    AuditEventRecord, ChangeItemRecord, ChangePlanDiff, ChangePlanOperationInput,
    ChangeRequestDetail, ChangeRequestSummary, CreateChangeRequestInput,
    CreateRollbackRequestInput, FileDiffEntry, HarnessArtifactDetail, HarnessArtifactSummary,
    HarnessOverview, HarnessScanResult, HarnessSnapshotSummary, HarnessValidationResult,
    JournalEntryRecord, ProjectRecord, RecoveryCandidate, RecoveryInspection,
    RegisterProjectRequest, SetChangePlanInput, UpdateProjectMetadataRequest,
};
pub use error::{AppError, AppResult};
pub use gantry_graph::{
    AgentFinishReason, AgentMessage, AgentProviderPort, AgentProviderProfile, AgentRequest,
    AgentResponse, AgentUsage, CompileCatalog, CompiledGraphPlan, EvalContext, GraphBudget,
    GraphCompileResult, GraphDefinition, GraphEdgeSpec, GraphNodeSpec, GraphNodeType,
    GraphRunDescriptor, GraphRunUsage, GraphSerializationFormat, JoinPolicy, NodeConfig,
    NormalizedProviderError, PortSpec, ProposedToolCall, ProviderAvailability,
    ProviderCapabilities, ProviderKind, RetryPolicy, SimpleSchema, ToolAvailability,
    ToolDefinition, ToolError, ToolExecutorPort, ToolInvocationRequest, ToolInvocationResponse,
    ValueType,
};
pub use gantry_harness::{
    AuthoritativeHarnessValidator, ChangePlannerInput, ChangePlannerPort, ChangeRequestDescriptor,
    HarnessConfigFormat, PlannedFileOp, PlannedProposal,
};
pub use gantry_loop::{
    assess_retry_safety, build_and_validate_mission_plan, evaluate_task_attempt,
    DeterministicMissionPlanner, EvaluationDecision, EvaluationInput, FrozenMissionPlan,
    LoopValidatingRunner, LoopValidationInput, LoopValidationOutcome, MissionDescriptor,
    MissionExecutionPolicy, MissionPlannerPort, NodeSideEffectEvidence, PlannedTaskSpec,
    RetrySafetyAssessment, RetrySafetyDecision, RetrySafetyEvidence, ToolInvocationEvidence,
};
pub use graph_dto::{
    CheckpointRecord, EventEnvelope, EventPollResult, GraphDefinitionDetail,
    GraphDefinitionSummary, GraphNodeExecutionRecord, GraphRecoveryCandidate,
    GraphRecoveryInspection, GraphRunDetail, GraphRunSummary, GraphValidationResult,
    ProviderProfileRecord, ProviderValidationResult, RegisterProviderProfileInput,
    RegisterToolInput, ResumeGraphRunInput, SetToolAvailabilityInput, StartGraphRunInput,
    ToolInvocationRecord, ToolRecord, ToolValidationResult, ValidateGraphInput,
};
pub use loop_dto::{
    AdvanceMissionInput, BindTaskGraphInput, CreateMissionInput, CreateTaskInput,
    LoopEvaluationRecord, LoopStatusSummary, MissionDetail, MissionPlanValidationResult,
    MissionRecoveryCandidate, MissionRecoveryInspection, MissionSummary, ReorderTasksInput,
    RequestTaskRetryInput, RetrySafetyInspection, RunValidationReportRecord, TaskAttemptRecord,
    TaskRecord, UpdateMissionInput, UpdateTaskInput,
};
pub use mvp_dto::{
    ApproveSourceOperationInput, AsyncJobOutputView, AsyncJobRecord, DenySourceOperationInput,
    ExecuteApprovedGitCommitInput, GitCommitRecord, GitDiffReport, GitRepoInfo, GitStageFilesInput,
    GitStatusEntry, GitStatusReport, HarnessOnboardingReport, ProcessExecutionRecord,
    ProcessRunOutcome, ProcessRunSpec, ProjectExecutionConfig, RequestGitCommitApprovalInput,
    RunProcessRequest, SequentialTaskRunRecord, SourceApprovalRecord, StartAsyncJobInput,
    UpdateProjectExecutionConfigInput,
};
pub use ports::{
    AppliedMigrationInfo, ApplyFaultHook, ApplyFaultPoint, AsyncJobPatch, BindTaskGraphRow,
    CanonicalProjectRoot, CommitScanPayload, ExecutionLockInfo, FsApplyOperation,
    FsRollbackOperation, FsRollbackOutcome, GitPort, GraphFaultHook, GraphFaultPoint,
    GraphRunSnapshotRow, HarnessFsPort, IdempotencyCheckOutcome, MissionStatePatch,
    NewApprovalRequestRow, NewAsyncJobRow, NewAuditEventRow, NewChangeRequestRow,
    NewChangeValidationRow, NewCheckpointRow, NewEventStreamRow, NewGitCommitRow, NewGraphRunRow,
    NewLoopEvaluationRow, NewMissionRow, NewNodeApprovalRequestRow, NewNodeExecutionRow,
    NewProcessExecutionRow, NewProjectRow, NewRunValidationReportRow, NewSequentialTaskRunRow,
    NewSourceApprovalRow, NewTaskAttemptRow, NewTaskRow, NewToolInvocationRow, NoopFaultHook,
    NoopGraphFaultHook, PlatformInfo, ProcessExecutionPatch, ProcessExecutorPort,
    ProcessOutputCallback, RenewedLockInfo, ReplacePlanPayload, SequentialTaskRunPatch,
    StoragePort, StorageStatus, TaskAttemptPatch, TaskStatePatch, UpsertProjectExecutionConfigRow,
    VerifiedDeadOwnerProof, SINGLETON_LOCK_KEY, SINGLETON_RELEASED_OWNER_PREFIX,
};
#[cfg(feature = "test-fault-injection")]
pub use ports::{LoopFaultHook, LoopFaultPoint};
pub use service::{PlatformApi, PlatformApp, CANONICAL_TABLE_COUNT};
