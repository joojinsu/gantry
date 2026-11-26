use serde::{Deserialize, Serialize};
use std::fmt;

use crate::error::{DomainError, DomainResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectStatus {
    Active,
    Archived,
}

impl ProjectStatus {
    pub fn transition_to(self, next: Self) -> DomainResult<Self> {
        match (self, next) {
            (Self::Active, Self::Archived) | (Self::Archived, Self::Active) => Ok(next),
            _ => Err(DomainError::InvalidTransition {
                entity: "Project",
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            }),
        }
    }
}

/// Engineering Loop Mission lifecycle (docs/architecture/domain-and-data-model.md Diagram 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MissionStatus {
    Requested,
    Analyzing,
    Planning,
    Executing,
    Validating,
    Evaluating,
    Retrying,
    Blocked,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl MissionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "Requested",
            Self::Analyzing => "Analyzing",
            Self::Planning => "Planning",
            Self::Executing => "Executing",
            Self::Validating => "Validating",
            Self::Evaluating => "Evaluating",
            Self::Retrying => "Retrying",
            Self::Blocked => "Blocked",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Requested" => Some(Self::Requested),
            "Analyzing" => Some(Self::Analyzing),
            "Planning" => Some(Self::Planning),
            "Executing" => Some(Self::Executing),
            "Validating" => Some(Self::Validating),
            "Evaluating" => Some(Self::Evaluating),
            "Retrying" => Some(Self::Retrying),
            "Blocked" => Some(Self::Blocked),
            "Paused" => Some(Self::Paused),
            "Completed" => Some(Self::Completed),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn is_resumable(self) -> bool {
        matches!(
            self,
            Self::Requested
                | Self::Analyzing
                | Self::Planning
                | Self::Executing
                | Self::Validating
                | Self::Evaluating
                | Self::Retrying
                | Self::Blocked
                | Self::Paused
        )
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        use MissionStatus::*;
        matches!(
            (self, next),
            (Requested, Analyzing | Cancelled)
                | (Analyzing, Planning | Blocked | Paused | Failed | Cancelled)
                | (Planning, Executing | Blocked | Paused | Failed | Cancelled)
                | (
                    Executing,
                    Validating | Evaluating | Blocked | Paused | Failed | Cancelled
                )
                | (
                    Validating,
                    Evaluating | Blocked | Paused | Failed | Cancelled
                )
                | (
                    Evaluating,
                    Executing | Completed | Retrying | Blocked | Paused | Failed | Cancelled
                )
                | (
                    Retrying,
                    Planning | Executing | Blocked | Paused | Failed | Cancelled
                )
                | (Blocked, Planning | Executing | Paused | Failed | Cancelled)
                | (
                    Paused,
                    Analyzing
                        | Planning
                        | Executing
                        | Validating
                        | Evaluating
                        | Retrying
                        | Blocked
                        | Cancelled
                )
        )
    }

    pub fn transition_to(self, next: Self) -> DomainResult<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition {
                entity: "Mission",
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TaskStatus {
    Pending,
    Queued,
    Running,
    Validating,
    Retrying,
    Blocked,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Validating => "Validating",
            Self::Retrying => "Retrying",
            Self::Blocked => "Blocked",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Pending" => Some(Self::Pending),
            "Queued" => Some(Self::Queued),
            "Running" => Some(Self::Running),
            "Validating" => Some(Self::Validating),
            "Retrying" => Some(Self::Retrying),
            "Blocked" => Some(Self::Blocked),
            "Completed" => Some(Self::Completed),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn is_resumable(self) -> bool {
        !self.is_terminal()
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        use TaskStatus::*;
        matches!(
            (self, next),
            (Pending, Queued | Cancelled)
                | (Queued, Running | Blocked | Failed | Cancelled)
                | (
                    Running,
                    Validating | Retrying | Blocked | Failed | Cancelled
                )
                | (
                    Validating,
                    Completed | Retrying | Blocked | Failed | Cancelled
                )
                | (Retrying, Queued | Running | Blocked | Failed | Cancelled)
                | (Blocked, Queued | Running | Failed | Cancelled)
        )
    }

    pub fn transition_to(self, next: Self) -> DomainResult<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition {
                entity: "Task",
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            })
        }
    }
}

/// Graph Run lifecycle (Diagram 7 + REV-07 `NeedsIntervention`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GraphRunStatus {
    Created,
    Queued,
    Running,
    WaitingApproval,
    Cancelling,
    Interrupted,
    Recovering,
    /// REV-07: Explicit intervention state when recovery hits a non-idempotent / ambiguous step.
    NeedsIntervention,
    Succeeded,
    Failed,
    Cancelled,
}

impl GraphRunStatus {
    pub fn is_completed(self) -> bool {
        matches!(self, Self::Succeeded)
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::WaitingApproval => "WaitingApproval",
            Self::Cancelling => "Cancelling",
            Self::Interrupted => "Interrupted",
            Self::Recovering => "Recovering",
            Self::NeedsIntervention => "NeedsIntervention",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Created" => Some(Self::Created),
            "Queued" => Some(Self::Queued),
            "Running" => Some(Self::Running),
            "WaitingApproval" => Some(Self::WaitingApproval),
            "Cancelling" => Some(Self::Cancelling),
            "Interrupted" => Some(Self::Interrupted),
            "Recovering" => Some(Self::Recovering),
            "NeedsIntervention" => Some(Self::NeedsIntervention),
            "Succeeded" => Some(Self::Succeeded),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        use GraphRunStatus::*;
        matches!(
            (self, next),
            (Created, Queued | Failed | Cancelled)
                | (Queued, Running | Failed | Cancelled)
                | (
                    Running,
                    WaitingApproval | Cancelling | Interrupted | Succeeded | Failed
                )
                | (WaitingApproval, Running | Failed | Cancelled)
                | (Cancelling, Cancelled)
                | (Interrupted, Recovering | Cancelled)
                | (Recovering, Running | NeedsIntervention | Failed | Cancelled)
                | (NeedsIntervention, Running | Failed | Cancelled)
        )
    }

    pub fn transition_to(self, next: Self) -> DomainResult<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition {
                entity: "GraphRun",
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeExecutionStatus {
    Queued,
    Running,
    WaitingApproval,
    Succeeded,
    Failed,
    Cancelled,
    Skipped,
}

impl NodeExecutionStatus {
    pub fn can_transition_to(self, next: Self) -> bool {
        use NodeExecutionStatus::*;
        matches!(
            (self, next),
            (Queued, Running | Skipped | Cancelled)
                | (Running, WaitingApproval | Succeeded | Failed | Cancelled)
                | (WaitingApproval, Running | Cancelled)
        )
    }

    pub fn transition_to(self, next: Self) -> DomainResult<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition {
                entity: "NodeExecution",
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            })
        }
    }
}

/// REV-06: Origin of a Harness ChangeRequest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeOrigin {
    DirectEdit,
    AiNaturalLanguage,
    Rollback,
}

/// REV-06: Explicit distinction between direct user commits and explicit approval gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApprovalMode {
    DirectUserCommit,
    ExplicitGate,
}

/// Harness ChangeRequest lifecycle (Diagram 8 + REV-06: explicitly excludes `Drafting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeRequestStatus {
    Requested,
    Planning,
    Planned,
    Validating,
    ValidationFailed,
    PendingApproval,
    Approved,
    Applying,
    StaleConflict,
    Applied,
    Rejected,
    Expired,
    RolledBack,
}

impl ChangeRequestStatus {
    pub fn can_transition_to(self, next: Self) -> bool {
        use ChangeRequestStatus::*;
        matches!(
            (self, next),
            (Requested, Planning | Planned | Rejected)
                | (Planning, Planned | Rejected)
                | (Planned, Planning | Validating | Rejected)
                | (Validating, ValidationFailed | PendingApproval)
                | (ValidationFailed, Planning | Planned | Rejected)
                | (
                    PendingApproval,
                    Planning | Planned | Approved | Rejected | Expired
                )
                | (Approved, Applying | Planning | Planned | Rejected | Expired)
                | (Applying, StaleConflict | Applied | RolledBack)
                | (StaleConflict, Planning | Planned | Rejected)
        )
    }

    pub fn transition_to(self, next: Self) -> DomainResult<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition {
                entity: "ChangeRequest",
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            })
        }
    }
}

impl fmt::Display for ChangeRequestStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApprovalRequestStatus {
    Pending,
    Approved,
    Rejected,
    Expired,
    Cancelled,
}

impl ApprovalRequestStatus {
    pub fn can_transition_to(self, next: Self) -> bool {
        use ApprovalRequestStatus::*;
        matches!(
            (self, next),
            (Pending, Approved | Rejected | Expired | Cancelled)
        )
    }

    pub fn transition_to(self, next: Self) -> DomainResult<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition {
                entity: "ApprovalRequest",
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ApprovalRequestStatus, ChangeRequestStatus, GraphRunStatus, MissionStatus,
        NodeExecutionStatus, TaskStatus,
    };

    #[test]
    fn mission_lifecycle_valid_and_invalid_transitions() {
        let s = MissionStatus::Requested
            .transition_to(MissionStatus::Analyzing)
            .and_then(|s| s.transition_to(MissionStatus::Planning))
            .and_then(|s| s.transition_to(MissionStatus::Executing))
            .and_then(|s| s.transition_to(MissionStatus::Validating))
            .and_then(|s| s.transition_to(MissionStatus::Evaluating))
            .and_then(|s| s.transition_to(MissionStatus::Completed))
            .expect("valid happy path");
        assert_eq!(s, MissionStatus::Completed);

        assert!(MissionStatus::Completed
            .transition_to(MissionStatus::Executing)
            .is_err());
        assert!(MissionStatus::Requested
            .transition_to(MissionStatus::Completed)
            .is_err());

        // F04-03: Explicit task retry from Paused resumes through Retrying -> Executing.
        let paused_retry = MissionStatus::Executing
            .transition_to(MissionStatus::Paused)
            .and_then(|s| s.transition_to(MissionStatus::Retrying))
            .and_then(|s| s.transition_to(MissionStatus::Executing))
            .expect("Paused -> Retrying -> Executing allowed");
        assert_eq!(paused_retry, MissionStatus::Executing);

        // Negative: Paused cannot bypass execution/completion gates; terminal states remain locked.
        assert!(MissionStatus::Paused
            .transition_to(MissionStatus::Requested)
            .is_err());
        assert!(MissionStatus::Paused
            .transition_to(MissionStatus::Completed)
            .is_err());
        assert!(MissionStatus::Paused
            .transition_to(MissionStatus::Failed)
            .is_err());
        assert!(MissionStatus::Completed
            .transition_to(MissionStatus::Retrying)
            .is_err());
        assert!(MissionStatus::Failed
            .transition_to(MissionStatus::Retrying)
            .is_err());
        assert!(MissionStatus::Cancelled
            .transition_to(MissionStatus::Retrying)
            .is_err());
    }

    #[test]
    fn graph_run_supports_rev07_needs_intervention_transitions() {
        let recovering = GraphRunStatus::Created
            .transition_to(GraphRunStatus::Queued)
            .and_then(|s| s.transition_to(GraphRunStatus::Running))
            .and_then(|s| s.transition_to(GraphRunStatus::Interrupted))
            .and_then(|s| s.transition_to(GraphRunStatus::Recovering))
            .expect("reach recovering");

        let intervention = recovering
            .transition_to(GraphRunStatus::NeedsIntervention)
            .expect("Recovering -> NeedsIntervention");

        assert_eq!(
            intervention
                .transition_to(GraphRunStatus::Running)
                .expect("NeedsIntervention -> Running"),
            GraphRunStatus::Running
        );
        assert_eq!(
            intervention
                .transition_to(GraphRunStatus::Failed)
                .expect("NeedsIntervention -> Failed"),
            GraphRunStatus::Failed
        );
        assert_eq!(
            intervention
                .transition_to(GraphRunStatus::Cancelled)
                .expect("NeedsIntervention -> Cancelled"),
            GraphRunStatus::Cancelled
        );

        assert!(GraphRunStatus::Running
            .transition_to(GraphRunStatus::NeedsIntervention)
            .is_err());
        assert!(GraphRunStatus::Succeeded
            .transition_to(GraphRunStatus::Running)
            .is_err());
    }

    #[test]
    fn change_request_lifecycle_excludes_drafting_and_enforces_flow() {
        // REV-06: "Drafting" must not deserialize into ChangeRequestStatus.
        assert!(serde_json::from_str::<ChangeRequestStatus>("\"Drafting\"").is_err());

        let applied = ChangeRequestStatus::Requested
            .transition_to(ChangeRequestStatus::Planning)
            .and_then(|s| s.transition_to(ChangeRequestStatus::Planned))
            .and_then(|s| s.transition_to(ChangeRequestStatus::Validating))
            .and_then(|s| s.transition_to(ChangeRequestStatus::PendingApproval))
            .and_then(|s| s.transition_to(ChangeRequestStatus::Approved))
            .and_then(|s| s.transition_to(ChangeRequestStatus::Applying))
            .and_then(|s| s.transition_to(ChangeRequestStatus::Applied))
            .expect("valid change lifecycle");
        assert_eq!(applied, ChangeRequestStatus::Applied);

        // Cannot bypass validation or approval.
        assert!(ChangeRequestStatus::Planned
            .transition_to(ChangeRequestStatus::Approved)
            .is_err());
        assert!(ChangeRequestStatus::PendingApproval
            .transition_to(ChangeRequestStatus::Applying)
            .is_err());
    }

    #[test]
    fn approval_task_and_node_transitions_enforce_terminal_states() {
        assert_eq!(
            ApprovalRequestStatus::Pending
                .transition_to(ApprovalRequestStatus::Approved)
                .expect("approve"),
            ApprovalRequestStatus::Approved
        );
        assert!(ApprovalRequestStatus::Approved
            .transition_to(ApprovalRequestStatus::Rejected)
            .is_err());

        assert!(TaskStatus::Pending
            .transition_to(TaskStatus::Queued)
            .and_then(|s| s.transition_to(TaskStatus::Running))
            .is_ok());
        assert!(TaskStatus::Completed
            .transition_to(TaskStatus::Running)
            .is_err());

        assert!(NodeExecutionStatus::Queued
            .transition_to(NodeExecutionStatus::Running)
            .and_then(|s| s.transition_to(NodeExecutionStatus::Succeeded))
            .is_ok());
        assert!(NodeExecutionStatus::Succeeded
            .transition_to(NodeExecutionStatus::Failed)
            .is_err());
    }
}
