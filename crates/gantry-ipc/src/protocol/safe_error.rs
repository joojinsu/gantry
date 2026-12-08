use std::collections::HashSet;

use gantry_app::AppError;
use serde::{Deserialize, Serialize};

/// Maximum UTF-8 byte length permitted in wire error summaries.
pub const MAX_SAFE_ERROR_SUMMARY_BYTES: usize = 256;

/// Maximum validation diagnostics emitted in a single wire error detail payload.
pub const MAX_SAFE_VALIDATION_DIAGNOSTICS: usize = 32;

/// Maximum 1-based line or column position preserved in wire validation diagnostics.
pub const MAX_SAFE_DIAGNOSTIC_POSITION: usize = 1_000_000;

/// Closed 13-variant category taxonomy for IPC wire errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcErrorCategory {
    Domain,
    ValidationFailed,
    PolicyViolation,
    ApprovalError,
    Conflict,
    Storage,
    Filesystem,
    Configuration,
    NotFound,
    Protocol,
    Security,
    Admission,
    UnsupportedOperation,
}

/// Closed allowlisted error codes permitted in `IpcSafeErrorEnvelope`.
///
/// Arbitrary dynamic strings, paths, SQL text, or raw error messages never pass through here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IpcErrorCode {
    // IPC protocol, security, admission, and capability boundary
    IpcMalformedFrame,
    IpcFrameTooLarge,
    IpcProtocolVersionMismatch,
    IpcUnsupportedCapability,
    IpcAuthenticationFailed,
    IpcPeerIdentityMismatch,
    IpcProfileMismatch,
    IpcServerBusy,
    IpcHeavyOpBusy,
    IpcEngineDraining,
    IpcEngineShuttingDown,
    IpcAsyncJobApiRequired,
    IpcNotDispatched,

    // General App / Domain / Validation / Approval / Config / NotFound
    DomainError,
    ValidationFailed,
    ApprovalError,
    ConfigurationError,
    EntityNotFound,
    UnspecifiedDomain,
    UnspecifiedNotFound,

    // Storage
    StorageCorruptOrUnavailable,
    UnsupportedSchemaVersion,
    JournalIntegrityViolation,
    StorageTransientBusy,
    UnspecifiedStorage,

    // Filesystem
    FilesystemReadFailed,
    FilesystemWriteFailed,
    FilesystemApplyUncertain,
    FilesystemRollbackFailed,
    UnspecifiedFilesystem,

    // PolicyViolation allowlist
    ArtifactSizeLimit,
    ExplicitGateRequired,
    ForbiddenPath,
    GitAbsolutePathForbidden,
    GitExplicitPathRequired,
    GitInternalPathForbidden,
    GitPathEscapeForbidden,
    GitPushDisabled,
    GitRootEscapeForbidden,
    GitRootSymlinkForbidden,
    GitStageForbiddenPath,
    GitSymlinkEscapeForbidden,
    GraphPathScope,
    InternalStorageBoundary,
    InvalidRootPath,
    NotGitRepository,
    NoUnsafeFs,
    OsMutexAccessDenied,
    PathTraversal,
    PolicyForbidden,
    PreApplyPolicyCheck,
    ProcessCwdSymlinkForbidden,
    ProjectArchived,
    ProjectNotOnboarded,
    ProjectRootUnavailable,
    RetryNotSafeOrBudgetExhausted,
    RootSymlinkForbidden,
    ScanArtifactLimit,
    ScanDepthExceeded,
    ScanEntryLimit,
    SelfOrSystemApprovalForbidden,
    SnapshotProjectMismatch,
    SymlinkReparseEscape,
    UncRootForbidden,
    UnspecifiedPolicyViolation,

    // Conflict allowlist
    ActiveAttemptAlreadyExists,
    ActiveAttemptExists,
    AgentAlreadyActive,
    ApplyAlreadyStarted,
    ApprovalDigestMismatch,
    ApprovalDriftDetected,
    ApprovalHashMismatch,
    ApprovalNotPending,
    ApprovalPreImageMismatch,
    SourceApprovalNotPending,
    StagedDiffDriftDetected,
    StagedFilesDriftDetected,
    StagedFilesMismatch,
    BackupSourceMissing,
    ChangeNotPendingApproval,
    CreateTargetExists,
    DeleteTargetAbsent,
    DuplicateProjectRoot,
    DuplicateProviderProfile,
    DuplicateTaskSeqNo,
    DuplicateToolVersion,
    EngineBusyActiveWork,
    EngineDaemonActive,
    EngineDraining,
    GraphCancelIncomplete,
    IdempotencyInProgress,
    IdempotencyKeyReusedWithDifferentRequest,
    IdempotencyReplayUnavailable,
    InvalidChangeState,
    InvalidGantryEntry,
    LockConflict,
    LockExpired,
    LockLost,
    LockOwnershipUncertain,
    MalformedExecutionLock,
    MissingApprovalCheckpoint,
    MissionAlreadyStarted,
    MissionAlreadyTerminal,
    MissionNotActive,
    MissionNotStarted,
    MissionPlanFrozen,
    ModifyTargetAbsent,
    NeedsIntervention,
    NonSingletonLockUnexpired,
    OrphanGraphCancelIncomplete,
    OsLockfileFailed,
    OsMutexCreateFailed,
    OsMutexObjectConflict,
    OsMutexUnexpectedWait,
    OsMutexWaitFailed,
    PipeEndpointConflict,
    RollbackBackupCorrupt,
    RollbackBackupMissing,
    RollbackSourceNotApplied,
    RollbackTargetDiverged,
    RunAlreadyTerminal,
    RunNotResumable,
    SingletonAlreadyHeld,
    SingletonLockProtected,
    SingletonOwnerAlive,
    SqliteConstraint,
    StaleCreateConflict,
    StaleFencingToken,
    StaleHashConflict,
    StalePlanApproval,
    StaleSingletonFencing,
    TaskOrMissionTerminal,
    VersionConflict,
    UnspecifiedConflict,
}

impl IpcErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IpcMalformedFrame => "IPC_MALFORMED_FRAME",
            Self::IpcFrameTooLarge => "IPC_FRAME_TOO_LARGE",
            Self::IpcProtocolVersionMismatch => "IPC_PROTOCOL_VERSION_MISMATCH",
            Self::IpcUnsupportedCapability => "IPC_UNSUPPORTED_CAPABILITY",
            Self::IpcAuthenticationFailed => "IPC_AUTHENTICATION_FAILED",
            Self::IpcPeerIdentityMismatch => "IPC_PEER_IDENTITY_MISMATCH",
            Self::IpcProfileMismatch => "IPC_PROFILE_MISMATCH",
            Self::IpcServerBusy => "IPC_SERVER_BUSY",
            Self::IpcHeavyOpBusy => "IPC_HEAVY_OP_BUSY",
            Self::IpcEngineDraining => "IPC_ENGINE_DRAINING",
            Self::IpcEngineShuttingDown => "IPC_ENGINE_SHUTTING_DOWN",
            Self::IpcAsyncJobApiRequired => "IPC_ASYNC_JOB_API_REQUIRED",
            Self::IpcNotDispatched => "IPC_NOT_DISPATCHED",
            Self::DomainError => "DOMAIN_ERROR",
            Self::ValidationFailed => "VALIDATION_FAILED",
            Self::ApprovalError => "APPROVAL_ERROR",
            Self::ConfigurationError => "CONFIGURATION_ERROR",
            Self::EntityNotFound => "ENTITY_NOT_FOUND",
            Self::UnspecifiedDomain => "UNSPECIFIED_DOMAIN",
            Self::UnspecifiedNotFound => "UNSPECIFIED_NOT_FOUND",
            Self::StorageCorruptOrUnavailable => "STORAGE_CORRUPT_OR_UNAVAILABLE",
            Self::UnsupportedSchemaVersion => "UNSUPPORTED_SCHEMA_VERSION",
            Self::JournalIntegrityViolation => "JOURNAL_INTEGRITY_VIOLATION",
            Self::StorageTransientBusy => "STORAGE_TRANSIENT_BUSY",
            Self::UnspecifiedStorage => "UNSPECIFIED_STORAGE",
            Self::FilesystemReadFailed => "FILESYSTEM_READ_FAILED",
            Self::FilesystemWriteFailed => "FILESYSTEM_WRITE_FAILED",
            Self::FilesystemApplyUncertain => "FILESYSTEM_APPLY_UNCERTAIN",
            Self::FilesystemRollbackFailed => "FILESYSTEM_ROLLBACK_FAILED",
            Self::UnspecifiedFilesystem => "UNSPECIFIED_FILESYSTEM",
            Self::ArtifactSizeLimit => "ARTIFACT_SIZE_LIMIT",
            Self::ExplicitGateRequired => "EXPLICIT_GATE_REQUIRED",
            Self::ForbiddenPath => "FORBIDDEN_PATH",
            Self::GitAbsolutePathForbidden => "GIT_ABSOLUTE_PATH_FORBIDDEN",
            Self::GitExplicitPathRequired => "GIT_EXPLICIT_PATH_REQUIRED",
            Self::GitInternalPathForbidden => "GIT_INTERNAL_PATH_FORBIDDEN",
            Self::GitPathEscapeForbidden => "GIT_PATH_ESCAPE_FORBIDDEN",
            Self::GitPushDisabled => "GIT_PUSH_DISABLED",
            Self::GitRootEscapeForbidden => "GIT_ROOT_ESCAPE_FORBIDDEN",
            Self::GitRootSymlinkForbidden => "GIT_ROOT_SYMLINK_FORBIDDEN",
            Self::GitStageForbiddenPath => "GIT_STAGE_FORBIDDEN_PATH",
            Self::GitSymlinkEscapeForbidden => "GIT_SYMLINK_ESCAPE_FORBIDDEN",
            Self::GraphPathScope => "GRAPH_PATH_SCOPE",
            Self::InternalStorageBoundary => "INTERNAL_STORAGE_BOUNDARY",
            Self::InvalidRootPath => "INVALID_ROOT_PATH",
            Self::NotGitRepository => "NOT_GIT_REPOSITORY",
            Self::NoUnsafeFs => "NO_UNSAFE_FS",
            Self::OsMutexAccessDenied => "OS_MUTEX_ACCESS_DENIED",
            Self::PathTraversal => "PATH_TRAVERSAL",
            Self::PolicyForbidden => "POLICY_FORBIDDEN",
            Self::PreApplyPolicyCheck => "PRE_APPLY_POLICY_CHECK",
            Self::ProcessCwdSymlinkForbidden => "PROCESS_CWD_SYMLINK_FORBIDDEN",
            Self::ProjectArchived => "PROJECT_ARCHIVED",
            Self::ProjectNotOnboarded => "PROJECT_NOT_ONBOARDED",
            Self::ProjectRootUnavailable => "PROJECT_ROOT_UNAVAILABLE",
            Self::RetryNotSafeOrBudgetExhausted => "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED",
            Self::RootSymlinkForbidden => "ROOT_SYMLINK_FORBIDDEN",
            Self::ScanArtifactLimit => "SCAN_ARTIFACT_LIMIT",
            Self::ScanDepthExceeded => "SCAN_DEPTH_EXCEEDED",
            Self::ScanEntryLimit => "SCAN_ENTRY_LIMIT",
            Self::SelfOrSystemApprovalForbidden => "SELF_OR_SYSTEM_APPROVAL_FORBIDDEN",
            Self::SnapshotProjectMismatch => "SNAPSHOT_PROJECT_MISMATCH",
            Self::SymlinkReparseEscape => "SYMLINK_REPARSE_ESCAPE",
            Self::UncRootForbidden => "UNC_ROOT_FORBIDDEN",
            Self::UnspecifiedPolicyViolation => "UNSPECIFIED_POLICY_VIOLATION",
            Self::ActiveAttemptAlreadyExists => "ACTIVE_ATTEMPT_ALREADY_EXISTS",
            Self::ActiveAttemptExists => "ACTIVE_ATTEMPT_EXISTS",
            Self::AgentAlreadyActive => "AGENT_ALREADY_ACTIVE",
            Self::ApplyAlreadyStarted => "APPLY_ALREADY_STARTED",
            Self::ApprovalDigestMismatch => "APPROVAL_DIGEST_MISMATCH",
            Self::ApprovalDriftDetected => "APPROVAL_DRIFT_DETECTED",
            Self::ApprovalHashMismatch => "APPROVAL_HASH_MISMATCH",
            Self::ApprovalNotPending => "APPROVAL_NOT_PENDING",
            Self::ApprovalPreImageMismatch => "APPROVAL_PRE_IMAGE_MISMATCH",
            Self::SourceApprovalNotPending => "SOURCE_APPROVAL_NOT_PENDING",
            Self::StagedDiffDriftDetected => "STAGED_DIFF_DRIFT_DETECTED",
            Self::StagedFilesDriftDetected => "STAGED_FILES_DRIFT_DETECTED",
            Self::StagedFilesMismatch => "STAGED_FILES_MISMATCH",
            Self::BackupSourceMissing => "BACKUP_SOURCE_MISSING",
            Self::ChangeNotPendingApproval => "CHANGE_NOT_PENDING_APPROVAL",
            Self::CreateTargetExists => "CREATE_TARGET_EXISTS",
            Self::DeleteTargetAbsent => "DELETE_TARGET_ABSENT",
            Self::DuplicateProjectRoot => "DUPLICATE_PROJECT_ROOT",
            Self::DuplicateProviderProfile => "DUPLICATE_PROVIDER_PROFILE",
            Self::DuplicateTaskSeqNo => "DUPLICATE_TASK_SEQ_NO",
            Self::DuplicateToolVersion => "DUPLICATE_TOOL_VERSION",
            Self::EngineBusyActiveWork => "ENGINE_BUSY_ACTIVE_WORK",
            Self::EngineDaemonActive => "ENGINE_DAEMON_ACTIVE",
            Self::EngineDraining => "ENGINE_DRAINING",
            Self::GraphCancelIncomplete => "GRAPH_CANCEL_INCOMPLETE",
            Self::IdempotencyInProgress => "IDEMPOTENCY_IN_PROGRESS",
            Self::IdempotencyKeyReusedWithDifferentRequest => {
                "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"
            }
            Self::IdempotencyReplayUnavailable => "IDEMPOTENCY_REPLAY_UNAVAILABLE",
            Self::InvalidChangeState => "INVALID_CHANGE_STATE",
            Self::InvalidGantryEntry => "INVALID_GANTRY_ENTRY",
            Self::LockConflict => "LOCK_CONFLICT",
            Self::LockExpired => "LOCK_EXPIRED",
            Self::LockLost => "LOCK_LOST",
            Self::LockOwnershipUncertain => "LOCK_OWNERSHIP_UNCERTAIN",
            Self::MalformedExecutionLock => "MALFORMED_EXECUTION_LOCK",
            Self::MissingApprovalCheckpoint => "MISSING_APPROVAL_CHECKPOINT",
            Self::MissionAlreadyStarted => "MISSION_ALREADY_STARTED",
            Self::MissionAlreadyTerminal => "MISSION_ALREADY_TERMINAL",
            Self::MissionNotActive => "MISSION_NOT_ACTIVE",
            Self::MissionNotStarted => "MISSION_NOT_STARTED",
            Self::MissionPlanFrozen => "MISSION_PLAN_FROZEN",
            Self::ModifyTargetAbsent => "MODIFY_TARGET_ABSENT",
            Self::NeedsIntervention => "NEEDS_INTERVENTION",
            Self::NonSingletonLockUnexpired => "NON_SINGLETON_LOCK_UNEXPIRED",
            Self::OrphanGraphCancelIncomplete => "ORPHAN_GRAPH_CANCEL_INCOMPLETE",
            Self::OsLockfileFailed => "OS_LOCKFILE_FAILED",
            Self::OsMutexCreateFailed => "OS_MUTEX_CREATE_FAILED",
            Self::OsMutexObjectConflict => "OS_MUTEX_OBJECT_CONFLICT",
            Self::OsMutexUnexpectedWait => "OS_MUTEX_UNEXPECTED_WAIT",
            Self::OsMutexWaitFailed => "OS_MUTEX_WAIT_FAILED",
            Self::PipeEndpointConflict => "PIPE_ENDPOINT_CONFLICT",
            Self::RollbackBackupCorrupt => "ROLLBACK_BACKUP_CORRUPT",
            Self::RollbackBackupMissing => "ROLLBACK_BACKUP_MISSING",
            Self::RollbackSourceNotApplied => "ROLLBACK_SOURCE_NOT_APPLIED",
            Self::RollbackTargetDiverged => "ROLLBACK_TARGET_DIVERGED",
            Self::RunAlreadyTerminal => "RUN_ALREADY_TERMINAL",
            Self::RunNotResumable => "RUN_NOT_RESUMABLE",
            Self::SingletonAlreadyHeld => "SINGLETON_ALREADY_HELD",
            Self::SingletonLockProtected => "SINGLETON_LOCK_PROTECTED",
            Self::SingletonOwnerAlive => "SINGLETON_OWNER_ALIVE",
            Self::SqliteConstraint => "SQLITE_CONSTRAINT",
            Self::StaleCreateConflict => "STALE_CREATE_CONFLICT",
            Self::StaleFencingToken => "STALE_FENCING_TOKEN",
            Self::StaleHashConflict => "STALE_HASH_CONFLICT",
            Self::StalePlanApproval => "STALE_PLAN_APPROVAL",
            Self::StaleSingletonFencing => "STALE_SINGLETON_FENCING",
            Self::TaskOrMissionTerminal => "TASK_OR_MISSION_TERMINAL",
            Self::VersionConflict => "VERSION_CONFLICT",
            Self::UnspecifiedConflict => "UNSPECIFIED_CONFLICT",
        }
    }
}

/// Closed entity kinds recognized in `IpcSafeErrorDetails::OpaqueEntityRef`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcSafeEntityKind {
    // UUID-backed entities (typed opaque_id allowed when strict 40-char UUIDv4 parser passes)
    Project,
    HarnessSnapshot,
    ChangeRequest,
    ApprovalRequest,
    Mission,
    Task,
    GraphRun,
    SequentialTaskRun,
    ProcessExecution,
    AsyncJob,
    GitCommitRecord,
    SourceApproval,

    // Path / user-defined / unknown entities (opaque_id MUST always be suppressed)
    GraphDefinition,
    HarnessArtifact,
    HarnessFileOnDisk,
    Tool,
    ProviderProfile,
    Unknown,
}

impl IpcSafeEntityKind {
    pub const fn expected_uuid_prefix(self) -> Option<&'static str> {
        match self {
            Self::Project => Some("prj"),
            Self::HarnessSnapshot => Some("hsn"),
            Self::ChangeRequest => Some("chg"),
            Self::ApprovalRequest => Some("apr"),
            Self::Mission => Some("msn"),
            Self::Task => Some("tsk"),
            Self::GraphRun => Some("run"),
            Self::SequentialTaskRun => Some("seq"),
            Self::ProcessExecution => Some("prc"),
            Self::AsyncJob => Some("job"),
            Self::GitCommitRecord => Some("gcm"),
            Self::SourceApproval => Some("sap"),
            Self::GraphDefinition
            | Self::HarnessArtifact
            | Self::HarnessFileOnDisk
            | Self::Tool
            | Self::ProviderProfile
            | Self::Unknown => None,
        }
    }

    pub const fn as_display_name(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::HarnessSnapshot => "HarnessSnapshot",
            Self::ChangeRequest => "ChangeRequest",
            Self::ApprovalRequest => "ApprovalRequest",
            Self::Mission => "Mission",
            Self::Task => "Task",
            Self::GraphRun => "GraphRun",
            Self::SequentialTaskRun => "SequentialTaskRun",
            Self::ProcessExecution => "ProcessExecution",
            Self::AsyncJob => "AsyncJob",
            Self::GitCommitRecord => "GitCommitRecord",
            Self::SourceApproval => "SourceApproval",
            Self::GraphDefinition => "GraphDefinition",
            Self::HarnessArtifact => "HarnessArtifact",
            Self::HarnessFileOnDisk => "HarnessFileOnDisk",
            Self::Tool => "Tool",
            Self::ProviderProfile => "ProviderProfile",
            Self::Unknown => "Unknown",
        }
    }

    pub fn from_app_entity_name(raw: &str) -> Self {
        match raw {
            "Project" => Self::Project,
            "HarnessSnapshot" => Self::HarnessSnapshot,
            "ChangeRequest" => Self::ChangeRequest,
            "ApprovalRequest" => Self::ApprovalRequest,
            "Mission" => Self::Mission,
            "Task" => Self::Task,
            "GraphRun" => Self::GraphRun,
            "SequentialTaskRun" => Self::SequentialTaskRun,
            "ProcessExecution" => Self::ProcessExecution,
            "AsyncJob" => Self::AsyncJob,
            "GitCommitRecord" => Self::GitCommitRecord,
            "SourceApproval" => Self::SourceApproval,
            "GraphDefinition" => Self::GraphDefinition,
            "HarnessArtifact" => Self::HarnessArtifact,
            "HarnessFileOnDisk" => Self::HarnessFileOnDisk,
            "Tool" => Self::Tool,
            "ProviderProfile" => Self::ProviderProfile,
            _ => Self::Unknown,
        }
    }

    /// Validates an opaque typed identifier for wire reflection without external regex/uuid crates.
    ///
    /// Returns `Some(raw.to_string())` ONLY when `self` has a UUID-backed prefix and `raw`
    /// matches `"{prefix}_{canonical_lowercase_uuidv4}"` (exact 40 ASCII bytes, `8-4-4-4-12`
    /// hyphens, version `4`, RFC 4122 variant `[89ab]`). All other values return `None`.
    pub fn parse_strict_opaque_id(self, raw: &str) -> Option<String> {
        let prefix = self.expected_uuid_prefix()?;
        let bytes = raw.as_bytes();
        if bytes.len() != 40 || !raw.is_ascii() {
            return None;
        }
        if &bytes[0..3] != prefix.as_bytes() || bytes[3] != b'_' {
            return None;
        }
        let uuid = &bytes[4..40];
        for (idx, &b) in uuid.iter().enumerate() {
            if matches!(idx, 8 | 13 | 18 | 23) {
                if b != b'-' {
                    return None;
                }
            } else if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
                return None;
            }
        }
        if uuid[14] != b'4' || !matches!(uuid[19], b'8' | b'9' | b'a' | b'b') {
            return None;
        }
        Some(raw.to_string())
    }
}

/// Wire diagnostic severity matching `gantry_domain::DiagnosticSeverity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcDiagnosticSeverity {
    Info,
    Warn,
    Error,
}

/// Closed allowlist of statically declared diagnostic codes from the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IpcValidationCode {
    AdapterProfileMismatch,
    AdapterProfileUnknown,
    AgentToolProposalDenied,
    ApplicationError,
    ArtifactNotUtf8,
    BudgetExceeded,
    Cancelled,
    ChangeForbiddenPath,
    ChangePolicyForbidden,
    DecisionEvalError,
    DuplicatePolicyId,
    DuplicateSkillId,
    DuplicateValidatorId,
    GraphCancelled,
    GraphInputTypeMismatch,
    GraphLoopBudgetCapActive,
    GraphMissingRequiredInput,
    GraphNeedsIntervention,
    GraphParseError,
    GraphTemplateInvalidJson,
    GraphWaitingApproval,
    HarnessDuplicatePath,
    InternalDispatchError,
    InterventionActiveOrAmbiguousRun,
    InterventionEvidenceIncomplete,
    InterventionGraphNeedsIntervention,
    InterventionIncompleteNonIdempotentIntent,
    InterventionNonTerminalGraphRun,
    InterventionOrphanGraphRun,
    ManifestEmptyName,
    ManifestInvalidId,
    ManifestInvalidPath,
    ManifestInvalidSecretRef,
    ManifestInvalidSemver,
    ManifestMissing,
    ManifestParseError,
    ManifestUnsupportedVersion,
    MissingGraphRun,
    MissingGraphRunStatus,
    MissingValidatorResult,
    MissionNoTasks,
    NodeExecutionFailed,
    NotRetryableBudgetExceeded,
    NotRetryableCancelled,
    NotRetryableNoPriorAttempt,
    NotRetryableNonIdempotentRetryUnsafe,
    NotRetryablePolicyOrApprovalDenied,
    NotRetryablePreRunValidation,
    NotRetryableTerminalError,
    NotRetryableValidationFailure,
    NotRetryableWaitingApproval,
    ParallelJoinFailed,
    PathSafetyViolation,
    PayloadExplicitFailure,
    PayloadExplicitWarning,
    PayloadRequiredFieldMissing,
    PolicyAiGateRequired,
    PolicyConflictingRule,
    PolicyInvalidId,
    PolicyInvalidPattern,
    PolicyInvalidSemver,
    PolicyParseError,
    PolicyProtectedGateRequired,
    PolicySelfApprovalForbidden,
    PolicyUnsupportedVersion,
    PolicyWeakeningLevelDowngraded,
    PolicyWeakeningManifestDelete,
    PolicyWeakeningPolicyDeleted,
    PolicyWeakeningProtectedPathRemoved,
    PolicyWeakeningRuleRemoved,
    PolicyWeakeningValidatorDeleted,
    PolicyWeakeningValidatorDisabled,
    ProviderCapabilityExceeded,
    ProviderDisabled,
    ProviderInvalidProfileId,
    ProviderInvalidSecretRef,
    ProviderInvalidTokenLimits,
    ProviderMissingIdentity,
    ProviderNotConfigured,
    ProviderNotFound,
    ProviderOutputContractViolation,
    RefdocFrontmatterParseError,
    RefdocUnterminatedFrontmatter,
    RetryBudgetExhausted,
    SkillEmptyName,
    SkillFrontmatterParseError,
    SkillInvalidId,
    SkillInvalidReference,
    SkillInvalidSemver,
    SkillMissingFrontmatter,
    SkillMissingReference,
    SkillUnterminatedFrontmatter,
    TaskDuplicateSeqNo,
    TaskGraphDigestDrift,
    TaskGraphNotBound,
    TaskGraphUnreadable,
    TaskInvalidMaxAttempts,
    TaskValidatorMissing,
    ToolExecutorNotConfigured,
    ToolInputSchemaInvalid,
    ToolInvalidId,
    ToolInvalidSemver,
    ToolMaxOutputOutOfBounds,
    ToolNonIdempotentRetryUnsafe,
    ToolNotRegistered,
    ToolOutputSchemaInvalid,
    ToolOutputTooLarge,
    ToolPermissionDenied,
    ToolSideEffectRequiresPermission,
    ToolTimeoutOutOfBounds,
    ToolUnavailable,
    UnsupportedArtifactFile,
    ValidationFailed,
    ValidationPassed,
    ValidatorDisabled,
    ValidatorEmptyBundle,
    ValidatorInvalidId,
    ValidatorInvalidSemver,
    ValidatorInvocationError,
    ValidatorNotRegistered,
    ValidatorParseError,
    ValidatorUnsupportedVersion,
    UnspecifiedValidationCode,
}

impl IpcValidationCode {
    pub fn from_source_code(raw: &str) -> Self {
        match raw {
            "ADAPTER_PROFILE_MISMATCH" => Self::AdapterProfileMismatch,
            "ADAPTER_PROFILE_UNKNOWN" => Self::AdapterProfileUnknown,
            "AGENT_TOOL_PROPOSAL_DENIED" => Self::AgentToolProposalDenied,
            "APPLICATION_ERROR" => Self::ApplicationError,
            "ARTIFACT_NOT_UTF8" => Self::ArtifactNotUtf8,
            "BudgetExceeded" | "BUDGET_EXCEEDED" => Self::BudgetExceeded,
            "Cancelled" | "CANCELLED" => Self::Cancelled,
            "CHANGE_FORBIDDEN_PATH" => Self::ChangeForbiddenPath,
            "CHANGE_POLICY_FORBIDDEN" => Self::ChangePolicyForbidden,
            "DECISION_EVAL_ERROR" => Self::DecisionEvalError,
            "DUPLICATE_POLICY_ID" => Self::DuplicatePolicyId,
            "DUPLICATE_SKILL_ID" => Self::DuplicateSkillId,
            "DUPLICATE_VALIDATOR_ID" => Self::DuplicateValidatorId,
            "GRAPH_CANCELLED" => Self::GraphCancelled,
            "GRAPH_INPUT_TYPE_MISMATCH" => Self::GraphInputTypeMismatch,
            "GRAPH_LOOP_BUDGET_CAP_ACTIVE" => Self::GraphLoopBudgetCapActive,
            "GRAPH_MISSING_REQUIRED_INPUT" => Self::GraphMissingRequiredInput,
            "GRAPH_NEEDS_INTERVENTION" => Self::GraphNeedsIntervention,
            "GRAPH_PARSE_ERROR" => Self::GraphParseError,
            "GRAPH_TEMPLATE_INVALID_JSON" => Self::GraphTemplateInvalidJson,
            "GRAPH_WAITING_APPROVAL" => Self::GraphWaitingApproval,
            "HARNESS_DUPLICATE_PATH" => Self::HarnessDuplicatePath,
            "INTERNAL_DISPATCH_ERROR" => Self::InternalDispatchError,
            "INTERVENTION_ACTIVE_OR_AMBIGUOUS_RUN" => Self::InterventionActiveOrAmbiguousRun,
            "INTERVENTION_EVIDENCE_INCOMPLETE" => Self::InterventionEvidenceIncomplete,
            "INTERVENTION_GRAPH_NEEDS_INTERVENTION" => Self::InterventionGraphNeedsIntervention,
            "INTERVENTION_INCOMPLETE_NON_IDEMPOTENT_INTENT" => {
                Self::InterventionIncompleteNonIdempotentIntent
            }
            "INTERVENTION_NON_TERMINAL_GRAPH_RUN" => Self::InterventionNonTerminalGraphRun,
            "INTERVENTION_ORPHAN_GRAPH_RUN" => Self::InterventionOrphanGraphRun,
            "MANIFEST_EMPTY_NAME" => Self::ManifestEmptyName,
            "MANIFEST_INVALID_ID" => Self::ManifestInvalidId,
            "MANIFEST_INVALID_PATH" => Self::ManifestInvalidPath,
            "MANIFEST_INVALID_SECRET_REF" => Self::ManifestInvalidSecretRef,
            "MANIFEST_INVALID_SEMVER" => Self::ManifestInvalidSemver,
            "MANIFEST_MISSING" => Self::ManifestMissing,
            "MANIFEST_PARSE_ERROR" => Self::ManifestParseError,
            "MANIFEST_UNSUPPORTED_VERSION" => Self::ManifestUnsupportedVersion,
            "MISSING_GRAPH_RUN" => Self::MissingGraphRun,
            "MISSING_GRAPH_RUN_STATUS" => Self::MissingGraphRunStatus,
            "MISSING_VALIDATOR_RESULT" => Self::MissingValidatorResult,
            "MISSION_NO_TASKS" => Self::MissionNoTasks,
            "NodeExecutionFailed" | "NODE_EXECUTION_FAILED" => Self::NodeExecutionFailed,
            "NOT_RETRYABLE_BUDGET_EXCEEDED" => Self::NotRetryableBudgetExceeded,
            "NOT_RETRYABLE_CANCELLED" => Self::NotRetryableCancelled,
            "NOT_RETRYABLE_NO_PRIOR_ATTEMPT" => Self::NotRetryableNoPriorAttempt,
            "NOT_RETRYABLE_NON_IDEMPOTENT_RETRY_UNSAFE" => {
                Self::NotRetryableNonIdempotentRetryUnsafe
            }
            "NOT_RETRYABLE_POLICY_OR_APPROVAL_DENIED" => Self::NotRetryablePolicyOrApprovalDenied,
            "NOT_RETRYABLE_PRE_RUN_VALIDATION" => Self::NotRetryablePreRunValidation,
            "NOT_RETRYABLE_TERMINAL_ERROR" => Self::NotRetryableTerminalError,
            "NOT_RETRYABLE_VALIDATION_FAILURE" => Self::NotRetryableValidationFailure,
            "NOT_RETRYABLE_WAITING_APPROVAL" => Self::NotRetryableWaitingApproval,
            "ParallelJoinFailed" | "PARALLEL_JOIN_FAILED" => Self::ParallelJoinFailed,
            "PATH_SAFETY_VIOLATION" => Self::PathSafetyViolation,
            "PAYLOAD_EXPLICIT_FAILURE" => Self::PayloadExplicitFailure,
            "PAYLOAD_EXPLICIT_WARNING" => Self::PayloadExplicitWarning,
            "PAYLOAD_REQUIRED_FIELD_MISSING" => Self::PayloadRequiredFieldMissing,
            "POLICY_AI_GATE_REQUIRED" => Self::PolicyAiGateRequired,
            "POLICY_CONFLICTING_RULE" => Self::PolicyConflictingRule,
            "POLICY_INVALID_ID" => Self::PolicyInvalidId,
            "POLICY_INVALID_PATTERN" => Self::PolicyInvalidPattern,
            "POLICY_INVALID_SEMVER" => Self::PolicyInvalidSemver,
            "POLICY_PARSE_ERROR" => Self::PolicyParseError,
            "POLICY_PROTECTED_GATE_REQUIRED" => Self::PolicyProtectedGateRequired,
            "POLICY_SELF_APPROVAL_FORBIDDEN" => Self::PolicySelfApprovalForbidden,
            "POLICY_UNSUPPORTED_VERSION" => Self::PolicyUnsupportedVersion,
            "POLICY_WEAKENING_LEVEL_DOWNGRADED" => Self::PolicyWeakeningLevelDowngraded,
            "POLICY_WEAKENING_MANIFEST_DELETE" => Self::PolicyWeakeningManifestDelete,
            "POLICY_WEAKENING_POLICY_DELETED" => Self::PolicyWeakeningPolicyDeleted,
            "POLICY_WEAKENING_PROTECTED_PATH_REMOVED" => Self::PolicyWeakeningProtectedPathRemoved,
            "POLICY_WEAKENING_RULE_REMOVED" => Self::PolicyWeakeningRuleRemoved,
            "POLICY_WEAKENING_VALIDATOR_DELETED" => Self::PolicyWeakeningValidatorDeleted,
            "POLICY_WEAKENING_VALIDATOR_DISABLED" => Self::PolicyWeakeningValidatorDisabled,
            "PROVIDER_CAPABILITY_EXCEEDED" => Self::ProviderCapabilityExceeded,
            "PROVIDER_DISABLED" => Self::ProviderDisabled,
            "PROVIDER_INVALID_PROFILE_ID" => Self::ProviderInvalidProfileId,
            "PROVIDER_INVALID_SECRET_REF" => Self::ProviderInvalidSecretRef,
            "PROVIDER_INVALID_TOKEN_LIMITS" => Self::ProviderInvalidTokenLimits,
            "PROVIDER_MISSING_IDENTITY" => Self::ProviderMissingIdentity,
            "PROVIDER_NOT_CONFIGURED" => Self::ProviderNotConfigured,
            "PROVIDER_NOT_FOUND" => Self::ProviderNotFound,
            "PROVIDER_OUTPUT_CONTRACT_VIOLATION" => Self::ProviderOutputContractViolation,
            "REFDOC_FRONTMATTER_PARSE_ERROR" => Self::RefdocFrontmatterParseError,
            "REFDOC_UNTERMINATED_FRONTMATTER" => Self::RefdocUnterminatedFrontmatter,
            "RETRY_BUDGET_EXHAUSTED" => Self::RetryBudgetExhausted,
            "SKILL_EMPTY_NAME" => Self::SkillEmptyName,
            "SKILL_FRONTMATTER_PARSE_ERROR" => Self::SkillFrontmatterParseError,
            "SKILL_INVALID_ID" => Self::SkillInvalidId,
            "SKILL_INVALID_REFERENCE" => Self::SkillInvalidReference,
            "SKILL_INVALID_SEMVER" => Self::SkillInvalidSemver,
            "SKILL_MISSING_FRONTMATTER" => Self::SkillMissingFrontmatter,
            "SKILL_MISSING_REFERENCE" => Self::SkillMissingReference,
            "SKILL_UNTERMINATED_FRONTMATTER" => Self::SkillUnterminatedFrontmatter,
            "TASK_DUPLICATE_SEQ_NO" => Self::TaskDuplicateSeqNo,
            "TASK_GRAPH_DIGEST_DRIFT" => Self::TaskGraphDigestDrift,
            "TASK_GRAPH_NOT_BOUND" => Self::TaskGraphNotBound,
            "TASK_GRAPH_UNREADABLE" => Self::TaskGraphUnreadable,
            "TASK_INVALID_MAX_ATTEMPTS" => Self::TaskInvalidMaxAttempts,
            "TASK_VALIDATOR_MISSING" => Self::TaskValidatorMissing,
            "TOOL_EXECUTOR_NOT_CONFIGURED" => Self::ToolExecutorNotConfigured,
            "TOOL_INPUT_SCHEMA_INVALID" => Self::ToolInputSchemaInvalid,
            "TOOL_INVALID_ID" => Self::ToolInvalidId,
            "TOOL_INVALID_SEMVER" => Self::ToolInvalidSemver,
            "TOOL_MAX_OUTPUT_OUT_OF_BOUNDS" => Self::ToolMaxOutputOutOfBounds,
            "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE" => Self::ToolNonIdempotentRetryUnsafe,
            "TOOL_NOT_REGISTERED" => Self::ToolNotRegistered,
            "TOOL_OUTPUT_SCHEMA_INVALID" => Self::ToolOutputSchemaInvalid,
            "TOOL_OUTPUT_TOO_LARGE" => Self::ToolOutputTooLarge,
            "TOOL_PERMISSION_DENIED" => Self::ToolPermissionDenied,
            "TOOL_SIDE_EFFECT_REQUIRES_PERMISSION" => Self::ToolSideEffectRequiresPermission,
            "TOOL_TIMEOUT_OUT_OF_BOUNDS" => Self::ToolTimeoutOutOfBounds,
            "TOOL_UNAVAILABLE" => Self::ToolUnavailable,
            "UNSUPPORTED_ARTIFACT_FILE" => Self::UnsupportedArtifactFile,
            "VALIDATION_FAILED" => Self::ValidationFailed,
            "VALIDATION_PASSED" => Self::ValidationPassed,
            "VALIDATOR_DISABLED" => Self::ValidatorDisabled,
            "VALIDATOR_EMPTY_BUNDLE" => Self::ValidatorEmptyBundle,
            "VALIDATOR_INVALID_ID" => Self::ValidatorInvalidId,
            "VALIDATOR_INVALID_SEMVER" => Self::ValidatorInvalidSemver,
            "VALIDATOR_INVOCATION_ERROR" => Self::ValidatorInvocationError,
            "VALIDATOR_NOT_REGISTERED" => Self::ValidatorNotRegistered,
            "VALIDATOR_PARSE_ERROR" => Self::ValidatorParseError,
            "VALIDATOR_UNSUPPORTED_VERSION" => Self::ValidatorUnsupportedVersion,
            _ => Self::UnspecifiedValidationCode,
        }
    }
}

/// Wire-safe validation diagnostic omitting `path` and free-form `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcSafeValidationCode {
    pub code: IpcValidationCode,
    pub severity: IpcDiagnosticSeverity,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

/// Closed structural details allowed inside [`IpcSafeErrorEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "detail_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IpcSafeErrorDetails {
    OpaqueEntityRef {
        entity: IpcSafeEntityKind,
        opaque_id: Option<String>,
    },
    ValidationCodes {
        diagnostics: Vec<IpcSafeValidationCode>,
        total_count: u32,
        truncated: bool,
    },
}

/// Wire-safe error envelope returned across Named Pipe IPC.
///
/// Never serializes raw `AppError` strings, SQL errors, stack traces, or filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcSafeErrorEnvelope {
    pub category: IpcErrorCategory,
    pub code: IpcErrorCode,
    pub summary: String,
    pub retryable: bool,
    pub outcome_unknown: bool,
    pub details: Option<IpcSafeErrorDetails>,
}

impl IpcSafeErrorEnvelope {
    pub fn from_fixed(
        category: IpcErrorCategory,
        code: IpcErrorCode,
        retryable: bool,
        outcome_unknown: bool,
        details: Option<IpcSafeErrorDetails>,
    ) -> Self {
        let summary = truncate_utf8_safe(
            fixed_summary_template(category, code),
            MAX_SAFE_ERROR_SUMMARY_BYTES,
        );
        Self {
            category,
            code,
            summary,
            retryable,
            outcome_unknown,
            details,
        }
    }

    pub fn server_busy() -> Self {
        Self::from_fixed(
            IpcErrorCategory::Admission,
            IpcErrorCode::IpcServerBusy,
            true,
            false,
            None,
        )
    }

    pub fn heavy_op_busy() -> Self {
        Self::from_fixed(
            IpcErrorCategory::Admission,
            IpcErrorCode::IpcHeavyOpBusy,
            true,
            false,
            None,
        )
    }

    pub fn async_job_api_required() -> Self {
        Self::from_fixed(
            IpcErrorCategory::UnsupportedOperation,
            IpcErrorCode::IpcAsyncJobApiRequired,
            false,
            false,
            None,
        )
    }
}

/// Projects any `gantry_app::AppError` into a bounded, secret-free [`IpcSafeErrorEnvelope`].
///
/// - Handles all 9 `AppError` variants exhaustively.
/// - Never copies `message`, `operation`, `diagnostics.path`, SQL strings, or raw IDs onto the wire.
/// - Applies closed retryable/outcome_unknown rules strictly per category/code policy.
pub fn project_app_error_to_wire(err: &AppError) -> IpcSafeErrorEnvelope {
    match err {
        AppError::Domain { .. } => IpcSafeErrorEnvelope::from_fixed(
            IpcErrorCategory::Domain,
            IpcErrorCode::DomainError,
            false,
            false,
            None,
        ),
        AppError::ValidationFailed { diagnostics, .. } => {
            let total_count = u32::try_from(diagnostics.len()).unwrap_or(u32::MAX);
            let truncated = diagnostics.len() > MAX_SAFE_VALIDATION_DIAGNOSTICS;
            let mapped: Vec<IpcSafeValidationCode> = diagnostics
                .iter()
                .take(MAX_SAFE_VALIDATION_DIAGNOSTICS)
                .map(|diag| {
                    let sev_str = serde_json::to_value(diag.severity)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned));
                    let severity = match sev_str.as_deref() {
                        Some("Info") => IpcDiagnosticSeverity::Info,
                        Some("Warn") => IpcDiagnosticSeverity::Warn,
                        _ => IpcDiagnosticSeverity::Error,
                    };
                    IpcSafeValidationCode {
                        code: IpcValidationCode::from_source_code(&diag.code),
                        severity,
                        line: normalize_position(diag.line),
                        column: normalize_position(diag.column),
                    }
                })
                .collect();

            let details = if total_count > 0 {
                Some(IpcSafeErrorDetails::ValidationCodes {
                    diagnostics: mapped,
                    total_count,
                    truncated,
                })
            } else {
                None
            };

            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::ValidationFailed,
                IpcErrorCode::ValidationFailed,
                false,
                false,
                details,
            )
        }
        AppError::PolicyViolation { rule, .. } => IpcSafeErrorEnvelope::from_fixed(
            IpcErrorCategory::PolicyViolation,
            map_policy_rule(rule),
            false,
            false,
            None,
        ),
        AppError::ApprovalError { .. } => IpcSafeErrorEnvelope::from_fixed(
            IpcErrorCategory::ApprovalError,
            IpcErrorCode::ApprovalError,
            false,
            false,
            None,
        ),
        AppError::Conflict { kind, .. } => {
            let code = map_conflict_kind(kind);
            let outcome_unknown = matches!(code, IpcErrorCode::LockOwnershipUncertain);
            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Conflict,
                code,
                false,
                outcome_unknown,
                None,
            )
        }
        AppError::Storage { operation, .. } => {
            let code = map_storage_operation(operation);
            let retryable = matches!(code, IpcErrorCode::StorageTransientBusy);
            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Storage,
                code,
                retryable,
                false,
                None,
            )
        }
        AppError::Filesystem { operation, .. } => {
            let code = map_filesystem_operation(operation);
            let outcome_unknown = matches!(
                code,
                IpcErrorCode::FilesystemApplyUncertain | IpcErrorCode::FilesystemRollbackFailed
            );
            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Filesystem,
                code,
                false,
                outcome_unknown,
                None,
            )
        }
        AppError::Configuration { .. } => IpcSafeErrorEnvelope::from_fixed(
            IpcErrorCategory::Configuration,
            IpcErrorCode::ConfigurationError,
            false,
            false,
            None,
        ),
        AppError::NotFound { entity, id } => {
            let entity_kind = IpcSafeEntityKind::from_app_entity_name(entity);
            let opaque_id = entity_kind.parse_strict_opaque_id(id);
            let code = match entity_kind {
                IpcSafeEntityKind::Unknown => IpcErrorCode::UnspecifiedNotFound,
                _ => IpcErrorCode::EntityNotFound,
            };
            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::NotFound,
                code,
                false,
                false,
                Some(IpcSafeErrorDetails::OpaqueEntityRef {
                    entity: entity_kind,
                    opaque_id,
                }),
            )
        }
    }
}

/// Ensures callers querying all 13 `IpcErrorCategory` variants can inspect completeness.
pub const ALL_IPC_ERROR_CATEGORIES: [IpcErrorCategory; 13] = [
    IpcErrorCategory::Domain,
    IpcErrorCategory::ValidationFailed,
    IpcErrorCategory::PolicyViolation,
    IpcErrorCategory::ApprovalError,
    IpcErrorCategory::Conflict,
    IpcErrorCategory::Storage,
    IpcErrorCategory::Filesystem,
    IpcErrorCategory::Configuration,
    IpcErrorCategory::NotFound,
    IpcErrorCategory::Protocol,
    IpcErrorCategory::Security,
    IpcErrorCategory::Admission,
    IpcErrorCategory::UnsupportedOperation,
];

/// Returns true iff `code` belongs to the explicitly mapped `Unspecified*` fallback set.
pub const fn is_unspecified_fallback_code(code: IpcErrorCode) -> bool {
    matches!(
        code,
        IpcErrorCode::UnspecifiedDomain
            | IpcErrorCode::UnspecifiedNotFound
            | IpcErrorCode::UnspecifiedStorage
            | IpcErrorCode::UnspecifiedFilesystem
            | IpcErrorCode::UnspecifiedPolicyViolation
            | IpcErrorCode::UnspecifiedConflict
    )
}

fn normalize_position(pos: Option<usize>) -> Option<u32> {
    match pos {
        Some(v) if (1..=MAX_SAFE_DIAGNOSTIC_POSITION).contains(&v) => u32::try_from(v).ok(),
        _ => None,
    }
}

fn truncate_utf8_safe(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_string()
}

fn map_policy_rule(rule: &str) -> IpcErrorCode {
    match rule {
        "ARTIFACT_SIZE_LIMIT" => IpcErrorCode::ArtifactSizeLimit,
        "EXPLICIT_GATE_REQUIRED" => IpcErrorCode::ExplicitGateRequired,
        "FORBIDDEN_PATH" => IpcErrorCode::ForbiddenPath,
        "GIT_ABSOLUTE_PATH_FORBIDDEN" => IpcErrorCode::GitAbsolutePathForbidden,
        "GIT_EXPLICIT_PATH_REQUIRED" => IpcErrorCode::GitExplicitPathRequired,
        "GIT_INTERNAL_PATH_FORBIDDEN" => IpcErrorCode::GitInternalPathForbidden,
        "GIT_PATH_ESCAPE_FORBIDDEN" => IpcErrorCode::GitPathEscapeForbidden,
        "GIT_PUSH_DISABLED" => IpcErrorCode::GitPushDisabled,
        "GIT_ROOT_ESCAPE_FORBIDDEN" => IpcErrorCode::GitRootEscapeForbidden,
        "GIT_ROOT_SYMLINK_FORBIDDEN" => IpcErrorCode::GitRootSymlinkForbidden,
        "GIT_STAGE_FORBIDDEN_PATH" => IpcErrorCode::GitStageForbiddenPath,
        "GIT_SYMLINK_ESCAPE_FORBIDDEN" => IpcErrorCode::GitSymlinkEscapeForbidden,
        "GRAPH_PATH_SCOPE" => IpcErrorCode::GraphPathScope,
        "INTERNAL_STORAGE_BOUNDARY" => IpcErrorCode::InternalStorageBoundary,
        "INVALID_ROOT_PATH" => IpcErrorCode::InvalidRootPath,
        "NOT_GIT_REPO" | "NOT_GIT_REPOSITORY" | "GIT_NOT_A_REPOSITORY" => {
            IpcErrorCode::NotGitRepository
        }
        "NO_UNSAFE_FS" => IpcErrorCode::NoUnsafeFs,
        "OS_MUTEX_ACCESS_DENIED" => IpcErrorCode::OsMutexAccessDenied,
        "PATH_TRAVERSAL" => IpcErrorCode::PathTraversal,
        "POLICY_FORBIDDEN" => IpcErrorCode::PolicyForbidden,
        "PRE_APPLY_POLICY_CHECK" => IpcErrorCode::PreApplyPolicyCheck,
        "PROCESS_CWD_SYMLINK_FORBIDDEN" => IpcErrorCode::ProcessCwdSymlinkForbidden,
        "PROJECT_ARCHIVED" => IpcErrorCode::ProjectArchived,
        "PROJECT_NOT_ONBOARDED" => IpcErrorCode::ProjectNotOnboarded,
        "PROJECT_ROOT_UNAVAILABLE" => IpcErrorCode::ProjectRootUnavailable,
        "RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED" => IpcErrorCode::RetryNotSafeOrBudgetExhausted,
        "ROOT_SYMLINK_FORBIDDEN" => IpcErrorCode::RootSymlinkForbidden,
        "SCAN_ARTIFACT_LIMIT" => IpcErrorCode::ScanArtifactLimit,
        "SCAN_DEPTH_EXCEEDED" => IpcErrorCode::ScanDepthExceeded,
        "SCAN_ENTRY_LIMIT" => IpcErrorCode::ScanEntryLimit,
        "SELF_OR_SYSTEM_APPROVAL_FORBIDDEN" => IpcErrorCode::SelfOrSystemApprovalForbidden,
        "SNAPSHOT_PROJECT_MISMATCH" => IpcErrorCode::SnapshotProjectMismatch,
        "SYMLINK_REPARSE_ESCAPE" => IpcErrorCode::SymlinkReparseEscape,
        "UNC_ROOT_FORBIDDEN" => IpcErrorCode::UncRootForbidden,
        _ => IpcErrorCode::UnspecifiedPolicyViolation,
    }
}

fn map_conflict_kind(kind: &str) -> IpcErrorCode {
    match kind {
        "ACTIVE_ATTEMPT_ALREADY_EXISTS" => IpcErrorCode::ActiveAttemptAlreadyExists,
        "ACTIVE_ATTEMPT_EXISTS" => IpcErrorCode::ActiveAttemptExists,
        "AGENT_ALREADY_ACTIVE" => IpcErrorCode::AgentAlreadyActive,
        "APPLY_ALREADY_STARTED" => IpcErrorCode::ApplyAlreadyStarted,
        "APPROVAL_DIGEST_MISMATCH" => IpcErrorCode::ApprovalDigestMismatch,
        "APPROVAL_DRIFT_DETECTED" => IpcErrorCode::ApprovalDriftDetected,
        "APPROVAL_HASH_MISMATCH" => IpcErrorCode::ApprovalHashMismatch,
        "APPROVAL_NOT_PENDING" => IpcErrorCode::ApprovalNotPending,
        "APPROVAL_PRE_IMAGE_MISMATCH" => IpcErrorCode::ApprovalPreImageMismatch,
        "SOURCE_APPROVAL_NOT_PENDING" => IpcErrorCode::SourceApprovalNotPending,
        "STAGED_DIFF_DRIFT_DETECTED" => IpcErrorCode::StagedDiffDriftDetected,
        "STAGED_FILES_DRIFT_DETECTED" => IpcErrorCode::StagedFilesDriftDetected,
        "STAGED_FILES_MISMATCH" => IpcErrorCode::StagedFilesMismatch,
        "BACKUP_SOURCE_MISSING" => IpcErrorCode::BackupSourceMissing,
        "CHANGE_NOT_PENDING_APPROVAL" => IpcErrorCode::ChangeNotPendingApproval,
        "CREATE_TARGET_EXISTS" => IpcErrorCode::CreateTargetExists,
        "DELETE_TARGET_ABSENT" => IpcErrorCode::DeleteTargetAbsent,
        "DUPLICATE_PROJECT_ROOT" => IpcErrorCode::DuplicateProjectRoot,
        "DUPLICATE_PROVIDER_PROFILE" => IpcErrorCode::DuplicateProviderProfile,
        "DUPLICATE_TASK_SEQ_NO" => IpcErrorCode::DuplicateTaskSeqNo,
        "DUPLICATE_TOOL_VERSION" => IpcErrorCode::DuplicateToolVersion,
        "ENGINE_BUSY_ACTIVE_WORK" => IpcErrorCode::EngineBusyActiveWork,
        "ENGINE_DAEMON_ACTIVE" => IpcErrorCode::EngineDaemonActive,
        "ENGINE_DRAINING" => IpcErrorCode::EngineDraining,
        "GRAPH_CANCEL_INCOMPLETE" => IpcErrorCode::GraphCancelIncomplete,
        "IDEMPOTENCY_IN_PROGRESS" => IpcErrorCode::IdempotencyInProgress,
        "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST" => {
            IpcErrorCode::IdempotencyKeyReusedWithDifferentRequest
        }
        "IDEMPOTENCY_REPLAY_UNAVAILABLE" => IpcErrorCode::IdempotencyReplayUnavailable,
        "INVALID_CHANGE_STATE" => IpcErrorCode::InvalidChangeState,
        "INVALID_GANTRY_ENTRY" => IpcErrorCode::InvalidGantryEntry,
        "LOCK_CONFLICT" => IpcErrorCode::LockConflict,
        "LOCK_EXPIRED" => IpcErrorCode::LockExpired,
        "LOCK_LOST" => IpcErrorCode::LockLost,
        "LOCK_OWNERSHIP_UNCERTAIN" => IpcErrorCode::LockOwnershipUncertain,
        "MALFORMED_EXECUTION_LOCK" => IpcErrorCode::MalformedExecutionLock,
        "MISSING_APPROVAL_CHECKPOINT" => IpcErrorCode::MissingApprovalCheckpoint,
        "MISSION_ALREADY_STARTED" => IpcErrorCode::MissionAlreadyStarted,
        "MISSION_ALREADY_TERMINAL" => IpcErrorCode::MissionAlreadyTerminal,
        "MISSION_NOT_ACTIVE" => IpcErrorCode::MissionNotActive,
        "MISSION_NOT_STARTED" => IpcErrorCode::MissionNotStarted,
        "MISSION_PLAN_FROZEN" => IpcErrorCode::MissionPlanFrozen,
        "MODIFY_TARGET_ABSENT" => IpcErrorCode::ModifyTargetAbsent,
        "NEEDS_INTERVENTION" => IpcErrorCode::NeedsIntervention,
        "NON_SINGLETON_LOCK_UNEXPIRED" => IpcErrorCode::NonSingletonLockUnexpired,
        "ORPHAN_GRAPH_CANCEL_INCOMPLETE" => IpcErrorCode::OrphanGraphCancelIncomplete,
        "OS_LOCKFILE_FAILED" => IpcErrorCode::OsLockfileFailed,
        "OS_MUTEX_CREATE_FAILED" => IpcErrorCode::OsMutexCreateFailed,
        "OS_MUTEX_OBJECT_CONFLICT" => IpcErrorCode::OsMutexObjectConflict,
        "OS_MUTEX_UNEXPECTED_WAIT" => IpcErrorCode::OsMutexUnexpectedWait,
        "OS_MUTEX_WAIT_FAILED" => IpcErrorCode::OsMutexWaitFailed,
        "PIPE_ENDPOINT_CONFLICT" => IpcErrorCode::PipeEndpointConflict,
        "ROLLBACK_BACKUP_CORRUPT" => IpcErrorCode::RollbackBackupCorrupt,
        "ROLLBACK_BACKUP_MISSING" => IpcErrorCode::RollbackBackupMissing,
        "ROLLBACK_SOURCE_NOT_APPLIED" => IpcErrorCode::RollbackSourceNotApplied,
        "ROLLBACK_TARGET_DIVERGED" => IpcErrorCode::RollbackTargetDiverged,
        "RUN_ALREADY_TERMINAL" => IpcErrorCode::RunAlreadyTerminal,
        "RUN_NOT_RESUMABLE" => IpcErrorCode::RunNotResumable,
        "SINGLETON_ALREADY_HELD" => IpcErrorCode::SingletonAlreadyHeld,
        "SINGLETON_LOCK_PROTECTED" => IpcErrorCode::SingletonLockProtected,
        "SINGLETON_OWNER_ALIVE" => IpcErrorCode::SingletonOwnerAlive,
        "SQLITE_CONSTRAINT" => IpcErrorCode::SqliteConstraint,
        "STALE_CREATE_CONFLICT" => IpcErrorCode::StaleCreateConflict,
        "STALE_FENCING_TOKEN" => IpcErrorCode::StaleFencingToken,
        "STALE_HASH_CONFLICT" => IpcErrorCode::StaleHashConflict,
        "STALE_PLAN_APPROVAL" => IpcErrorCode::StalePlanApproval,
        "STALE_SINGLETON_FENCING" => IpcErrorCode::StaleSingletonFencing,
        "TASK_OR_MISSION_TERMINAL" => IpcErrorCode::TaskOrMissionTerminal,
        "VERSION_CONFLICT" => IpcErrorCode::VersionConflict,
        _ => IpcErrorCode::UnspecifiedConflict,
    }
}

fn map_storage_operation(op: &str) -> IpcErrorCode {
    match op {
        "STORAGE_CORRUPT_OR_UNAVAILABLE" => IpcErrorCode::StorageCorruptOrUnavailable,
        "UNSUPPORTED_SCHEMA_VERSION" => IpcErrorCode::UnsupportedSchemaVersion,
        "JOURNAL_INTEGRITY_VIOLATION" => IpcErrorCode::JournalIntegrityViolation,
        "STORAGE_TRANSIENT_BUSY" | "SQLITE_BUSY" => IpcErrorCode::StorageTransientBusy,
        _ => IpcErrorCode::UnspecifiedStorage,
    }
}

fn map_filesystem_operation(op: &str) -> IpcErrorCode {
    match op {
        "read_artifact"
        | "read_dir"
        | "read_dir_entry"
        | "read_project_file"
        | "read_internal_file"
        | "canonicalize"
        | "canonicalize_db_ancestor"
        | "canonicalize_git_root"
        | "canonicalize_process_working_dir"
        | "canonicalize_root"
        | "check_bootstrap_harness"
        | "git_diff"
        | "git_path_metadata"
        | "git_root_metadata"
        | "git_status"
        | "inspect_db_ancestor"
        | "inspect_db_prefix"
        | "inspect_harness_dir"
        | "inspect_path"
        | "process_working_dir_metadata"
        | "symlink_metadata"
        | "strip_prefix"
        | "verify_runtime_dir_type"
        | "open_lockfile_handle"
        | "open_runtime_dir_handle" => IpcErrorCode::FilesystemReadFailed,

        "apply_create"
        | "apply_modify"
        | "create_db_directory"
        | "create_dest_dir"
        | "create_parent_dir"
        | "create_runtime_dir"
        | "git_add_explicit"
        | "git_commit"
        | "git_stage_reset"
        | "spawn_process"
        | "write_bootstrap_harness"
        | "write_and_sync"
        | "delete_file"
        | "posix_rename"
        | "windows_move_file_ex" => IpcErrorCode::FilesystemWriteFailed,

        "FILESYSTEM_APPLY_UNCERTAIN"
        | "verify_create_post"
        | "verify_modify_post"
        | "verify_staged" => IpcErrorCode::FilesystemApplyUncertain,

        "FILESYSTEM_ROLLBACK_FAILED" | "verify_rollback_delete" | "rollback_create_delete" => {
            IpcErrorCode::FilesystemRollbackFailed
        }

        _ => IpcErrorCode::UnspecifiedFilesystem,
    }
}

pub(crate) fn fixed_summary_template(
    category: IpcErrorCategory,
    code: IpcErrorCode,
) -> &'static str {
    match (category, code) {
        (_, IpcErrorCode::IpcMalformedFrame) => "malformed IPC frame",
        (_, IpcErrorCode::IpcFrameTooLarge) => "IPC frame exceeds maximum size limit",
        (_, IpcErrorCode::IpcProtocolVersionMismatch) => "IPC protocol version mismatch",
        (_, IpcErrorCode::IpcUnsupportedCapability) => "unsupported IPC capability requested",
        (_, IpcErrorCode::IpcAuthenticationFailed) => "IPC session authentication failed",
        (_, IpcErrorCode::IpcPeerIdentityMismatch) => "IPC client OS identity verification failed",
        (_, IpcErrorCode::IpcProfileMismatch) => "IPC target profile mismatch",
        (_, IpcErrorCode::IpcServerBusy) => "daemon IPC server is busy",
        (_, IpcErrorCode::IpcHeavyOpBusy) => "daemon heavy operation concurrency limit reached",
        (_, IpcErrorCode::IpcEngineDraining) | (_, IpcErrorCode::EngineDraining) => {
            "daemon engine is draining"
        }
        (_, IpcErrorCode::IpcEngineShuttingDown) => "daemon engine is shutting down",
        (_, IpcErrorCode::IpcAsyncJobApiRequired) => {
            "operation requires async job API in a later protocol revision"
        }
        (_, IpcErrorCode::IpcNotDispatched) => "IPC request failed prior to server dispatch",
        (IpcErrorCategory::Domain, _) => "domain invariant error",
        (IpcErrorCategory::ValidationFailed, _) => "validation failed",
        (IpcErrorCategory::PolicyViolation, IpcErrorCode::UnspecifiedPolicyViolation) => {
            "policy violation"
        }
        (IpcErrorCategory::PolicyViolation, _) => "policy rule rejected the request",
        (IpcErrorCategory::ApprovalError, _) => "approval required or denied",
        (IpcErrorCategory::Conflict, IpcErrorCode::LockOwnershipUncertain) => {
            "lock ownership is uncertain; manual inspection required"
        }
        (IpcErrorCategory::Conflict, IpcErrorCode::StaleSingletonFencing) => {
            "daemon singleton fencing token is stale"
        }
        (IpcErrorCategory::Conflict, IpcErrorCode::EngineBusyActiveWork) => {
            "daemon engine is busy with active work"
        }
        (IpcErrorCategory::Conflict, _) => "operation rejected due to state conflict",
        (IpcErrorCategory::Storage, IpcErrorCode::StorageTransientBusy) => {
            "storage engine is temporarily busy"
        }
        (IpcErrorCategory::Storage, IpcErrorCode::StorageCorruptOrUnavailable) => {
            "storage engine is corrupt or unavailable"
        }
        (IpcErrorCategory::Storage, IpcErrorCode::UnsupportedSchemaVersion) => {
            "database schema version is unsupported"
        }
        (IpcErrorCategory::Storage, _) => "storage operation failed",
        (IpcErrorCategory::Filesystem, IpcErrorCode::FilesystemApplyUncertain) => {
            "filesystem change completion is uncertain"
        }
        (IpcErrorCategory::Filesystem, IpcErrorCode::FilesystemRollbackFailed) => {
            "filesystem rollback did not cleanly complete"
        }
        (IpcErrorCategory::Filesystem, IpcErrorCode::FilesystemReadFailed) => {
            "filesystem read operation failed"
        }
        (IpcErrorCategory::Filesystem, IpcErrorCode::FilesystemWriteFailed) => {
            "filesystem write operation failed"
        }
        (IpcErrorCategory::Filesystem, _) => "filesystem operation failed",
        (IpcErrorCategory::Configuration, _) => "configuration error",
        (IpcErrorCategory::NotFound, _) => "requested entity was not found",
        (IpcErrorCategory::Protocol, _) => "IPC protocol error",
        (IpcErrorCategory::Security, _) => "IPC security check failed",
        (IpcErrorCategory::Admission, _) => "IPC request admission rejected",
        (IpcErrorCategory::UnsupportedOperation, _) => "IPC operation is not supported in v1",
    }
}

/// Helper used by validation tests to check uniqueness of allowlisted codes.
pub fn has_duplicate_validation_codes<'a>(codes: impl IntoIterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    for code in codes {
        if !seen.insert(code) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_entry_limit_policy_rule_maps_and_serializes_cleanly() {
        let env = project_app_error_to_wire(&AppError::PolicyViolation {
            rule: "SCAN_ENTRY_LIMIT".to_string(),
            message: "secret C:\\Users\\alice\\project\\.gantry exceeded 2000 entries".to_string(),
        });
        assert_eq!(env.category, IpcErrorCategory::PolicyViolation);
        assert_eq!(env.code, IpcErrorCode::ScanEntryLimit);
        assert_eq!(env.code.as_str(), "SCAN_ENTRY_LIMIT");
        assert!(!env.retryable);
        assert!(!env.outcome_unknown);
        let wire = serde_json::to_string(&env).expect("serialize");
        assert!(wire.contains("\"SCAN_ENTRY_LIMIT\""));
        assert!(!wire.contains("C:\\Users"));
    }
}
