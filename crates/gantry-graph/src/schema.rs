use std::collections::BTreeMap;
use std::fmt;

use gantry_domain::{
    ApprovalMode, GraphDefinitionId, GraphRunId, GraphRunStatus, ProjectId, TaskId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::limits::GraphBudget;

/// Canonical Graph Definition serialization baseline ratified by OD-003.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GraphSerializationFormat {
    CanonicalJson,
    YamlImportExport,
}

/// Standard 7 node kinds ratified by ADR-0006.
/// All 7 kinds are executable/control-flow nodes matching `0001_initial_schema.sql` CHECK constraints.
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

impl GraphNodeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AgentNode => "AgentNode",
            Self::ToolNode => "ToolNode",
            Self::ValidatorNode => "ValidatorNode",
            Self::ApprovalGateNode => "ApprovalGateNode",
            Self::DecisionNode => "DecisionNode",
            Self::ParallelJoinNode => "ParallelJoinNode",
            Self::BoundedLoopNode => "BoundedLoopNode",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "AgentNode" => Some(Self::AgentNode),
            "ToolNode" => Some(Self::ToolNode),
            "ValidatorNode" => Some(Self::ValidatorNode),
            "ApprovalGateNode" => Some(Self::ApprovalGateNode),
            "DecisionNode" => Some(Self::DecisionNode),
            "ParallelJoinNode" => Some(Self::ParallelJoinNode),
            "BoundedLoopNode" => Some(Self::BoundedLoopNode),
            _ => None,
        }
    }
}

impl fmt::Display for GraphNodeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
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

/// Typed value classification used by Graph ports, schemas, and expression validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ValueType {
    Null,
    Bool,
    Integer,
    Float,
    String,
    Array,
    Object,
    Any,
}

impl ValueType {
    pub fn matches_value(self, value: &Value) -> bool {
        match (self, value) {
            (Self::Any, _) => true,
            (Self::Null, Value::Null) => true,
            (Self::Bool, Value::Bool(_)) => true,
            (Self::Integer, Value::Number(n)) => n.is_i64() || n.is_u64(),
            (Self::Float, Value::Number(_)) => true,
            (Self::String, Value::String(_)) => true,
            (Self::Array, Value::Array(_)) => true,
            (Self::Object, Value::Object(_)) => true,
            _ => false,
        }
    }

    /// Static port compatibility: exact match, Integer -> Float widening, or Any target/source.
    pub fn is_compatible_with(self, target: Self) -> bool {
        self == target
            || matches!(target, Self::Any)
            || matches!(self, Self::Any)
            || matches!((self, target), (Self::Integer, Self::Float))
    }
}

/// Compact deterministic JSON schema representation used for Tool & Agent I/O validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimpleSchema {
    pub root_type: ValueType,
    #[serde(default)]
    pub required_fields: Vec<String>,
    #[serde(default)]
    pub properties: BTreeMap<String, ValueType>,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

impl Default for SimpleSchema {
    fn default() -> Self {
        Self {
            root_type: ValueType::Object,
            required_fields: Vec::new(),
            properties: BTreeMap::new(),
            max_bytes: None,
        }
    }
}

/// Declared typed input/output port on a Graph or Node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortSpec {
    pub name: String,
    pub value_type: ValueType,
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_true() -> bool {
    true
}

/// Bounded retry policy for a single node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicy {
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    #[serde(default = "default_true")]
    pub retry_on_transient_only: bool,
    /// Non-idempotent side effects MUST NEVER auto-retry until `ToolExecutor` implements
    /// end-to-end `idempotency_key` deduplication (M03-HARDEN-01 fail-closed guard).
    /// Preserved in schema for forward compatibility; setting `true` does not bypass rejection.
    #[serde(default)]
    pub allow_non_idempotent_with_key: bool,
}

fn default_max_attempts() -> u32 {
    1
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            retry_on_transient_only: true,
            allow_non_idempotent_with_key: false,
        }
    }
}

/// Join semantics for `ParallelJoinNode` (ADR-0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", deny_unknown_fields)]
pub enum JoinPolicy {
    AllSuccess,
    FailFast,
    Quorum { min_success: u32 },
}

/// Edge control-flow kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum EdgeKind {
    Control,
    Conditional { branch: String },
    ErrorFallback,
}

/// Typed per-node configuration (strictly matching `GraphNodeType`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum NodeConfig {
    Agent {
        provider_profile_id: String,
        prompt_template: String,
        #[serde(default)]
        allowed_tools: Vec<String>,
        #[serde(default)]
        output_schema: Option<SimpleSchema>,
        #[serde(default)]
        max_tokens: Option<u64>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    Tool {
        tool_id: String,
        tool_version: String,
        #[serde(default)]
        input_mapping: BTreeMap<String, String>,
        #[serde(default)]
        static_args: BTreeMap<String, Value>,
        #[serde(default)]
        idempotency_key_template: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    Validator {
        validator_id: String,
        #[serde(default)]
        include_harness_files: bool,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    ApprovalGate {
        approval_mode: ApprovalMode,
        scope_summary: String,
        #[serde(default)]
        ttl_minutes: Option<u32>,
    },
    Decision {
        condition_expr: String,
        #[serde(default = "default_true_branch")]
        true_branch: String,
        #[serde(default = "default_false_branch")]
        false_branch: String,
    },
    ParallelJoin {
        policy: JoinPolicy,
    },
    BoundedLoop {
        max_iterations: u32,
        continue_expr: String,
        loop_timeout_ms: u64,
        #[serde(default)]
        token_budget: Option<u64>,
        body_nodes: Vec<GraphNodeSpec>,
        body_edges: Vec<GraphEdgeSpec>,
    },
}

fn default_true_branch() -> String {
    "true".to_string()
}

fn default_false_branch() -> String {
    "false".to_string()
}

impl NodeConfig {
    pub fn expected_node_type(&self) -> GraphNodeType {
        match self {
            Self::Agent { .. } => GraphNodeType::AgentNode,
            Self::Tool { .. } => GraphNodeType::ToolNode,
            Self::Validator { .. } => GraphNodeType::ValidatorNode,
            Self::ApprovalGate { .. } => GraphNodeType::ApprovalGateNode,
            Self::Decision { .. } => GraphNodeType::DecisionNode,
            Self::ParallelJoin { .. } => GraphNodeType::ParallelJoinNode,
            Self::BoundedLoop { .. } => GraphNodeType::BoundedLoopNode,
        }
    }
}

/// Single node specification inside a GraphDefinition or BoundedLoop body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeSpec {
    pub node_id: String,
    pub display_name: String,
    pub node_type: GraphNodeType,
    #[serde(default)]
    pub inputs: Vec<PortSpec>,
    #[serde(default)]
    pub outputs: Vec<PortSpec>,
    #[serde(default)]
    pub retry: RetryPolicy,
    pub config: NodeConfig,
}

/// Directed edge specification connecting two nodes in the same scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphEdgeSpec {
    pub edge_id: String,
    pub from_node: String,
    #[serde(default = "default_port_name")]
    pub from_port: String,
    pub to_node: String,
    #[serde(default = "default_port_name")]
    pub to_port: String,
    #[serde(default = "default_edge_kind")]
    pub kind: EdgeKind,
}

fn default_port_name() -> String {
    "out".to_string()
}

fn default_edge_kind() -> EdgeKind {
    EdgeKind::Control
}

/// Canonical JSON Graph Definition v1 contract (ADR-0006, OD-003).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDefinition {
    pub schema_version: u32,
    pub graph_id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub inputs: Vec<PortSpec>,
    #[serde(default)]
    pub outputs: Vec<PortSpec>,
    #[serde(default)]
    pub budget: GraphBudget,
    pub nodes: Vec<GraphNodeSpec>,
    #[serde(default)]
    pub edges: Vec<GraphEdgeSpec>,
}

/// Deterministically sorts JSON object keys recursively so identical structures always produce
/// byte-identical canonical JSON and SHA-256 digests.
pub fn canonicalize_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), canonicalize_json_value(v));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json_value).collect()),
        other => other.clone(),
    }
}

/// Normalizes node/edge ordering recursively and serializes a `GraphDefinition` into
/// deterministic canonical JSON.
pub fn canonicalize_graph_definition(def: &GraphDefinition) -> Result<String, serde_json::Error> {
    let mut normalized = def.clone();
    normalize_scope(&mut normalized.nodes, &mut normalized.edges);
    normalized.inputs.sort_by(|a, b| a.name.cmp(&b.name));
    normalized.outputs.sort_by(|a, b| a.name.cmp(&b.name));
    let val = serde_json::to_value(&normalized)?;
    let canon = canonicalize_json_value(&val);
    serde_json::to_string(&canon)
}

fn normalize_scope(nodes: &mut [GraphNodeSpec], edges: &mut [GraphEdgeSpec]) {
    for node in nodes.iter_mut() {
        node.inputs.sort_by(|a, b| a.name.cmp(&b.name));
        node.outputs.sort_by(|a, b| a.name.cmp(&b.name));
        if let NodeConfig::BoundedLoop {
            body_nodes,
            body_edges,
            ..
        } = &mut node.config
        {
            normalize_scope(body_nodes, body_edges);
        }
    }
    nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    edges.sort_by(|a, b| a.edge_id.cmp(&b.edge_id));
}

pub fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(7 + digest.len() * 2);
    hex.push_str("sha256:");
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}
