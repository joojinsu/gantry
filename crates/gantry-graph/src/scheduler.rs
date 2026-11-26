use std::collections::{BTreeMap, BTreeSet};

use gantry_domain::NodeExecutionStatus;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::limits::{GraphBudget, CHECKPOINT_SCHEMA_VERSION, MAX_CHECKPOINT_BYTES};
use crate::schema::{
    canonicalize_json_value, sha256_prefixed, EdgeKind, GraphEdgeSpec, GraphNodeSpec,
    GraphNodeType, JoinPolicy, NodeConfig,
};

/// Accumulated runtime resource usage tracked in checkpoints and run snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRunUsage {
    pub total_tokens: u64,
    pub total_steps: u32,
    pub elapsed_ms: u64,
    pub total_loop_iterations: u32,
    pub peak_parallelism: u32,
}

/// Structured budget exhaustion error (REV-09: always terminal `Failed`, never silent `WaitingApproval`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetExceededError {
    pub code: String,
    pub dimension: String,
    pub used: u64,
    pub limit: u64,
    pub message: String,
}

/// Evaluates whether a run has exceeded any declared hard budget (REV-09).
pub fn check_budget_exceeded(
    budget: &GraphBudget,
    usage: &GraphRunUsage,
) -> Option<BudgetExceededError> {
    if usage.total_tokens > budget.max_tokens {
        return Some(BudgetExceededError {
            code: "BudgetExceeded".to_string(),
            dimension: "tokens".to_string(),
            used: usage.total_tokens,
            limit: budget.max_tokens,
            message: format!(
                "token budget exceeded ({} > {})",
                usage.total_tokens, budget.max_tokens
            ),
        });
    }
    if usage.total_steps > budget.max_steps {
        return Some(BudgetExceededError {
            code: "BudgetExceeded".to_string(),
            dimension: "steps".to_string(),
            used: u64::from(usage.total_steps),
            limit: u64::from(budget.max_steps),
            message: format!(
                "step budget exceeded ({} > {})",
                usage.total_steps, budget.max_steps
            ),
        });
    }
    if usage.elapsed_ms > budget.max_elapsed_ms {
        return Some(BudgetExceededError {
            code: "BudgetExceeded".to_string(),
            dimension: "elapsed_ms".to_string(),
            used: usage.elapsed_ms,
            limit: budget.max_elapsed_ms,
            message: format!(
                "elapsed time budget exceeded ({}ms > {}ms)",
                usage.elapsed_ms, budget.max_elapsed_ms
            ),
        });
    }
    if usage.total_loop_iterations > budget.max_total_loop_iterations {
        return Some(BudgetExceededError {
            code: "BudgetExceeded".to_string(),
            dimension: "loop_iterations".to_string(),
            used: u64::from(usage.total_loop_iterations),
            limit: u64::from(budget.max_total_loop_iterations),
            message: format!(
                "loop iteration budget exceeded ({} > {})",
                usage.total_loop_iterations, budget.max_total_loop_iterations
            ),
        });
    }
    if usage.peak_parallelism > budget.max_parallelism {
        return Some(BudgetExceededError {
            code: "BudgetExceeded".to_string(),
            dimension: "parallelism".to_string(),
            used: u64::from(usage.peak_parallelism),
            limit: u64::from(budget.max_parallelism),
            message: format!(
                "parallelism budget exceeded ({} > {})",
                usage.peak_parallelism, budget.max_parallelism
            ),
        });
    }
    None
}

/// Versioned, integrity-checked checkpoint payload persisted in `checkpoints.state_json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointPayload {
    pub schema_version: u32,
    pub run_id: String,
    pub journal_seq: i64,
    /// Keyed by scoped node key (`node_id` or `loop_path::node_id`) -> final NodeExecutionStatus.
    pub node_statuses: BTreeMap<String, NodeExecutionStatus>,
    /// Keyed by `node_id` (latest output in scope) -> JSON value.
    pub node_outputs: BTreeMap<String, Value>,
    /// Selected conditional branch per DecisionNode (`node_id` -> chosen branch label).
    pub decision_branches: BTreeMap<String, String>,
    /// Completed loop iterations per `BoundedLoopNode` (`loop_node_id` -> last completed iteration 1..=N).
    pub loop_iterations: BTreeMap<String, u32>,
    /// Pending approval node key if paused at `ApprovalGateNode`.
    pub pending_approval_node: Option<String>,
    pub usage: GraphRunUsage,
}

impl CheckpointPayload {
    pub fn new(run_id: impl Into<String>) -> Self {
        Self {
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            run_id: run_id.into(),
            journal_seq: 0,
            node_statuses: BTreeMap::new(),
            node_outputs: BTreeMap::new(),
            decision_branches: BTreeMap::new(),
            loop_iterations: BTreeMap::new(),
            pending_approval_node: None,
            usage: GraphRunUsage::default(),
        }
    }

    /// Serializes canonically, checks size limit, and computes SHA-256 digest.
    pub fn encode_checked(&self) -> Result<(String, String), String> {
        let val =
            serde_json::to_value(self).map_err(|e| format!("checkpoint serialize error: {e}"))?;
        let canon = canonicalize_json_value(&val);
        let json = serde_json::to_string(&canon)
            .map_err(|e| format!("checkpoint stringify error: {e}"))?;
        if json.len() > MAX_CHECKPOINT_BYTES {
            return Err(format!(
                "checkpoint payload size {} exceeds limit {} bytes",
                json.len(),
                MAX_CHECKPOINT_BYTES
            ));
        }
        let digest = sha256_prefixed(json.as_bytes());
        Ok((json, digest))
    }

    /// Verifies SHA-256 digest and schema version before restoring checkpoint state.
    pub fn decode_verified(json: &str, expected_digest: &str) -> Result<Self, String> {
        let actual_digest = sha256_prefixed(json.as_bytes());
        if actual_digest != expected_digest {
            return Err(format!(
                "checkpoint integrity mismatch: expected {expected_digest}, got {actual_digest}"
            ));
        }
        let payload: Self =
            serde_json::from_str(json).map_err(|e| format!("checkpoint parse error: {e}"))?;
        if payload.schema_version != CHECKPOINT_SCHEMA_VERSION {
            return Err(format!(
                "unsupported checkpoint schema_version {}; expected {}",
                payload.schema_version, CHECKPOINT_SCHEMA_VERSION
            ));
        }
        Ok(payload)
    }
}

/// Pure deterministic scheduling decision for a scope (top-level graph or bounded-loop body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeScheduleDecision {
    pub ready_nodes: Vec<String>,
    pub newly_skipped_nodes: Vec<String>,
    pub join_failures: Vec<(String, String)>,
}

/// Pure function deciding which nodes are ready to execute, which are skipped due to
/// untaken conditional branches or upstream failure, and which ParallelJoin nodes fail.
pub fn compute_scope_schedule(
    nodes: &[GraphNodeSpec],
    edges: &[GraphEdgeSpec],
    statuses: &BTreeMap<String, NodeExecutionStatus>,
    decision_branches: &BTreeMap<String, String>,
) -> ScopeScheduleDecision {
    let mut incoming: BTreeMap<&str, Vec<&GraphEdgeSpec>> = BTreeMap::new();
    for node in nodes {
        incoming.insert(node.node_id.as_str(), Vec::new());
    }
    for edge in edges {
        if let Some(list) = incoming.get_mut(edge.to_node.as_str()) {
            list.push(edge);
        }
    }

    let mut ready_nodes = Vec::new();
    let mut newly_skipped_nodes = Vec::new();
    let mut join_failures = Vec::new();

    let mut sorted_nodes: Vec<&GraphNodeSpec> = nodes.iter().collect();
    sorted_nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));

    for node in sorted_nodes {
        let current = statuses.get(&node.node_id).copied();
        if current.is_some() && current != Some(NodeExecutionStatus::Queued) {
            continue;
        }

        let in_edges = &incoming[node.node_id.as_str()];
        if in_edges.is_empty() {
            ready_nodes.push(node.node_id.clone());
            continue;
        }

        // Evaluate every incoming edge state.
        let mut active_satisfied = 0usize;
        let mut active_failed = 0usize;
        let mut active_skipped = 0usize;
        let mut active_pending = 0usize;
        let mut has_error_fallback_triggered = false;

        for edge in in_edges {
            let src_status = statuses.get(&edge.from_node).copied();
            match &edge.kind {
                EdgeKind::Control => match src_status {
                    Some(NodeExecutionStatus::Succeeded) => active_satisfied += 1,
                    Some(NodeExecutionStatus::Failed) => active_failed += 1,
                    Some(NodeExecutionStatus::Skipped | NodeExecutionStatus::Cancelled) => {
                        active_skipped += 1
                    }
                    _ => active_pending += 1,
                },
                EdgeKind::Conditional { branch } => match src_status {
                    Some(NodeExecutionStatus::Succeeded) => {
                        if decision_branches.get(&edge.from_node).map(String::as_str)
                            == Some(branch.as_str())
                        {
                            active_satisfied += 1;
                        } else {
                            active_skipped += 1;
                        }
                    }
                    Some(
                        NodeExecutionStatus::Failed
                        | NodeExecutionStatus::Skipped
                        | NodeExecutionStatus::Cancelled,
                    ) => active_skipped += 1,
                    _ => active_pending += 1,
                },
                EdgeKind::ErrorFallback => match src_status {
                    Some(NodeExecutionStatus::Failed) => {
                        active_satisfied += 1;
                        has_error_fallback_triggered = true;
                    }
                    Some(
                        NodeExecutionStatus::Succeeded
                        | NodeExecutionStatus::Skipped
                        | NodeExecutionStatus::Cancelled,
                    ) => active_skipped += 1,
                    _ => active_pending += 1,
                },
            }
        }

        if node.node_type == GraphNodeType::ParallelJoinNode {
            let policy = match node.config {
                NodeConfig::ParallelJoin { policy } => policy,
                _ => JoinPolicy::AllSuccess,
            };
            let total_branches = in_edges.len();
            match policy {
                JoinPolicy::FailFast => {
                    if active_failed > 0 {
                        join_failures.push((
                            node.node_id.clone(),
                            format!("ParallelJoin FailFast triggered by {active_failed} failed branch(es)"),
                        ));
                    } else if active_pending == 0 {
                        if active_satisfied == 0 && active_skipped == total_branches {
                            newly_skipped_nodes.push(node.node_id.clone());
                        } else {
                            ready_nodes.push(node.node_id.clone());
                        }
                    }
                }
                JoinPolicy::AllSuccess => {
                    if active_pending == 0 {
                        if active_failed > 0 {
                            join_failures.push((
                                node.node_id.clone(),
                                format!("ParallelJoin AllSuccess failed ({active_failed} failed branch(es))"),
                            ));
                        } else if active_satisfied == 0 && active_skipped == total_branches {
                            newly_skipped_nodes.push(node.node_id.clone());
                        } else {
                            ready_nodes.push(node.node_id.clone());
                        }
                    }
                }
                JoinPolicy::Quorum { min_success } => {
                    let needed = min_success as usize;
                    let max_possible = active_satisfied + active_pending;
                    if max_possible < needed {
                        join_failures.push((
                            node.node_id.clone(),
                            format!(
                                "ParallelJoin Quorum unattainable (succeeded={active_satisfied}, pending={active_pending}, min_success={needed})"
                            ),
                        ));
                    } else if active_pending == 0 {
                        ready_nodes.push(node.node_id.clone());
                    }
                }
            }
            continue;
        }

        // Standard (non-join) node scheduling rules.
        if active_pending > 0 {
            continue;
        }
        if has_error_fallback_triggered {
            ready_nodes.push(node.node_id.clone());
            continue;
        }
        if active_failed > 0 || active_satisfied == 0 {
            newly_skipped_nodes.push(node.node_id.clone());
            continue;
        }
        // If all non-skipped incoming edges succeeded, node is ready.
        ready_nodes.push(node.node_id.clone());
    }

    // Deduplicate deterministically.
    let ready_set: BTreeSet<String> = ready_nodes.into_iter().collect();
    let skipped_set: BTreeSet<String> = newly_skipped_nodes.into_iter().collect();

    ScopeScheduleDecision {
        ready_nodes: ready_set.into_iter().collect(),
        newly_skipped_nodes: skipped_set.into_iter().collect(),
        join_failures,
    }
}
