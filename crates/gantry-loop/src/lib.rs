//! Engineering Loop Core (Mission 04 + REV-01 Validating seam):
//! - Mission/Task deterministic planning (`planning`)
//! - Fail-closed cross-layer retry-safety assessment (`retry_safety`)
//! - Deterministic Loop evaluation & transition policy (`evaluation`)
//! - Shared authoritative `ValidatorPort` integration (`validating`)

pub mod evaluation;
pub mod planning;
pub mod retry_safety;
pub mod validating;

use gantry_domain::{HarnessSnapshotId, MissionId, MissionStatus, ProjectId};
use serde::{Deserialize, Serialize};

pub use evaluation::{evaluate_task_attempt, EvaluationDecision, EvaluationInput};
pub use planning::{
    build_and_validate_mission_plan, DeterministicMissionPlanner, FrozenMissionPlan,
    MissionExecutionPolicy, MissionPlannerPort, PlannedTaskSpec,
};
pub use retry_safety::{
    assess_retry_safety, is_retryable_error_code, NodeSideEffectEvidence, RetrySafetyAssessment,
    RetrySafetyDecision, RetrySafetyEvidence, ToolInvocationEvidence,
};
pub use validating::{LoopValidatingRunner, LoopValidationInput, LoopValidationOutcome};

/// Foundational Mission header contract referencing an immutable Harness snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionDescriptor {
    pub mission_id: MissionId,
    pub project_id: ProjectId,
    pub snapshot_id: HarnessSnapshotId,
    pub title: String,
    pub status: MissionStatus,
    pub retry_budget: u32,
}

impl MissionDescriptor {
    pub fn new_requested(
        project_id: ProjectId,
        snapshot_id: HarnessSnapshotId,
        title: impl Into<String>,
        retry_budget: u32,
    ) -> Self {
        Self {
            mission_id: MissionId::new(),
            project_id,
            snapshot_id,
            title: title.into(),
            status: MissionStatus::Requested,
            retry_budget,
        }
    }
}

#[cfg(test)]
mod tests {
    use gantry_domain::{
        EvaluationVerdict, GraphRunId, GraphRunStatus, HarnessSnapshotId, MissionId, MissionStatus,
        NodeExecutionStatus, PlanOrigin, ProjectId, SideEffectClass, TaskId, TaskStatus,
        ValidationStatus,
    };

    use super::*;

    fn sample_evidence(status: GraphRunStatus, error_code: Option<&str>) -> RetrySafetyEvidence {
        RetrySafetyEvidence {
            run_id: Some(GraphRunId::parse("run_test-1").unwrap()),
            run_status: Some(status),
            error_code: error_code.map(ToString::to_string),
            evidence_complete: true,
            node_executions: vec![],
            tool_invocations: vec![],
            incomplete_non_idempotent_intents: vec![],
            needs_intervention: false,
            waiting_approval: false,
            budget_exceeded: false,
            cancelled: false,
            validation_failed: false,
            policy_or_approval_denied: false,
        }
    }

    #[test]
    fn retry_safety_allows_only_clean_transient_failures_without_non_idempotent_effects() {
        let mut ev = sample_evidence(GraphRunStatus::Failed, Some("TOOL_TRANSIENT_FAILURE"));
        ev.node_executions.push(NodeSideEffectEvidence {
            node_id: "n_read".to_string(),
            status: NodeExecutionStatus::Failed,
            side_effect_class: Some(SideEffectClass::ReadOnly),
            is_idempotent: true,
            error_code: Some("TOOL_TRANSIENT_FAILURE".to_string()),
        });
        let a = assess_retry_safety(&ev);
        assert_eq!(a.decision, RetrySafetyDecision::SafeToRetry);
        assert_eq!(a.reason_code, "SAFE_IDEMPOTENT_ONLY");

        // Pre-side-effect transient failure before non-idempotent node reaches Succeeded is safe.
        let mut pre = sample_evidence(GraphRunStatus::Failed, Some("TOOL_TRANSIENT_FAILURE"));
        pre.node_executions.push(NodeSideEffectEvidence {
            node_id: "n_write".to_string(),
            status: NodeExecutionStatus::Failed,
            side_effect_class: Some(SideEffectClass::WorkspaceWrite),
            is_idempotent: false,
            error_code: Some("TOOL_TRANSIENT_FAILURE".to_string()),
        });
        let a_pre = assess_retry_safety(&pre);
        assert_eq!(a_pre.decision, RetrySafetyDecision::SafeToRetry);
        assert_eq!(a_pre.reason_code, "SAFE_PRE_SIDE_EFFECT_FAILURE");
    }

    #[test]
    fn retry_safety_fails_closed_on_unknown_corrupt_or_prior_non_idempotent_effect() {
        // Incomplete evidence -> RequiresIntervention
        let mut incomplete =
            sample_evidence(GraphRunStatus::Failed, Some("TOOL_TRANSIENT_FAILURE"));
        incomplete.evidence_complete = false;
        assert_eq!(
            assess_retry_safety(&incomplete).decision,
            RetrySafetyDecision::RequiresIntervention
        );

        // Prior non-idempotent tool invocation -> RequiresIntervention
        let mut after_write =
            sample_evidence(GraphRunStatus::Failed, Some("TOOL_TRANSIENT_FAILURE"));
        after_write.tool_invocations.push(ToolInvocationEvidence {
            tool_id: "gantry.mock.workspace_write".to_string(),
            tool_version: "1.0.0".to_string(),
            side_effect_class: SideEffectClass::WorkspaceWrite,
            is_idempotent: false,
            exit_code: Some(0),
        });
        assert_eq!(
            assess_retry_safety(&after_write).decision,
            RetrySafetyDecision::RequiresIntervention
        );

        // Incomplete non-idempotent NodeIntent -> RequiresIntervention
        let mut intent = sample_evidence(GraphRunStatus::Interrupted, None);
        intent
            .incomplete_non_idempotent_intents
            .push("write_node".to_string());
        assert_eq!(
            assess_retry_safety(&intent).decision,
            RetrySafetyDecision::RequiresIntervention
        );

        // BudgetExceeded, WaitingApproval, Cancelled, M03-HARDEN-01 -> NotRetryable
        assert_eq!(
            assess_retry_safety(&sample_evidence(
                GraphRunStatus::Failed,
                Some("BudgetExceeded")
            ))
            .decision,
            RetrySafetyDecision::NotRetryable
        );
        assert_eq!(
            assess_retry_safety(&sample_evidence(GraphRunStatus::WaitingApproval, None)).decision,
            RetrySafetyDecision::NotRetryable
        );
        assert_eq!(
            assess_retry_safety(&sample_evidence(GraphRunStatus::Cancelled, None)).decision,
            RetrySafetyDecision::NotRetryable
        );
        assert_eq!(
            assess_retry_safety(&sample_evidence(
                GraphRunStatus::Failed,
                Some("TOOL_NON_IDEMPOTENT_RETRY_UNSAFE")
            ))
            .decision,
            RetrySafetyDecision::NotRetryable
        );
    }

    #[test]
    fn evaluation_enforces_validator_requirement_retry_budget_and_verdict_mapping() {
        let tid = TaskId::parse("tsk_1").unwrap();
        let run_id = GraphRunId::parse("run_1").unwrap();

        // Missing validator on Succeeded GraphRun NEVER produces Pass
        let missing_val = evaluate_task_attempt(&EvaluationInput {
            run_id: Some(run_id.clone()),
            run_status: Some(GraphRunStatus::Succeeded),
            graph_error_code: None,
            graph_error_message: None,
            validator_status: None,
            validator_report_digest: None,
            task_id: tid.clone(),
            attempt_no: 1,
            task_max_attempts: 3,
            mission_retry_budget: 2,
            mission_retries_used: 0,
            has_remaining_tasks: false,
            retry_safety: assess_retry_safety(&sample_evidence(GraphRunStatus::Succeeded, None)),
        });
        assert_eq!(missing_val.verdict, EvaluationVerdict::TerminalFailure);
        assert!(!missing_val.retry_allowed);
        assert_eq!(missing_val.next_task_status, TaskStatus::Failed);

        // Clean transient failure within budgets -> RetryableFailure
        let ev_safe = sample_evidence(GraphRunStatus::Failed, Some("TOOL_TRANSIENT_FAILURE"));
        let retry_ok = evaluate_task_attempt(&EvaluationInput {
            run_id: Some(run_id.clone()),
            run_status: Some(GraphRunStatus::Failed),
            graph_error_code: Some("TOOL_TRANSIENT_FAILURE".to_string()),
            graph_error_message: Some("transient".to_string()),
            validator_status: None,
            validator_report_digest: None,
            task_id: tid.clone(),
            attempt_no: 1,
            task_max_attempts: 2,
            mission_retry_budget: 1,
            mission_retries_used: 0,
            has_remaining_tasks: true,
            retry_safety: assess_retry_safety(&ev_safe),
        });
        assert_eq!(retry_ok.verdict, EvaluationVerdict::RetryableFailure);
        assert!(retry_ok.retry_allowed);
        assert_eq!(retry_ok.next_task_status, TaskStatus::Retrying);
        assert_eq!(retry_ok.next_mission_status, MissionStatus::Retrying);

        // Exhausted mission retry budget -> TerminalFailure
        let exhausted = evaluate_task_attempt(&EvaluationInput {
            run_id: Some(run_id),
            run_status: Some(GraphRunStatus::Failed),
            graph_error_code: Some("TOOL_TRANSIENT_FAILURE".to_string()),
            graph_error_message: Some("transient".to_string()),
            validator_status: None,
            validator_report_digest: None,
            task_id: tid,
            attempt_no: 1,
            task_max_attempts: 3,
            mission_retry_budget: 1,
            mission_retries_used: 1,
            has_remaining_tasks: false,
            retry_safety: assess_retry_safety(&ev_safe),
        });
        assert_eq!(exhausted.verdict, EvaluationVerdict::TerminalFailure);
        assert!(!exhausted.retry_allowed);
        assert_eq!(exhausted.reason_code, "RETRY_BUDGET_EXHAUSTED");
    }

    #[test]
    fn mission_planner_orders_tasks_deterministically_and_allows_sequential_unbound_tasks() {
        let mid = MissionId::parse("msn_1").unwrap();
        let pid = ProjectId::parse("prj_1").unwrap();
        let hid = HarnessSnapshotId::parse("hsn_1").unwrap();
        let t2 = TaskId::parse("tsk_b").unwrap();
        let t1 = TaskId::parse("tsk_a").unwrap();

        // Graph-free sequential Tasks validate cleanly without TASK_GRAPH_NOT_BOUND.
        let sequential = build_and_validate_mission_plan(
            &mid,
            &pid,
            &hid,
            PlanOrigin::Manual,
            &[PlannedTaskSpec {
                task_id: t1.clone(),
                seq_no: 1,
                title: "Sequential".to_string(),
                graph_ref: None,
                graph_digest: None,
                validator_id: "harness_bundle".to_string(),
                max_attempts: 1,
            }],
        );
        assert_eq!(sequential.status, ValidationStatus::Pass);
        assert!(sequential.diagnostics.is_empty());

        // Partial Graph binding (path without digest) must still fail closed.
        let partial = build_and_validate_mission_plan(
            &mid,
            &pid,
            &hid,
            PlanOrigin::Manual,
            &[PlannedTaskSpec {
                task_id: t1.clone(),
                seq_no: 1,
                title: "Partial".to_string(),
                graph_ref: Some(".gantry/graphs/partial.json".to_string()),
                graph_digest: None,
                validator_id: "harness_bundle".to_string(),
                max_attempts: 1,
            }],
        );
        assert_eq!(partial.status, ValidationStatus::Fail);
        assert!(partial
            .diagnostics
            .iter()
            .any(|d| d.code == "TASK_GRAPH_DIGEST_MISSING"));

        let good = build_and_validate_mission_plan(
            &mid,
            &pid,
            &hid,
            PlanOrigin::Manual,
            &[
                PlannedTaskSpec {
                    task_id: t2.clone(),
                    seq_no: 2,
                    title: "Second".to_string(),
                    graph_ref: Some(".gantry/graphs/b.json".to_string()),
                    graph_digest: Some("sha256:b".to_string()),
                    validator_id: "harness_bundle".to_string(),
                    max_attempts: 1,
                },
                PlannedTaskSpec {
                    task_id: t1.clone(),
                    seq_no: 1,
                    title: "First".to_string(),
                    graph_ref: Some(".gantry/graphs/a.json".to_string()),
                    graph_digest: Some("sha256:a".to_string()),
                    validator_id: "harness_bundle".to_string(),
                    max_attempts: 1,
                },
            ],
        );
        assert_eq!(good.status, ValidationStatus::Pass);
        assert_eq!(good.ordered_task_ids, vec![t1, t2]);
        assert!(good.plan_hash.starts_with("sha256:"));
    }
}
