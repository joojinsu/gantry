use gantry_domain::{GraphRunId, GraphRunStatus, NodeExecutionStatus, SideEffectClass};
use serde::{Deserialize, Serialize};

/// Fail-closed retry safety classification before scheduling another Task / Graph attempt (§6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RetrySafetyDecision {
    SafeToRetry,
    RequiresIntervention,
    NotRetryable,
}

impl RetrySafetyDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SafeToRetry => "SafeToRetry",
            Self::RequiresIntervention => "RequiresIntervention",
            Self::NotRetryable => "NotRetryable",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "SafeToRetry" => Some(Self::SafeToRetry),
            "RequiresIntervention" => Some(Self::RequiresIntervention),
            "NotRetryable" => Some(Self::NotRetryable),
            _ => None,
        }
    }
}

/// Summary of one persisted node execution extracted from GraphRun evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSideEffectEvidence {
    pub node_id: String,
    pub status: NodeExecutionStatus,
    pub side_effect_class: Option<SideEffectClass>,
    pub is_idempotent: bool,
    pub error_code: Option<String>,
}

/// Summary of one persisted tool invocation extracted from GraphRun evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInvocationEvidence {
    pub tool_id: String,
    pub tool_version: String,
    pub side_effect_class: SideEffectClass,
    pub is_idempotent: bool,
    pub exit_code: Option<i32>,
}

/// Complete durable evidence examined by `assess_retry_safety`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrySafetyEvidence {
    pub run_id: Option<GraphRunId>,
    pub run_status: Option<GraphRunStatus>,
    pub error_code: Option<String>,
    /// True only when snapshot, node executions, tool invocations, checkpoints, and journal loaded cleanly.
    pub evidence_complete: bool,
    pub node_executions: Vec<NodeSideEffectEvidence>,
    pub tool_invocations: Vec<ToolInvocationEvidence>,
    /// Node IDs having a `NodeIntent` journal entry without matching completion/failure for a non-idempotent node.
    pub incomplete_non_idempotent_intents: Vec<String>,
    pub needs_intervention: bool,
    pub waiting_approval: bool,
    pub budget_exceeded: bool,
    pub cancelled: bool,
    pub validation_failed: bool,
    pub policy_or_approval_denied: bool,
}

/// Deterministic retry-safety assessment persisted before any Task retry attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrySafetyAssessment {
    pub decision: RetrySafetyDecision,
    pub reason_code: String,
    pub reason: String,
    pub non_idempotent_effect_observed: bool,
    pub incomplete_non_idempotent_intent_observed: bool,
}

/// Returns true only for known transient failure codes eligible for bounded retry when safe.
pub fn is_retryable_error_code(code: &str) -> bool {
    matches!(
        code,
        "TOOL_TRANSIENT_FAILURE"
            | "TOOL_TIMEOUT"
            | "NODE_TIMEOUT"
            | "PROVIDER_TRANSIENT"
            | "PROVIDER_TIMEOUT"
            | "PROVIDER_RATE_LIMITED"
            | "TRANSIENT_FAILURE"
            | "PRE_SIDE_EFFECT_TRANSIENT"
    )
}

fn is_policy_or_schema_denial_code(code: &str) -> bool {
    matches!(
        code,
        "TOOL_PERMISSION_DENIED"
            | "AGENT_TOOL_PROPOSAL_DENIED"
            | "APPROVAL_DENIED"
            | "TOOL_UNAVAILABLE"
            | "TOOL_NOT_REGISTERED"
            | "TOOL_INPUT_SCHEMA_INVALID"
            | "TOOL_OUTPUT_SCHEMA_INVALID"
            | "TOOL_OUTPUT_TOO_LARGE"
    )
}

/// Derives a strictly fail-closed `RetrySafetyAssessment` from persisted GraphRun evidence (§6.2).
/// Unknown, corrupt, or incomplete evidence ALWAYS resolves to `RequiresIntervention`.
pub fn assess_retry_safety(ev: &RetrySafetyEvidence) -> RetrySafetyAssessment {
    let running_non_idempotent_node = ev
        .node_executions
        .iter()
        .any(|n| !n.is_idempotent && n.status == NodeExecutionStatus::Running);
    let incomplete_intent_observed =
        !ev.incomplete_non_idempotent_intents.is_empty() || running_non_idempotent_node;

    // A non-idempotent side effect may have occurred if a non-idempotent tool invocation row was recorded
    // OR a non-idempotent node reached Succeeded (outside ReadOnly).
    let non_idempotent_tool_invoked = ev.tool_invocations.iter().any(|t| !t.is_idempotent);
    let non_idempotent_node_succeeded = ev.node_executions.iter().any(|n| {
        !n.is_idempotent
            && n.status == NodeExecutionStatus::Succeeded
            && !matches!(n.side_effect_class, Some(SideEffectClass::ReadOnly))
    });
    let non_idempotent_effect_observed =
        non_idempotent_tool_invoked || non_idempotent_node_succeeded;

    // 1. Missing or corrupt durable evidence MUST fail closed as RequiresIntervention.
    let (Some(_run_id), Some(run_status)) = (&ev.run_id, ev.run_status) else {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::RequiresIntervention,
            reason_code: "INTERVENTION_EVIDENCE_INCOMPLETE".to_string(),
            reason: "GraphRun identifier or status evidence is missing".to_string(),
            non_idempotent_effect_observed,
            incomplete_non_idempotent_intent_observed: incomplete_intent_observed,
        };
    };
    if !ev.evidence_complete {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::RequiresIntervention,
            reason_code: "INTERVENTION_EVIDENCE_INCOMPLETE".to_string(),
            reason: "Durable GraphRun journal, checkpoint, or invocation evidence is incomplete or corrupt".to_string(),
            non_idempotent_effect_observed,
            incomplete_non_idempotent_intent_observed: incomplete_intent_observed,
        };
    }

    // 2. Explicit NeedsIntervention or incomplete non-idempotent NodeIntent blocks automatic replay.
    if ev.needs_intervention || run_status == GraphRunStatus::NeedsIntervention {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::RequiresIntervention,
            reason_code: "INTERVENTION_GRAPH_NEEDS_INTERVENTION".to_string(),
            reason: "GraphRun requires operator intervention; whole-Task replay is blocked"
                .to_string(),
            non_idempotent_effect_observed,
            incomplete_non_idempotent_intent_observed: incomplete_intent_observed,
        };
    }
    if incomplete_intent_observed {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::RequiresIntervention,
            reason_code: "INTERVENTION_INCOMPLETE_NON_IDEMPOTENT_INTENT".to_string(),
            reason: format!(
                "Incomplete non-idempotent NodeIntent detected ({}); cannot safely replay Task",
                ev.incomplete_non_idempotent_intents.join(", ")
            ),
            non_idempotent_effect_observed,
            incomplete_non_idempotent_intent_observed: true,
        };
    }

    // 3. Explicit wait / cancel conditions are not automatic retry failures.
    if ev.waiting_approval || run_status == GraphRunStatus::WaitingApproval {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::NotRetryable,
            reason_code: "NOT_RETRYABLE_WAITING_APPROVAL".to_string(),
            reason: "GraphRun is WaitingApproval; explicit GrantApproval/DenyApproval is required"
                .to_string(),
            non_idempotent_effect_observed,
            incomplete_non_idempotent_intent_observed: false,
        };
    }
    if ev.cancelled
        || matches!(
            run_status,
            GraphRunStatus::Cancelled | GraphRunStatus::Cancelling
        )
    {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::NotRetryable,
            reason_code: "NOT_RETRYABLE_CANCELLED".to_string(),
            reason: "GraphRun was cancelled; cancelled runs cannot be auto-retried".to_string(),
            non_idempotent_effect_observed,
            incomplete_non_idempotent_intent_observed: false,
        };
    }

    // 4. Prior non-idempotent effect already executed -> blind whole-Task replay is unsafe.
    if non_idempotent_effect_observed {
        let (reason_code, reason) = if ev.validation_failed {
            (
                "INTERVENTION_VALIDATION_FAILED_AFTER_SIDE_EFFECT".to_string(),
                "Authoritative validation failed after non-idempotent side effect occurred; manual review or compensation is required".to_string(),
            )
        } else {
            (
                "INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED".to_string(),
                "Non-idempotent Tool invocation already executed in this GraphRun; blind whole-Task replay is forbidden".to_string(),
            )
        };
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::RequiresIntervention,
            reason_code,
            reason,
            non_idempotent_effect_observed: true,
            incomplete_non_idempotent_intent_observed: false,
        };
    }

    let err_code = ev.error_code.as_deref().unwrap_or("");

    // 5. Budget exhaustion and M03-HARDEN-01 non-idempotent retry denials are strictly non-retryable.
    if ev.budget_exceeded || err_code == "BudgetExceeded" {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::NotRetryable,
            reason_code: "NOT_RETRYABLE_BUDGET_EXCEEDED".to_string(),
            reason: "Graph budget exhaustion (BudgetExceeded) is terminal for automatic retry"
                .to_string(),
            non_idempotent_effect_observed: false,
            incomplete_non_idempotent_intent_observed: false,
        };
    }
    if err_code == "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE" {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::NotRetryable,
            reason_code: "NOT_RETRYABLE_NON_IDEMPOTENT_RETRY_UNSAFE".to_string(),
            reason: "M03-HARDEN-01 blocked unsafe non-idempotent tool retry; whole-Task retry will not bypass".to_string(),
            non_idempotent_effect_observed: false,
            incomplete_non_idempotent_intent_observed: false,
        };
    }

    // 6. Policy, approval, and contract denials are non-retryable.
    if ev.policy_or_approval_denied || is_policy_or_schema_denial_code(err_code) {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::NotRetryable,
            reason_code: "NOT_RETRYABLE_POLICY_OR_APPROVAL_DENIED".to_string(),
            reason: format!(
                "Policy, permission, or schema contract denial ({err_code}) cannot be auto-retried"
            ),
            non_idempotent_effect_observed: false,
            incomplete_non_idempotent_intent_observed: false,
        };
    }

    // 7. Validation failure even on read-only runs is non-retryable deterministic contract failure.
    if ev.validation_failed {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::NotRetryable,
            reason_code: "NOT_RETRYABLE_VALIDATION_FAILURE".to_string(),
            reason: "Authoritative validation failed; deterministic failure requires plan/workspace adjustment rather than automatic retry".to_string(),
            non_idempotent_effect_observed: false,
            incomplete_non_idempotent_intent_observed: false,
        };
    }

    // 8. Only when GraphRun failed with an explicitly retryable transient code AND zero non-idempotent effects/intents occurred.
    if run_status == GraphRunStatus::Failed && is_retryable_error_code(err_code) {
        let had_any_non_idempotent_config = ev.node_executions.iter().any(|n| !n.is_idempotent);
        let reason_code = if had_any_non_idempotent_config {
            "SAFE_PRE_SIDE_EFFECT_FAILURE".to_string()
        } else {
            "SAFE_IDEMPOTENT_ONLY".to_string()
        };
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::SafeToRetry,
            reason_code,
            reason: format!(
                "Transient failure ({err_code}) occurred cleanly with zero non-idempotent side effects or incomplete intents"
            ),
            non_idempotent_effect_observed: false,
            incomplete_non_idempotent_intent_observed: false,
        };
    }

    // 9. Active, interrupted, or ambiguous run status cannot be safely retried.
    if matches!(
        run_status,
        GraphRunStatus::Created
            | GraphRunStatus::Queued
            | GraphRunStatus::Running
            | GraphRunStatus::Interrupted
            | GraphRunStatus::Recovering
    ) {
        return RetrySafetyAssessment {
            decision: RetrySafetyDecision::RequiresIntervention,
            reason_code: "INTERVENTION_ACTIVE_OR_AMBIGUOUS_RUN".to_string(),
            reason: format!(
                "GraphRun is in non-terminal/ambiguous state {:?}; inspect recovery first",
                run_status
            ),
            non_idempotent_effect_observed: false,
            incomplete_non_idempotent_intent_observed: false,
        };
    }

    RetrySafetyAssessment {
        decision: RetrySafetyDecision::NotRetryable,
        reason_code: "NOT_RETRYABLE_TERMINAL_ERROR".to_string(),
        reason: if err_code.is_empty() {
            format!(
                "GraphRun status {:?} is not eligible for automatic retry",
                run_status
            )
        } else {
            format!("Error '{err_code}' is not classified as retryable")
        },
        non_idempotent_effect_observed: false,
        incomplete_non_idempotent_intent_observed: false,
    }
}
