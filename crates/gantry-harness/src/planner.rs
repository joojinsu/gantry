use gantry_domain::{ChangeOperationKind, PlanOrigin};
use serde::{Deserialize, Serialize};

/// Input passed to a future Agent/Provider planner adapter (§7.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePlannerInput {
    pub project_id: String,
    pub prompt: String,
    pub base_snapshot_digest: Option<String>,
    pub indexed_artifact_paths: Vec<String>,
}

/// Planned operation emitted by a manual user plan or future planner adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedFileOp {
    pub relative_path: String,
    pub operation: ChangeOperationKind,
    pub proposed_content: Option<String>,
    pub rationale: String,
}

/// Output produced by a planner implementation.
/// Planners NEVER apply files directly — they only propose structured operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedProposal {
    pub origin: PlanOrigin,
    pub summary: String,
    pub operations: Vec<PlannedFileOp>,
}

/// Extension seam for Mission 03/04 Agent Runtime (§7.2).
pub trait ChangePlannerPort: Send + Sync {
    fn planner_id(&self) -> &str;
    fn propose_plan(&self, input: &ChangePlannerInput) -> Result<PlannedProposal, String>;
}
