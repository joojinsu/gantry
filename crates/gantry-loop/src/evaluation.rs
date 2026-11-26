use gantry_domain::{
    EvaluationVerdict, GraphRunId, GraphRunStatus, MissionStatus, TaskId, TaskStatus,
    ValidationStatus,
};
use serde::{Deserialize, Serialize};

use crate::retry_safety::{RetrySafetyAssessment, RetrySafetyDecision};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationInput {
    pub run_id: Option<GraphRunId>,
    pub run_status: Option<GraphRunStatus>,
    pub graph_error_code: Option<String>,
    pub graph_error_message: Option<String>,
    pub validator_status: Option<ValidationStatus>,
    pub validator_report_digest: Option<String>,
    pub task_id: TaskId,
    pub attempt_no: u32,
    pub task_max_attempts: u32,
    pub mission_retry_budget: u32,
    pub mission_retries_used: u32,
    pub has_remaining_tasks: bool,
    pub retry_safety: RetrySafetyAssessment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationDecision {
    pub verdict: EvaluationVerdict,
    pub reason_code: String,
    pub summary: String,
    pub retry_allowed: bool,
    pub retry_reason: String,
    pub stage: String,
    pub next_task_status: TaskStatus,
    pub next_mission_status: MissionStatus,
}

/// Deterministic Loop `Evaluating` phase transition function (§7.2, §7.3).
pub fn evaluate_task_attempt(input: &EvaluationInput) -> EvaluationDecision {
    let Some(_run_id) = &input.run_id else {
        return EvaluationDecision {
            verdict: EvaluationVerdict::EscalationRequired,
            reason_code: "MISSING_GRAPH_RUN".to_string(),
            summary: "Task attempt has no linked GraphRun record".to_string(),
            retry_allowed: false,
            retry_reason: "Cannot retry without valid GraphRun evidence".to_string(),
            stage: "Executing".to_string(),
            next_task_status: TaskStatus::Blocked,
            next_mission_status: MissionStatus::Blocked,
        };
    };

    let Some(run_status) = input.run_status else {
        return EvaluationDecision {
            verdict: EvaluationVerdict::EscalationRequired,
            reason_code: "MISSING_GRAPH_RUN_STATUS".to_string(),
            summary: "Linked GraphRun is missing authoritative status".to_string(),
            retry_allowed: false,
            retry_reason: "Unknown GraphRun state requires intervention".to_string(),
            stage: "Executing".to_string(),
            next_task_status: TaskStatus::Blocked,
            next_mission_status: MissionStatus::Blocked,
        };
    };

    match run_status {
        GraphRunStatus::WaitingApproval => EvaluationDecision {
            verdict: EvaluationVerdict::EscalationRequired,
            reason_code: "GRAPH_WAITING_APPROVAL".to_string(),
            summary: "GraphRun paused at ApprovalGate; explicit approval is required".to_string(),
            retry_allowed: false,
            retry_reason: input.retry_safety.reason.clone(),
            stage: "Executing".to_string(),
            next_task_status: TaskStatus::Blocked,
            next_mission_status: MissionStatus::Blocked,
        },
        GraphRunStatus::NeedsIntervention => EvaluationDecision {
            verdict: EvaluationVerdict::EscalationRequired,
            reason_code: "GRAPH_NEEDS_INTERVENTION".to_string(),
            summary: "GraphRun entered NeedsIntervention; operator recovery required".to_string(),
            retry_allowed: false,
            retry_reason: input.retry_safety.reason.clone(),
            stage: "Executing".to_string(),
            next_task_status: TaskStatus::Blocked,
            next_mission_status: MissionStatus::Blocked,
        },
        GraphRunStatus::Cancelled | GraphRunStatus::Cancelling => EvaluationDecision {
            verdict: EvaluationVerdict::TerminalFailure,
            reason_code: "GRAPH_CANCELLED".to_string(),
            summary: "GraphRun was cancelled".to_string(),
            retry_allowed: false,
            retry_reason: "Cancelled execution is not eligible for retry".to_string(),
            stage: "Cancelled".to_string(),
            next_task_status: TaskStatus::Cancelled,
            next_mission_status: MissionStatus::Cancelled,
        },
        GraphRunStatus::Succeeded => match input.validator_status {
            None => EvaluationDecision {
                verdict: EvaluationVerdict::TerminalFailure,
                reason_code: "MISSING_VALIDATOR_RESULT".to_string(),
                summary: "Authoritative ValidatorPort result is missing after GraphRun succeeded"
                    .to_string(),
                retry_allowed: false,
                retry_reason: "Missing validation evidence cannot yield Pass or auto-retry"
                    .to_string(),
                stage: "Validating".to_string(),
                next_task_status: TaskStatus::Failed,
                next_mission_status: MissionStatus::Failed,
            },
            Some(ValidationStatus::Pass | ValidationStatus::Warn) => EvaluationDecision {
                verdict: EvaluationVerdict::Pass,
                reason_code: "VALIDATION_PASSED".to_string(),
                summary: format!(
                    "Task {} attempt {} succeeded and passed authoritative validation ({:?})",
                    input.task_id,
                    input.attempt_no,
                    input.validator_status.unwrap_or(ValidationStatus::Pass)
                ),
                retry_allowed: false,
                retry_reason: "Task completed successfully".to_string(),
                stage: "Evaluating".to_string(),
                next_task_status: TaskStatus::Completed,
                next_mission_status: if input.has_remaining_tasks {
                    MissionStatus::Executing
                } else {
                    MissionStatus::Completed
                },
            },
            Some(ValidationStatus::Fail) => {
                if input.retry_safety.decision == RetrySafetyDecision::RequiresIntervention {
                    EvaluationDecision {
                        verdict: EvaluationVerdict::EscalationRequired,
                        reason_code: input.retry_safety.reason_code.clone(),
                        summary: format!(
                            "Validation failed after non-idempotent or uncertain side effects: {}",
                            input.retry_safety.reason
                        ),
                        retry_allowed: false,
                        retry_reason: input.retry_safety.reason.clone(),
                        stage: "Validating".to_string(),
                        next_task_status: TaskStatus::Blocked,
                        next_mission_status: MissionStatus::Blocked,
                    }
                } else {
                    EvaluationDecision {
                        verdict: EvaluationVerdict::TerminalFailure,
                        reason_code: "VALIDATION_FAILED".to_string(),
                        summary: "Authoritative validation returned Fail".to_string(),
                        retry_allowed: false,
                        retry_reason: "Deterministic validation failure is not auto-retried"
                            .to_string(),
                        stage: "Validating".to_string(),
                        next_task_status: TaskStatus::Failed,
                        next_mission_status: MissionStatus::Failed,
                    }
                }
            }
        },
        GraphRunStatus::Failed => {
            if input.graph_error_code.as_deref() == Some("BudgetExceeded") {
                return EvaluationDecision {
                    verdict: EvaluationVerdict::TerminalFailure,
                    reason_code: "BudgetExceeded".to_string(),
                    summary: input
                        .graph_error_message
                        .clone()
                        .unwrap_or_else(|| "Graph budget exceeded".to_string()),
                    retry_allowed: false,
                    retry_reason: "BudgetExceeded is terminal for automatic retry".to_string(),
                    stage: "Executing".to_string(),
                    next_task_status: TaskStatus::Failed,
                    next_mission_status: MissionStatus::Failed,
                };
            }

            match input.retry_safety.decision {
                RetrySafetyDecision::SafeToRetry => {
                    let task_budget_ok = input.attempt_no < input.task_max_attempts;
                    let mission_budget_ok = input.mission_retries_used < input.mission_retry_budget;
                    if task_budget_ok && mission_budget_ok {
                        EvaluationDecision {
                            verdict: EvaluationVerdict::RetryableFailure,
                            reason_code: input
                                .graph_error_code
                                .clone()
                                .unwrap_or_else(|| "TRANSIENT_FAILURE".to_string()),
                            summary: format!(
                                "Task {} attempt {} failed safely ({}); retry permitted ({})",
                                input.task_id,
                                input.attempt_no,
                                input
                                    .graph_error_code
                                    .as_deref()
                                    .unwrap_or("TRANSIENT_FAILURE"),
                                input.retry_safety.reason_code
                            ),
                            retry_allowed: true,
                            retry_reason: input.retry_safety.reason.clone(),
                            stage: "Evaluating".to_string(),
                            next_task_status: TaskStatus::Retrying,
                            next_mission_status: MissionStatus::Retrying,
                        }
                    } else {
                        let exhaustion_reason = if !task_budget_ok {
                            format!(
                                "Task max_attempts budget exhausted ({}/{})",
                                input.attempt_no, input.task_max_attempts
                            )
                        } else {
                            format!(
                                "Mission retry_budget exhausted ({}/{})",
                                input.mission_retries_used, input.mission_retry_budget
                            )
                        };
                        EvaluationDecision {
                            verdict: EvaluationVerdict::TerminalFailure,
                            reason_code: "RETRY_BUDGET_EXHAUSTED".to_string(),
                            summary: exhaustion_reason.clone(),
                            retry_allowed: false,
                            retry_reason: exhaustion_reason,
                            stage: "Evaluating".to_string(),
                            next_task_status: TaskStatus::Failed,
                            next_mission_status: MissionStatus::Failed,
                        }
                    }
                }
                RetrySafetyDecision::RequiresIntervention => EvaluationDecision {
                    verdict: EvaluationVerdict::EscalationRequired,
                    reason_code: input.retry_safety.reason_code.clone(),
                    summary: input.retry_safety.reason.clone(),
                    retry_allowed: false,
                    retry_reason: input.retry_safety.reason.clone(),
                    stage: "Evaluating".to_string(),
                    next_task_status: TaskStatus::Blocked,
                    next_mission_status: MissionStatus::Blocked,
                },
                RetrySafetyDecision::NotRetryable => EvaluationDecision {
                    verdict: EvaluationVerdict::TerminalFailure,
                    reason_code: input
                        .graph_error_code
                        .clone()
                        .unwrap_or_else(|| input.retry_safety.reason_code.clone()),
                    summary: input
                        .graph_error_message
                        .clone()
                        .unwrap_or_else(|| input.retry_safety.reason.clone()),
                    retry_allowed: false,
                    retry_reason: input.retry_safety.reason.clone(),
                    stage: "Executing".to_string(),
                    next_task_status: TaskStatus::Failed,
                    next_mission_status: MissionStatus::Failed,
                },
            }
        }
        other => EvaluationDecision {
            verdict: EvaluationVerdict::EscalationRequired,
            reason_code: "INTERVENTION_NON_TERMINAL_GRAPH_RUN".to_string(),
            summary: format!("GraphRun stopped in non-terminal state {other:?}"),
            retry_allowed: false,
            retry_reason: "Non-terminal or ambiguous GraphRun requires recovery inspection"
                .to_string(),
            stage: "Executing".to_string(),
            next_task_status: TaskStatus::Blocked,
            next_mission_status: MissionStatus::Blocked,
        },
    }
}
