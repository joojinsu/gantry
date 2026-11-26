use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use gantry_domain::{DiagnosticSeverity, HarnessDiagnostic, ValidationStatus};
use serde::{Deserialize, Serialize};

use crate::expr::parse_expression;
use crate::limits::{
    GRAPH_COMPILER_VERSION, GRAPH_SCHEMA_VERSION, MAX_COMBINED_LOOP_ITERATIONS_CEILING,
    MAX_GRAPH_EDGES, MAX_GRAPH_FILE_BYTES, MAX_GRAPH_NODES, MAX_LOOP_ITERATIONS_CEILING,
    MAX_LOOP_NESTING_DEPTH, MAX_NODE_TIMEOUT_MS_CEILING, MAX_PARALLEL_WORKERS_CEILING,
    MAX_RETRIES_CEILING, MAX_RUN_TIMEOUT_MS_CEILING, MAX_TOKEN_BUDGET_CEILING,
    MAX_TOTAL_STEPS_CEILING,
};
use crate::provider::{AgentProviderProfile, ProviderAvailability};
use crate::schema::{
    canonicalize_graph_definition, sha256_prefixed, EdgeKind, GraphDefinition, GraphEdgeSpec,
    GraphNodeSpec, GraphNodeType, JoinPolicy, NodeConfig, PortSpec,
};
use crate::tools::{ToolAvailability, ToolDefinition};

/// Optional external catalog supplied during compilation to verify Tool and Provider references
/// without resolving or exposing any secrets.
#[derive(Debug, Clone, Default)]
pub struct CompileCatalog {
    /// Keyed by `(tool_id, version)` -> ToolDefinition.
    pub tools: BTreeMap<(String, String), ToolDefinition>,
    /// Keyed by `profile_id` -> AgentProviderProfile.
    pub providers: BTreeMap<String, AgentProviderProfile>,
    /// If true, missing references in `tools`/`providers` produce Errors; if false, only validates
    /// syntactic non-emptiness when catalog is omitted.
    pub enforce_catalog: bool,
}

/// Deterministic compiled graph plan produced without executing any node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledGraphPlan {
    pub graph_id: String,
    pub graph_version: String,
    pub schema_version: u32,
    pub compiler_version: String,
    pub canonical_json: String,
    pub definition_digest: String,
    pub compiled_plan_hash: String,
    pub topological_order: Vec<String>,
    pub entry_nodes: Vec<String>,
    pub terminal_nodes: Vec<String>,
    pub pinned_tool_refs: Vec<String>,
    pub pinned_provider_refs: Vec<String>,
    pub total_node_count: usize,
    pub total_edge_count: usize,
    pub max_nesting_depth: usize,
}

/// Full compile/validation outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphCompileResult {
    pub status: ValidationStatus,
    pub diagnostics: Vec<HarnessDiagnostic>,
    pub definition: Option<GraphDefinition>,
    pub plan: Option<CompiledGraphPlan>,
}

/// Executes the deterministic static compile pipeline on raw canonical JSON bytes:
/// `Load → Parse → Schema Validate → Semantic Validate → Type/Port Check → Control-Flow Check → Resource/Budget Check → Compile Plan`.
/// Never executes tools, providers, filesystem mutations, or user expressions.
pub fn compile_graph_json(
    raw_bytes: &[u8],
    source_path: Option<&str>,
    catalog: &CompileCatalog,
) -> GraphCompileResult {
    let mut diagnostics = Vec::new();
    let path_opt = source_path.map(str::to_string);

    if raw_bytes.is_empty() {
        diagnostics.push(diag_err(
            "GRAPH_EMPTY_FILE",
            path_opt,
            "graph definition file must not be empty",
        ));
        return fail_result(diagnostics, None);
    }

    if raw_bytes.len() > MAX_GRAPH_FILE_BYTES {
        diagnostics.push(diag_err(
            "GRAPH_FILE_TOO_LARGE",
            path_opt,
            format!(
                "graph definition exceeds maximum file size ({} > {} bytes)",
                raw_bytes.len(),
                MAX_GRAPH_FILE_BYTES
            ),
        ));
        return fail_result(diagnostics, None);
    }

    let raw_str = match std::str::from_utf8(raw_bytes) {
        Ok(s) => s,
        Err(err) => {
            diagnostics.push(diag_err(
                "GRAPH_INVALID_UTF8",
                path_opt,
                format!("graph definition must be valid UTF-8: {err}"),
            ));
            return fail_result(diagnostics, None);
        }
    };

    let definition: GraphDefinition = match serde_json::from_str(raw_str) {
        Ok(def) => def,
        Err(err) => {
            diagnostics.push(HarnessDiagnostic {
                code: "GRAPH_PARSE_ERROR".to_string(),
                severity: DiagnosticSeverity::Error,
                path: path_opt,
                line: Some(err.line()),
                column: Some(err.column()),
                message: format!("failed to parse canonical JSON graph definition: {err}"),
            });
            return fail_result(diagnostics, None);
        }
    };

    compile_graph_definition(&definition, source_path, catalog)
}

/// Validates and compiles an already-parsed `GraphDefinition` deterministically.
pub fn compile_graph_definition(
    def: &GraphDefinition,
    source_path: Option<&str>,
    catalog: &CompileCatalog,
) -> GraphCompileResult {
    let mut diagnostics = Vec::new();
    let path_opt = source_path.map(str::to_string);

    // 1. Schema version & top-level metadata checks (fail closed on unknown schema version).
    if def.schema_version != GRAPH_SCHEMA_VERSION {
        diagnostics.push(diag_err(
            "GRAPH_UNSUPPORTED_SCHEMA_VERSION",
            path_opt.clone(),
            format!(
                "unsupported graph schema_version {}; expected {}",
                def.schema_version, GRAPH_SCHEMA_VERSION
            ),
        ));
    }

    if !is_valid_identifier(&def.graph_id) {
        diagnostics.push(diag_err(
            "GRAPH_INVALID_ID",
            path_opt.clone(),
            format!(
                "graph_id '{}' must be 1..=64 ASCII alphanumeric/dash/underscore/dot chars",
                def.graph_id
            ),
        ));
    }

    if def.name.trim().is_empty() {
        diagnostics.push(diag_err(
            "GRAPH_EMPTY_NAME",
            path_opt.clone(),
            "graph name must not be empty",
        ));
    }

    if !is_valid_semver(&def.version) {
        diagnostics.push(diag_err(
            "GRAPH_INVALID_SEMVER",
            path_opt.clone(),
            format!(
                "graph version '{}' must follow MAJOR.MINOR.PATCH SemVer format",
                def.version
            ),
        ));
    }

    validate_port_list(&def.inputs, "graph.inputs", &path_opt, &mut diagnostics);
    validate_port_list(&def.outputs, "graph.outputs", &path_opt, &mut diagnostics);

    // 2. Resource / Budget ceiling checks.
    validate_budget(def, &path_opt, &mut diagnostics);

    // 3. Recursive scope validation (semantic, type/port, control-flow, acyclic, bounded loops).
    let mut stats = ScopeStats::default();
    let mut pinned_tools = BTreeSet::new();
    let mut pinned_providers = BTreeSet::new();

    let (topo_order, entry_nodes, terminal_nodes) = validate_scope(
        &def.nodes,
        &def.edges,
        "root",
        0,
        def.budget.max_total_loop_iterations,
        &path_opt,
        catalog,
        &mut stats,
        &mut pinned_tools,
        &mut pinned_providers,
        &mut diagnostics,
    );

    if stats.total_nodes > MAX_GRAPH_NODES {
        diagnostics.push(diag_err(
            "GRAPH_MAX_NODES_EXCEEDED",
            path_opt.clone(),
            format!(
                "total node count {} exceeds limit {}",
                stats.total_nodes, MAX_GRAPH_NODES
            ),
        ));
    }
    if stats.total_edges > MAX_GRAPH_EDGES {
        diagnostics.push(diag_err(
            "GRAPH_MAX_EDGES_EXCEEDED",
            path_opt.clone(),
            format!(
                "total edge count {} exceeds limit {}",
                stats.total_edges, MAX_GRAPH_EDGES
            ),
        ));
    }
    if stats.combined_loop_iterations > MAX_COMBINED_LOOP_ITERATIONS_CEILING {
        diagnostics.push(diag_err(
            "GRAPH_COMBINED_LOOP_ITERATIONS_EXCEEDED",
            path_opt.clone(),
            format!(
                "worst-case combined loop iterations {} exceeds hard ceiling {}",
                stats.combined_loop_iterations, MAX_COMBINED_LOOP_ITERATIONS_CEILING
            ),
        ));
    }
    if stats.combined_loop_iterations > def.budget.max_total_loop_iterations {
        diagnostics.push(HarnessDiagnostic {
            code: "GRAPH_LOOP_BUDGET_CAP_ACTIVE".to_string(),
            severity: DiagnosticSeverity::Warn,
            path: path_opt.clone(),
            line: None,
            column: None,
            message: format!(
                "declared nested/multiple loops could reach {} iterations; runtime hard budget will cap at {}",
                stats.combined_loop_iterations, def.budget.max_total_loop_iterations
            ),
        });
    }

    diagnostics.sort_by(|a, b| {
        a.code
            .cmp(&b.code)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.message.cmp(&b.message))
    });

    let status = overall_status(&diagnostics);
    if status == ValidationStatus::Fail {
        return GraphCompileResult {
            status,
            diagnostics,
            definition: Some(def.clone()),
            plan: None,
        };
    }

    let canonical_json = match canonicalize_graph_definition(def) {
        Ok(json) => json,
        Err(err) => {
            diagnostics.push(diag_err(
                "GRAPH_CANONICALIZE_FAILED",
                path_opt,
                format!("failed to canonicalize graph definition: {err}"),
            ));
            return fail_result(diagnostics, Some(def.clone()));
        }
    };

    let definition_digest = sha256_prefixed(canonical_json.as_bytes());
    let plan_hash_input = format!(
        "{GRAPH_COMPILER_VERSION}\nschema={}\ndigest={definition_digest}\ntopo={}\n",
        def.schema_version,
        topo_order.join(",")
    );
    let compiled_plan_hash = sha256_prefixed(plan_hash_input.as_bytes());

    GraphCompileResult {
        status,
        diagnostics,
        definition: Some(def.clone()),
        plan: Some(CompiledGraphPlan {
            graph_id: def.graph_id.clone(),
            graph_version: def.version.clone(),
            schema_version: def.schema_version,
            compiler_version: GRAPH_COMPILER_VERSION.to_string(),
            canonical_json,
            definition_digest,
            compiled_plan_hash,
            topological_order: topo_order,
            entry_nodes,
            terminal_nodes,
            pinned_tool_refs: pinned_tools.into_iter().collect(),
            pinned_provider_refs: pinned_providers.into_iter().collect(),
            total_node_count: stats.total_nodes,
            total_edge_count: stats.total_edges,
            max_nesting_depth: stats.max_depth,
        }),
    }
}

#[derive(Default)]
struct ScopeStats {
    total_nodes: usize,
    total_edges: usize,
    max_depth: usize,
    combined_loop_iterations: u32,
}

#[allow(clippy::too_many_arguments)]
fn validate_scope(
    nodes: &[GraphNodeSpec],
    edges: &[GraphEdgeSpec],
    scope_label: &str,
    nesting_depth: usize,
    _budget_loop_cap: u32,
    source_path: &Option<String>,
    catalog: &CompileCatalog,
    stats: &mut ScopeStats,
    pinned_tools: &mut BTreeSet<String>,
    pinned_providers: &mut BTreeSet<String>,
    diagnostics: &mut Vec<HarnessDiagnostic>,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    stats.total_nodes += nodes.len();
    stats.total_edges += edges.len();
    stats.max_depth = stats.max_depth.max(nesting_depth);

    if nodes.is_empty() {
        diagnostics.push(diag_err(
            "GRAPH_EMPTY_SCOPE",
            source_path.clone(),
            format!("scope '{scope_label}' must contain at least one node"),
        ));
        return (Vec::new(), Vec::new(), Vec::new());
    }

    // 1. Validate nodes & detect duplicate node IDs.
    let mut node_map: BTreeMap<&str, &GraphNodeSpec> = BTreeMap::new();
    for node in nodes {
        if !is_valid_identifier(&node.node_id) {
            diagnostics.push(diag_err(
                "GRAPH_INVALID_NODE_ID",
                source_path.clone(),
                format!("scope '{scope_label}': invalid node_id '{}'", node.node_id),
            ));
        }
        if node_map.insert(node.node_id.as_str(), node).is_some() {
            diagnostics.push(diag_err(
                "GRAPH_DUPLICATE_NODE_ID",
                source_path.clone(),
                format!(
                    "scope '{scope_label}': duplicate node_id '{}'",
                    node.node_id
                ),
            ));
        }

        if node.config.expected_node_type() != node.node_type {
            diagnostics.push(diag_err(
                "GRAPH_NODE_CONFIG_MISMATCH",
                source_path.clone(),
                format!(
                    "node '{}' declares node_type '{}' but config matches '{}'",
                    node.node_id,
                    node.node_type,
                    node.config.expected_node_type()
                ),
            ));
        }

        validate_port_list(
            &node.inputs,
            &format!("{scope_label}.{}.inputs", node.node_id),
            source_path,
            diagnostics,
        );
        validate_port_list(
            &node.outputs,
            &format!("{scope_label}.{}.outputs", node.node_id),
            source_path,
            diagnostics,
        );

        if node.retry.max_attempts == 0 || node.retry.max_attempts > MAX_RETRIES_CEILING {
            diagnostics.push(diag_err(
                "GRAPH_RETRY_OUT_OF_BOUNDS",
                source_path.clone(),
                format!(
                    "node '{}' retry.max_attempts {} must be within 1..={}",
                    node.node_id, node.retry.max_attempts, MAX_RETRIES_CEILING
                ),
            ));
        }

        validate_node_config(
            node,
            scope_label,
            nesting_depth,
            source_path,
            catalog,
            stats,
            pinned_tools,
            pinned_providers,
            diagnostics,
        );
    }

    // 2. Validate edges, duplicate edge IDs, missing refs, port type compatibility.
    let mut seen_edges: HashSet<&str> = HashSet::new();
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out_degree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut decision_branches: HashMap<&str, HashSet<String>> = HashMap::new();

    for id in node_map.keys() {
        adj.insert(*id, Vec::new());
        in_degree.insert(*id, 0);
        out_degree.insert(*id, 0);
    }

    for edge in edges {
        if !is_valid_identifier(&edge.edge_id) {
            diagnostics.push(diag_err(
                "GRAPH_INVALID_EDGE_ID",
                source_path.clone(),
                format!("scope '{scope_label}': invalid edge_id '{}'", edge.edge_id),
            ));
        }
        if !seen_edges.insert(edge.edge_id.as_str()) {
            diagnostics.push(diag_err(
                "GRAPH_DUPLICATE_EDGE_ID",
                source_path.clone(),
                format!(
                    "scope '{scope_label}': duplicate edge_id '{}'",
                    edge.edge_id
                ),
            ));
        }
        if edge.from_node == edge.to_node {
            diagnostics.push(diag_err(
                "GRAPH_CYCLE_DETECTED",
                source_path.clone(),
                format!(
                    "scope '{scope_label}': self-loop on node '{}' is forbidden (use BoundedLoopNode)",
                    edge.from_node
                ),
            ));
        }

        let from_spec = node_map.get(edge.from_node.as_str()).copied();
        let to_spec = node_map.get(edge.to_node.as_str()).copied();

        if from_spec.is_none() {
            diagnostics.push(diag_err(
                "GRAPH_EDGE_MISSING_SOURCE",
                source_path.clone(),
                format!(
                    "edge '{}' references unknown source node '{}'",
                    edge.edge_id, edge.from_node
                ),
            ));
        }
        if to_spec.is_none() {
            diagnostics.push(diag_err(
                "GRAPH_EDGE_MISSING_TARGET",
                source_path.clone(),
                format!(
                    "edge '{}' references unknown target node '{}'",
                    edge.edge_id, edge.to_node
                ),
            ));
        }

        if let (Some(src), Some(dst)) = (from_spec, to_spec) {
            // Port & type compatibility checks when ports are declared.
            let src_port = if src.outputs.is_empty() {
                None
            } else {
                match src.outputs.iter().find(|p| p.name == edge.from_port) {
                    Some(p) => Some(p),
                    None => {
                        diagnostics.push(diag_err(
                            "GRAPH_INVALID_SOURCE_PORT",
                            source_path.clone(),
                            format!(
                                "edge '{}' references undeclared output port '{}' on node '{}'",
                                edge.edge_id, edge.from_port, src.node_id
                            ),
                        ));
                        None
                    }
                }
            };

            let dst_port = if dst.inputs.is_empty() {
                None
            } else {
                match dst.inputs.iter().find(|p| p.name == edge.to_port) {
                    Some(p) => Some(p),
                    None => {
                        diagnostics.push(diag_err(
                            "GRAPH_INVALID_TARGET_PORT",
                            source_path.clone(),
                            format!(
                                "edge '{}' references undeclared input port '{}' on node '{}'",
                                edge.edge_id, edge.to_port, dst.node_id
                            ),
                        ));
                        None
                    }
                }
            };

            if let (Some(sp), Some(dp)) = (src_port, dst_port) {
                if !sp.value_type.is_compatible_with(dp.value_type) {
                    diagnostics.push(diag_err(
                        "GRAPH_EDGE_TYPE_MISMATCH",
                        source_path.clone(),
                        format!(
                            "edge '{}': output port '{}.{}' ({:?}) is incompatible with input port '{}.{}' ({:?})",
                            edge.edge_id,
                            src.node_id,
                            sp.name,
                            sp.value_type,
                            dst.node_id,
                            dp.name,
                            dp.value_type
                        ),
                    ));
                }
            }

            if let EdgeKind::Conditional { branch } = &edge.kind {
                if src.node_type != GraphNodeType::DecisionNode {
                    diagnostics.push(diag_err(
                        "GRAPH_CONDITIONAL_EDGE_INVALID_SOURCE",
                        source_path.clone(),
                        format!(
                            "conditional edge '{}' must originate from a DecisionNode, not '{}'",
                            edge.edge_id, src.node_type
                        ),
                    ));
                } else {
                    decision_branches
                        .entry(src.node_id.as_str())
                        .or_default()
                        .insert(branch.clone());
                }
            }

            adj.entry(src.node_id.as_str())
                .or_default()
                .push(dst.node_id.as_str());
            *in_degree.entry(dst.node_id.as_str()).or_insert(0) += 1;
            *out_degree.entry(src.node_id.as_str()).or_insert(0) += 1;
        }
    }

    // Check DecisionNode branches and ParallelJoinNode fan-in.
    for (id, node) in &node_map {
        if let NodeConfig::Decision {
            true_branch,
            false_branch,
            ..
        } = &node.config
        {
            if let Some(branches) = decision_branches.get(id) {
                for b in branches {
                    if b != true_branch && b != false_branch {
                        diagnostics.push(diag_err(
                            "GRAPH_DECISION_UNKNOWN_BRANCH",
                            source_path.clone(),
                            format!(
                                "DecisionNode '{}' has conditional edge branch '{}' not matching true_branch '{}' or false_branch '{}'",
                                id, b, true_branch, false_branch
                            ),
                        ));
                    }
                }
            }
        }
        if let NodeConfig::ParallelJoin { policy } = &node.config {
            let incoming = *in_degree.get(id).unwrap_or(&0);
            if incoming < 2 {
                diagnostics.push(diag_err(
                    "GRAPH_PARALLEL_JOIN_INSUFFICIENT_FANIN",
                    source_path.clone(),
                    format!(
                        "ParallelJoinNode '{}' requires at least 2 incoming edges, found {}",
                        id, incoming
                    ),
                ));
            }
            if let JoinPolicy::Quorum { min_success } = policy {
                if *min_success == 0 || (*min_success as usize) > incoming {
                    diagnostics.push(diag_err(
                        "GRAPH_PARALLEL_JOIN_INVALID_QUORUM",
                        source_path.clone(),
                        format!(
                            "ParallelJoinNode '{}' quorum min_success {} must be within 1..={}",
                            id, min_success, incoming
                        ),
                    ));
                }
            }
        }
    }

    // 3. Deterministic Kahn topological sort (acyclic check — rejects ordinary cycles!).
    let mut entry_nodes: Vec<String> = in_degree
        .iter()
        .filter(|&(_, deg)| *deg == 0)
        .map(|(id, _)| (*id).to_string())
        .collect();
    entry_nodes.sort();

    let mut terminal_nodes: Vec<String> = out_degree
        .iter()
        .filter(|&(_, deg)| *deg == 0)
        .map(|(id, _)| (*id).to_string())
        .collect();
    terminal_nodes.sort();

    if entry_nodes.is_empty() {
        diagnostics.push(diag_err(
            "GRAPH_NO_ENTRY_NODE",
            source_path.clone(),
            format!("scope '{scope_label}' has no entry node (in-degree 0); possible cycle"),
        ));
    }
    if terminal_nodes.is_empty() {
        diagnostics.push(diag_err(
            "GRAPH_NO_TERMINAL_NODE",
            source_path.clone(),
            format!("scope '{scope_label}' has no terminal node (out-degree 0); possible cycle"),
        ));
    }

    let mut work_in = in_degree.clone();
    let mut ready: BTreeSet<&str> = work_in
        .iter()
        .filter_map(|(id, deg)| (*deg == 0).then_some(*id))
        .collect();
    let mut topo_order: Vec<String> = Vec::with_capacity(node_map.len());

    while let Some(next_id) = ready.pop_first() {
        topo_order.push(next_id.to_string());
        if let Some(neighbors) = adj.get(next_id) {
            let mut sorted_neighbors = neighbors.clone();
            sorted_neighbors.sort_unstable();
            for dst in sorted_neighbors {
                if let Some(deg) = work_in.get_mut(dst) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(dst);
                    }
                }
            }
        }
    }

    if topo_order.len() != node_map.len() {
        diagnostics.push(diag_err(
            "GRAPH_CYCLE_DETECTED",
            source_path.clone(),
            format!(
                "scope '{scope_label}' contains an ordinary cycle; only explicit BoundedLoopNode is allowed"
            ),
        ));
    } else if !entry_nodes.is_empty() {
        // Reachability check from entry nodes.
        let mut visited: HashSet<&str> = HashSet::new();
        let mut queue: VecDeque<&str> = entry_nodes.iter().map(String::as_str).collect();
        while let Some(cur) = queue.pop_front() {
            if visited.insert(cur) {
                if let Some(neighbors) = adj.get(cur) {
                    for n in neighbors {
                        queue.push_back(n);
                    }
                }
            }
        }
        for id in node_map.keys() {
            if !visited.contains(id) {
                diagnostics.push(diag_err(
                    "GRAPH_UNREACHABLE_NODE",
                    source_path.clone(),
                    format!("node '{id}' in scope '{scope_label}' is unreachable"),
                ));
            }
        }
    }

    (topo_order, entry_nodes, terminal_nodes)
}

#[allow(clippy::too_many_arguments)]
fn validate_node_config(
    node: &GraphNodeSpec,
    scope_label: &str,
    nesting_depth: usize,
    source_path: &Option<String>,
    catalog: &CompileCatalog,
    stats: &mut ScopeStats,
    pinned_tools: &mut BTreeSet<String>,
    pinned_providers: &mut BTreeSet<String>,
    diagnostics: &mut Vec<HarnessDiagnostic>,
) {
    match &node.config {
        NodeConfig::Agent {
            provider_profile_id,
            prompt_template,
            allowed_tools,
            max_tokens,
            timeout_ms,
            ..
        } => {
            if provider_profile_id.trim().is_empty() {
                diagnostics.push(diag_err(
                    "AGENT_MISSING_PROVIDER_PROFILE",
                    source_path.clone(),
                    format!(
                        "AgentNode '{}' must declare provider_profile_id",
                        node.node_id
                    ),
                ));
            } else {
                pinned_providers.insert(provider_profile_id.clone());
                if catalog.enforce_catalog {
                    match catalog.providers.get(provider_profile_id) {
                        None => diagnostics.push(diag_err(
                            "AGENT_PROVIDER_NOT_FOUND",
                            source_path.clone(),
                            format!(
                                "AgentNode '{}' references unknown provider profile '{}'",
                                node.node_id, provider_profile_id
                            ),
                        )),
                        Some(p) if p.availability != ProviderAvailability::Enabled => {
                            diagnostics.push(diag_err(
                                "AGENT_PROVIDER_DISABLED",
                                source_path.clone(),
                                format!(
                                    "AgentNode '{}' references disabled provider profile '{}'",
                                    node.node_id, provider_profile_id
                                ),
                            ));
                        }
                        Some(p) => {
                            if let Some(req_tokens) = max_tokens {
                                if *req_tokens > p.capabilities.max_output_tokens {
                                    diagnostics.push(diag_err(
                                        "AGENT_MAX_TOKENS_EXCEEDS_CAPABILITY",
                                        source_path.clone(),
                                        format!(
                                            "AgentNode '{}' max_tokens {} exceeds model '{}' max_output_tokens {}",
                                            node.node_id, req_tokens, p.model_id, p.capabilities.max_output_tokens
                                        ),
                                    ));
                                }
                            }
                            if !allowed_tools.is_empty() && !p.capabilities.supports_tool_calling {
                                diagnostics.push(diag_err(
                                    "AGENT_PROVIDER_NO_TOOL_CALLING",
                                    source_path.clone(),
                                    format!(
                                        "AgentNode '{}' declares allowed_tools but provider '{}' does not support tool calling",
                                        node.node_id, provider_profile_id
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
            if prompt_template.trim().is_empty() {
                diagnostics.push(diag_err(
                    "AGENT_EMPTY_PROMPT",
                    source_path.clone(),
                    format!(
                        "AgentNode '{}' prompt_template must not be empty",
                        node.node_id
                    ),
                ));
            }
            check_optional_node_timeout(&node.node_id, *timeout_ms, source_path, diagnostics);
        }
        NodeConfig::Tool {
            tool_id,
            tool_version,
            idempotency_key_template: _,
            timeout_ms,
            ..
        } => {
            if tool_id.trim().is_empty() || tool_version.trim().is_empty() {
                diagnostics.push(diag_err(
                    "TOOL_MISSING_REF",
                    source_path.clone(),
                    format!(
                        "ToolNode '{}' must declare non-empty tool_id and tool_version",
                        node.node_id
                    ),
                ));
            } else {
                pinned_tools.insert(format!("{tool_id}@{tool_version}"));
                if catalog.enforce_catalog {
                    match catalog.tools.get(&(tool_id.clone(), tool_version.clone())) {
                        None => diagnostics.push(diag_err(
                            "TOOL_NOT_REGISTERED",
                            source_path.clone(),
                            format!(
                                "ToolNode '{}' references unregistered tool '{}@{}'",
                                node.node_id, tool_id, tool_version
                            ),
                        )),
                        Some(tool) if tool.availability != ToolAvailability::Enabled => {
                            diagnostics.push(diag_err(
                                "TOOL_NOT_ENABLED",
                                source_path.clone(),
                                format!(
                                    "ToolNode '{}' references {} tool '{}@{}'",
                                    node.node_id,
                                    tool.availability.as_str(),
                                    tool_id,
                                    tool_version
                                ),
                            ));
                        }
                        Some(tool) => {
                            if !tool.is_idempotent && node.retry.max_attempts > 1 {
                                diagnostics.push(diag_err(
                                    "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE",
                                    source_path.clone(),
                                    format!(
                                        "ToolNode '{}' sets retry max_attempts={} on non-idempotent tool '{}@{}'; automatic retry of non-idempotent tools is disabled because end-to-end idempotency_key deduplication is not yet guaranteed by ToolExecutor (allow_non_idempotent_with_key and idempotency_key_template do not override this check)",
                                        node.node_id, node.retry.max_attempts, tool_id, tool_version
                                    ),
                                ));
                            }
                        }
                    }
                } else if node.retry.max_attempts > 1 {
                    let catalog_non_idempotent = catalog
                        .tools
                        .get(&(tool_id.clone(), tool_version.clone()))
                        .map(|t| !t.is_idempotent)
                        .unwrap_or(false);
                    if catalog_non_idempotent || node.retry.allow_non_idempotent_with_key {
                        diagnostics.push(diag_err(
                            "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE",
                            source_path.clone(),
                            format!(
                                "ToolNode '{}' sets retry max_attempts={} on non-idempotent tool '{}@{}'; automatic retry of non-idempotent tools is disabled because end-to-end idempotency_key deduplication is not yet guaranteed by ToolExecutor",
                                node.node_id, node.retry.max_attempts, tool_id, tool_version
                            ),
                        ));
                    }
                }
            }
            check_optional_node_timeout(&node.node_id, *timeout_ms, source_path, diagnostics);
        }
        NodeConfig::Validator {
            validator_id,
            timeout_ms,
            ..
        } => {
            if validator_id.trim().is_empty() {
                diagnostics.push(diag_err(
                    "VALIDATOR_MISSING_ID",
                    source_path.clone(),
                    format!("ValidatorNode '{}' must declare validator_id", node.node_id),
                ));
            }
            check_optional_node_timeout(&node.node_id, *timeout_ms, source_path, diagnostics);
        }
        NodeConfig::ApprovalGate {
            scope_summary,
            ttl_minutes,
            ..
        } => {
            if scope_summary.trim().is_empty() {
                diagnostics.push(diag_err(
                    "APPROVAL_GATE_EMPTY_SCOPE",
                    source_path.clone(),
                    format!(
                        "ApprovalGateNode '{}' must declare non-empty scope_summary",
                        node.node_id
                    ),
                ));
            }
            if let Some(ttl) = ttl_minutes {
                if *ttl == 0 || *ttl > 1440 {
                    diagnostics.push(diag_err(
                        "APPROVAL_GATE_INVALID_TTL",
                        source_path.clone(),
                        format!(
                            "ApprovalGateNode '{}' ttl_minutes {} must be within 1..=1440",
                            node.node_id, ttl
                        ),
                    ));
                }
            }
        }
        NodeConfig::Decision {
            condition_expr,
            true_branch,
            false_branch,
        } => {
            if true_branch.trim().is_empty()
                || false_branch.trim().is_empty()
                || true_branch == false_branch
            {
                diagnostics.push(diag_err(
                    "DECISION_INVALID_BRANCH_NAMES",
                    source_path.clone(),
                    format!(
                        "DecisionNode '{}' must declare distinct non-empty true_branch and false_branch names",
                        node.node_id
                    ),
                ));
            }
            if let Err(err) = parse_expression(condition_expr) {
                diagnostics.push(diag_err(
                    "DECISION_INVALID_EXPRESSION",
                    source_path.clone(),
                    format!(
                        "DecisionNode '{}' expression failed static validation: {err}",
                        node.node_id
                    ),
                ));
            }
        }
        NodeConfig::ParallelJoin { .. } => {}
        NodeConfig::BoundedLoop {
            max_iterations,
            continue_expr,
            loop_timeout_ms,
            token_budget,
            body_nodes,
            body_edges,
        } => {
            if *max_iterations == 0 || *max_iterations > MAX_LOOP_ITERATIONS_CEILING {
                diagnostics.push(diag_err(
                    "LOOP_MAX_ITERATIONS_OUT_OF_BOUNDS",
                    source_path.clone(),
                    format!(
                        "BoundedLoopNode '{}' max_iterations {} must be within 1..={}",
                        node.node_id, max_iterations, MAX_LOOP_ITERATIONS_CEILING
                    ),
                ));
            }
            if *loop_timeout_ms == 0 || *loop_timeout_ms > MAX_RUN_TIMEOUT_MS_CEILING {
                diagnostics.push(diag_err(
                    "LOOP_TIMEOUT_OUT_OF_BOUNDS",
                    source_path.clone(),
                    format!(
                        "BoundedLoopNode '{}' loop_timeout_ms {} must be within 1..={}",
                        node.node_id, loop_timeout_ms, MAX_RUN_TIMEOUT_MS_CEILING
                    ),
                ));
            }
            if let Some(tb) = token_budget {
                if *tb == 0 || *tb > MAX_TOKEN_BUDGET_CEILING {
                    diagnostics.push(diag_err(
                        "LOOP_TOKEN_BUDGET_OUT_OF_BOUNDS",
                        source_path.clone(),
                        format!(
                            "BoundedLoopNode '{}' token_budget {} must be within 1..={}",
                            node.node_id, tb, MAX_TOKEN_BUDGET_CEILING
                        ),
                    ));
                }
            }
            if let Err(err) = parse_expression(continue_expr) {
                diagnostics.push(diag_err(
                    "LOOP_INVALID_CONTINUE_EXPRESSION",
                    source_path.clone(),
                    format!(
                        "BoundedLoopNode '{}' continue_expr failed static validation: {err}",
                        node.node_id
                    ),
                ));
            }

            let next_depth = nesting_depth + 1;
            if next_depth > MAX_LOOP_NESTING_DEPTH {
                diagnostics.push(diag_err(
                    "LOOP_MAX_NESTING_EXCEEDED",
                    source_path.clone(),
                    format!(
                        "BoundedLoopNode '{}' exceeds maximum nesting depth {}",
                        node.node_id, MAX_LOOP_NESTING_DEPTH
                    ),
                ));
            } else {
                let mut child_stats = ScopeStats::default();
                validate_scope(
                    body_nodes,
                    body_edges,
                    &format!("{scope_label}.loop({})", node.node_id),
                    next_depth,
                    MAX_COMBINED_LOOP_ITERATIONS_CEILING,
                    source_path,
                    catalog,
                    &mut child_stats,
                    pinned_tools,
                    pinned_providers,
                    diagnostics,
                );
                stats.total_nodes += child_stats.total_nodes;
                stats.total_edges += child_stats.total_edges;
                stats.max_depth = stats.max_depth.max(child_stats.max_depth);
                let nested_multiplier = if child_stats.combined_loop_iterations == 0 {
                    *max_iterations
                } else {
                    max_iterations.saturating_mul(child_stats.combined_loop_iterations)
                };
                stats.combined_loop_iterations = stats
                    .combined_loop_iterations
                    .saturating_add(nested_multiplier);
            }
        }
    }
}

fn check_optional_node_timeout(
    node_id: &str,
    timeout_ms: Option<u64>,
    source_path: &Option<String>,
    diagnostics: &mut Vec<HarnessDiagnostic>,
) {
    if let Some(ms) = timeout_ms {
        if ms == 0 || ms > MAX_NODE_TIMEOUT_MS_CEILING {
            diagnostics.push(diag_err(
                "GRAPH_NODE_TIMEOUT_OUT_OF_BOUNDS",
                source_path.clone(),
                format!(
                    "node '{}' timeout_ms {} must be within 1..={}",
                    node_id, ms, MAX_NODE_TIMEOUT_MS_CEILING
                ),
            ));
        }
    }
}

fn validate_budget(
    def: &GraphDefinition,
    source_path: &Option<String>,
    diagnostics: &mut Vec<HarnessDiagnostic>,
) {
    let b = &def.budget;
    if b.max_tokens == 0 || b.max_tokens > MAX_TOKEN_BUDGET_CEILING {
        diagnostics.push(diag_err(
            "GRAPH_BUDGET_TOKENS_OUT_OF_BOUNDS",
            source_path.clone(),
            format!(
                "budget.max_tokens {} must be within 1..={}",
                b.max_tokens, MAX_TOKEN_BUDGET_CEILING
            ),
        ));
    }
    if b.max_steps == 0 || b.max_steps > MAX_TOTAL_STEPS_CEILING {
        diagnostics.push(diag_err(
            "GRAPH_BUDGET_STEPS_OUT_OF_BOUNDS",
            source_path.clone(),
            format!(
                "budget.max_steps {} must be within 1..={}",
                b.max_steps, MAX_TOTAL_STEPS_CEILING
            ),
        ));
    }
    if b.max_elapsed_ms == 0 || b.max_elapsed_ms > MAX_RUN_TIMEOUT_MS_CEILING {
        diagnostics.push(diag_err(
            "GRAPH_BUDGET_ELAPSED_OUT_OF_BOUNDS",
            source_path.clone(),
            format!(
                "budget.max_elapsed_ms {} must be within 1..={}",
                b.max_elapsed_ms, MAX_RUN_TIMEOUT_MS_CEILING
            ),
        ));
    }
    if b.max_parallelism == 0 || b.max_parallelism > MAX_PARALLEL_WORKERS_CEILING {
        diagnostics.push(diag_err(
            "GRAPH_BUDGET_PARALLELISM_OUT_OF_BOUNDS",
            source_path.clone(),
            format!(
                "budget.max_parallelism {} must be within 1..={}",
                b.max_parallelism, MAX_PARALLEL_WORKERS_CEILING
            ),
        ));
    }
    if b.max_total_loop_iterations == 0
        || b.max_total_loop_iterations > MAX_COMBINED_LOOP_ITERATIONS_CEILING
    {
        diagnostics.push(diag_err(
            "GRAPH_BUDGET_LOOP_ITERATIONS_OUT_OF_BOUNDS",
            source_path.clone(),
            format!(
                "budget.max_total_loop_iterations {} must be within 1..={}",
                b.max_total_loop_iterations, MAX_COMBINED_LOOP_ITERATIONS_CEILING
            ),
        ));
    }
}

fn validate_port_list(
    ports: &[PortSpec],
    scope: &str,
    source_path: &Option<String>,
    diagnostics: &mut Vec<HarnessDiagnostic>,
) {
    let mut seen = HashSet::new();
    for port in ports {
        if !is_valid_identifier(&port.name) {
            diagnostics.push(diag_err(
                "GRAPH_INVALID_PORT_NAME",
                source_path.clone(),
                format!("{scope}: invalid port name '{}'", port.name),
            ));
        }
        if !seen.insert(port.name.as_str()) {
            diagnostics.push(diag_err(
                "GRAPH_DUPLICATE_PORT_NAME",
                source_path.clone(),
                format!("{scope}: duplicate port name '{}'", port.name),
            ));
        }
    }
}

fn is_valid_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_valid_semver(s: &str) -> bool {
    let core = s.split('-').next().unwrap_or(s);
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn overall_status(diags: &[HarnessDiagnostic]) -> ValidationStatus {
    if diags
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error)
    {
        ValidationStatus::Fail
    } else if diags.iter().any(|d| d.severity == DiagnosticSeverity::Warn) {
        ValidationStatus::Warn
    } else {
        ValidationStatus::Pass
    }
}

fn diag_err(code: &str, path: Option<String>, message: impl Into<String>) -> HarnessDiagnostic {
    HarnessDiagnostic {
        code: code.to_string(),
        severity: DiagnosticSeverity::Error,
        path,
        line: None,
        column: None,
        message: message.into(),
    }
}

fn fail_result(
    diagnostics: Vec<HarnessDiagnostic>,
    definition: Option<GraphDefinition>,
) -> GraphCompileResult {
    GraphCompileResult {
        status: ValidationStatus::Fail,
        diagnostics,
        definition,
        plan: None,
    }
}
