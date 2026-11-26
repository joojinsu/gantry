use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::DomainResult;
use crate::ids::{CorrelationId, GraphRunId, MissionId, NodeExecutionId, ProjectId, TaskId};
use crate::models::{HarnessDiagnostic, ValidationStatus};

/// REV-01: Explicit invocation scope for the single authoritative ValidatorPort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ValidationScope {
    HarnessBaseline,
    GraphValidatorNode,
    LoopValidatingPhase,
}

impl ValidationScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::HarnessBaseline => "HarnessBaseline",
            Self::GraphValidatorNode => "GraphValidatorNode",
            Self::LoopValidatingPhase => "LoopValidatingPhase",
        }
    }
}

/// In-memory file payload passed into `ValidatorPort` without requiring direct FS coupling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationFileInput {
    pub relative_path: String,
    pub bytes: Vec<u8>,
}

/// REV-01: Canonical request contract shared by Graph `ValidatorNode` and Loop `Validating`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidatorRequest {
    pub validator_id: String,
    pub scope: ValidationScope,
    pub project_id: ProjectId,
    pub correlation_id: CorrelationId,
    pub run_id: Option<GraphRunId>,
    pub node_exec_id: Option<NodeExecutionId>,
    pub mission_id: Option<MissionId>,
    pub task_id: Option<TaskId>,
    pub adapter_profile: String,
    pub target_files: Vec<ValidationFileInput>,
    pub subject_payload: Value,
}

/// REV-01: Canonical validation result produced by the single authoritative validator service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatorResult {
    pub validator_id: String,
    pub validator_version: String,
    pub scope: ValidationScope,
    pub status: ValidationStatus,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub report_digest: String,
    pub correlation_id: CorrelationId,
}

/// REV-01: Single authoritative Validator Port implemented once (by `gantry-harness`)
/// and delegated to by both Graph `ValidatorNode` and Engineering Loop `Validating`.
pub trait ValidatorPort: Send + Sync {
    fn validate(&self, request: &ValidatorRequest) -> DomainResult<ValidatorResult>;
}
