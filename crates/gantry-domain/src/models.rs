use serde::{Deserialize, Serialize};
use std::fmt;

/// Honest origin classification for a Harness change plan (§7.2).
/// Manual/static plans must NEVER be labeled as AI-generated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanOrigin {
    Manual,
    Imported,
    PlannerAdapter,
    RollbackGenerated,
}

impl PlanOrigin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::Imported => "Imported",
            Self::PlannerAdapter => "PlannerAdapter",
            Self::RollbackGenerated => "RollbackGenerated",
        }
    }
}

impl fmt::Display for PlanOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Supported file operation kinds in a Harness change plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeOperationKind {
    Create,
    Modify,
    Delete,
}

impl ChangeOperationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Create => "Create",
            Self::Modify => "Modify",
            Self::Delete => "Delete",
        }
    }
}

/// Expected filesystem presence state before applying a change item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExpectedFileState {
    Absent,
    Present,
}

impl ExpectedFileState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Absent => "Absent",
            Self::Present => "Present",
        }
    }
}

/// Three-tier path protection model (governance-security-recovery.md §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProtectionLevel {
    AllowedWrite,
    Protected,
    Forbidden,
}

impl ProtectionLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AllowedWrite => "AllowedWrite",
            Self::Protected => "Protected",
            Self::Forbidden => "Forbidden",
        }
    }
}

/// Supported Harness artifact classifications (matches `harness_artifact_index.artifact_kind` CHECK).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArtifactKind {
    Manifest,
    Policy,
    Validator,
    Skill,
    ReferenceDoc,
    GraphTemplate,
    AdapterConfig,
}

impl ArtifactKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manifest => "Manifest",
            Self::Policy => "Policy",
            Self::Validator => "Validator",
            Self::Skill => "Skill",
            Self::ReferenceDoc => "ReferenceDoc",
            Self::GraphTemplate => "GraphTemplate",
            Self::AdapterConfig => "AdapterConfig",
        }
    }
}

/// Validation report overall outcome (matches `validation_reports.status` CHECK).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ValidationStatus {
    Pass,
    Warn,
    Fail,
}

impl ValidationStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::Warn => "Warn",
            Self::Fail => "Fail",
        }
    }
}

/// Structured diagnostic severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Info,
    Warn,
    Error,
}

/// Structured diagnostic returned by Harness parsers, scanners, and validators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessDiagnostic {
    pub code: String,
    pub severity: DiagnosticSeverity,
    pub path: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
}

/// Per-item execution state during atomic apply / rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ItemApplyState {
    Pending,
    Staged,
    BackedUp,
    Applied,
    RolledBack,
    Failed,
    NeedsIntervention,
}

impl ItemApplyState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Staged => "Staged",
            Self::BackedUp => "BackedUp",
            Self::Applied => "Applied",
            Self::RolledBack => "RolledBack",
            Self::Failed => "Failed",
            Self::NeedsIntervention => "NeedsIntervention",
        }
    }
}

/// Tool & node side-effect classification matching `0001_initial_schema.sql` CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SideEffectClass {
    ReadOnly,
    WorkspaceWrite,
    ProcessExec,
    ExternalNetwork,
}

impl SideEffectClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "ReadOnly",
            Self::WorkspaceWrite => "WorkspaceWrite",
            Self::ProcessExec => "ProcessExec",
            Self::ExternalNetwork => "ExternalNetwork",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "ReadOnly" => Some(Self::ReadOnly),
            "WorkspaceWrite" => Some(Self::WorkspaceWrite),
            "ProcessExec" => Some(Self::ProcessExec),
            "ExternalNetwork" => Some(Self::ExternalNetwork),
            _ => None,
        }
    }
}

impl fmt::Display for SideEffectClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Evaluation verdict matching `0001_initial_schema.sql` `loop_evaluations.verdict` CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EvaluationVerdict {
    Pass,
    RetryableFailure,
    EscalationRequired,
    TerminalFailure,
}

impl EvaluationVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::RetryableFailure => "RetryableFailure",
            Self::EscalationRequired => "EscalationRequired",
            Self::TerminalFailure => "TerminalFailure",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Pass" => Some(Self::Pass),
            "RetryableFailure" => Some(Self::RetryableFailure),
            "EscalationRequired" => Some(Self::EscalationRequired),
            "TerminalFailure" => Some(Self::TerminalFailure),
            _ => None,
        }
    }
}

impl fmt::Display for EvaluationVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outcome of mandatory Project Harness onboarding before Mission creation/execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HarnessOnboardingAction {
    InitializedNew,
    AdoptedExisting,
}

impl HarnessOnboardingAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InitializedNew => "InitializedNew",
            Self::AdoptedExisting => "AdoptedExisting",
        }
    }
}

/// Distinguishable scope for general source execution vs staged Git commit approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceApprovalKind {
    TaskExecution,
    GitCommit,
}

impl SourceApprovalKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::TaskExecution => "TaskExecution",
            Self::GitCommit => "GitCommit",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "TaskExecution" => Some(Self::TaskExecution),
            "GitCommit" => Some(Self::GitCommit),
            _ => None,
        }
    }
}

impl fmt::Display for SourceApprovalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle states for Graph-free sequential Task execution attempts (`sequential_task_runs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SequentialTaskRunStatus {
    Queued,
    WaitingApproval,
    Approved,
    RunningAgent,
    ValidatingHarness,
    RunningTest,
    WaitingCommitApproval,
    Committing,
    Completed,
    Failed,
    Cancelled,
    NeedsIntervention,
}

impl SequentialTaskRunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::WaitingApproval => "WaitingApproval",
            Self::Approved => "Approved",
            Self::RunningAgent => "RunningAgent",
            Self::ValidatingHarness => "ValidatingHarness",
            Self::RunningTest => "RunningTest",
            Self::WaitingCommitApproval => "WaitingCommitApproval",
            Self::Committing => "Committing",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::NeedsIntervention => "NeedsIntervention",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Queued" => Some(Self::Queued),
            "WaitingApproval" => Some(Self::WaitingApproval),
            "Approved" => Some(Self::Approved),
            "RunningAgent" => Some(Self::RunningAgent),
            "ValidatingHarness" => Some(Self::ValidatingHarness),
            "RunningTest" => Some(Self::RunningTest),
            "WaitingCommitApproval" => Some(Self::WaitingCommitApproval),
            "Committing" => Some(Self::Committing),
            "Completed" => Some(Self::Completed),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            "NeedsIntervention" => Some(Self::NeedsIntervention),
            _ => None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

impl fmt::Display for SequentialTaskRunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Kind of supervised local child process execution (`process_executions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProcessExecutionKind {
    Agent,
    Test,
}

impl ProcessExecutionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Test => "Test",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Agent" => Some(Self::Agent),
            "Test" => Some(Self::Test),
            _ => None,
        }
    }
}

impl fmt::Display for ProcessExecutionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle outcome for supervised local Agent and Test child processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProcessExecutionStatus {
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
}

impl ProcessExecutionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::TimedOut => "TimedOut",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Running" => Some(Self::Running),
            "Succeeded" => Some(Self::Succeeded),
            "Failed" => Some(Self::Failed),
            "TimedOut" => Some(Self::TimedOut),
            "Cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

impl fmt::Display for ProcessExecutionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Persisted daemon async job status (`async_jobs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AsyncJobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}

impl AsyncJobStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Interrupted => "Interrupted",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Queued" => Some(Self::Queued),
            "Running" => Some(Self::Running),
            "Succeeded" => Some(Self::Succeeded),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            "Interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

impl fmt::Display for AsyncJobStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
