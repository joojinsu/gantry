//! Graph Runtime foundational contracts (Mission 01 scope).
//! Full Graph scheduler, node execution, and recovery orchestration belong to Mission 03+.

use gantry_domain::{GraphDefinitionId, GraphRunId, GraphRunStatus, ProjectId, TaskId};
use serde::{Deserialize, Serialize};

/// Canonical Graph Definition serialization baseline ratified by OD-003.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GraphSerializationFormat {
    CanonicalJson,
    YamlImportExport,
}

/// Standard 7 node kinds ratified by ADR-0006.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GraphNodeType {
    AgentNode,
    ToolNode,
    ValidatorNode,
    ApprovalGateNode,
    DecisionNode,
    ParallelJoinNode,
    BoundedLoopNode,
}

/// Foundational GraphRun header enforcing REV-03 (required `project_id`, optional `task_id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRunDescriptor {
    pub run_id: GraphRunId,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub graph_id: GraphDefinitionId,
    pub graph_version: String,
    pub status: GraphRunStatus,
}

impl GraphRunDescriptor {
    pub fn new_standalone(
        project_id: ProjectId,
        graph_id: GraphDefinitionId,
        graph_version: impl Into<String>,
    ) -> Self {
        Self {
            run_id: GraphRunId::new(),
            project_id,
            task_id: None,
            graph_id,
            graph_version: graph_version.into(),
            status: GraphRunStatus::Created,
        }
    }
}
