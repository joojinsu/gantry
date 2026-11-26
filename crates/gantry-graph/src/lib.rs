//! Graph Runtime Core (ADR-0006, OD-003, REV-01, REV-09):
//! - Canonical JSON Graph Definition v1 & deterministic SHA-256 hashing
//! - Restricted side-effect-free Decision/Loop expression language (REV-09)
//! - Deterministic 8-stage static compiler & validator
//! - Typed Tool Registry & Agent Provider contracts
//! - Pure scheduler, budget enforcement, and integrity-checked Checkpoint model

pub mod compiler;
pub mod expr;
pub mod limits;
pub mod provider;
pub mod scheduler;
pub mod schema;
pub mod tools;

pub use compiler::{
    compile_graph_definition, compile_graph_json, CompileCatalog, CompiledGraphPlan,
    GraphCompileResult,
};
pub use expr::{
    eval_condition_str, evaluate_bool_expression, parse_expression, CompareOp, EvalContext, Expr,
    ExprError,
};
pub use limits::{
    GraphBudget, CHECKPOINT_SCHEMA_VERSION, GRAPH_COMPILER_VERSION, GRAPH_SCHEMA_VERSION,
    MAX_CHECKPOINT_BYTES, MAX_COMBINED_LOOP_ITERATIONS_CEILING, MAX_EXPR_BYTES, MAX_EXPR_DEPTH,
    MAX_EXPR_OPS, MAX_GRAPH_EDGES, MAX_GRAPH_FILE_BYTES, MAX_GRAPH_NODES, MAX_IO_PAYLOAD_BYTES,
    MAX_LOOP_ITERATIONS_CEILING, MAX_LOOP_NESTING_DEPTH, MAX_NODE_TIMEOUT_MS_CEILING,
    MAX_PARALLEL_WORKERS_CEILING, MAX_PROVIDER_RESPONSE_BYTES, MAX_RETRIES_CEILING,
    MAX_RUN_TIMEOUT_MS_CEILING, MAX_TOKEN_BUDGET_CEILING, MAX_TOOL_RESPONSE_BYTES,
    MAX_TOTAL_STEPS_CEILING,
};
pub use provider::{
    mask_secret_ref, validate_secret_ref, AgentFinishReason, AgentMessage, AgentProviderPort,
    AgentProviderProfile, AgentRequest, AgentResponse, AgentUsage, NormalizedProviderError,
    ProposedToolCall, ProviderAvailability, ProviderCapabilities, ProviderKind,
};
pub use scheduler::{
    check_budget_exceeded, compute_scope_schedule, BudgetExceededError, CheckpointPayload,
    GraphRunUsage, ScopeScheduleDecision,
};
pub use schema::{
    canonicalize_graph_definition, canonicalize_json_value, sha256_prefixed, EdgeKind,
    GraphDefinition, GraphEdgeSpec, GraphNodeSpec, GraphNodeType, GraphRunDescriptor,
    GraphSerializationFormat, JoinPolicy, NodeConfig, PortSpec, RetryPolicy, SimpleSchema,
    ValueType,
};
pub use tools::{
    redact_inline_secret_patterns, redact_sensitive_json, validate_value_against_schema,
    ToolAvailability, ToolDefinition, ToolError, ToolExecutorPort, ToolInvocationRequest,
    ToolInvocationResponse,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use gantry_domain::ValidationStatus;
    use serde_json::json;

    use super::*;

    fn sample_linear_graph() -> GraphDefinition {
        GraphDefinition {
            schema_version: GRAPH_SCHEMA_VERSION,
            graph_id: "sample-linear".to_string(),
            name: "Sample Linear".to_string(),
            version: "1.0.0".to_string(),
            description: "Two-step graph".to_string(),
            inputs: vec![PortSpec {
                name: "text".to_string(),
                value_type: ValueType::String,
                required: true,
            }],
            outputs: vec![PortSpec {
                name: "result".to_string(),
                value_type: ValueType::Object,
                required: true,
            }],
            budget: GraphBudget::default(),
            nodes: vec![
                GraphNodeSpec {
                    node_id: "n_tool".to_string(),
                    display_name: "Echo Tool".to_string(),
                    node_type: GraphNodeType::ToolNode,
                    inputs: vec![PortSpec {
                        name: "in".to_string(),
                        value_type: ValueType::String,
                        required: false,
                    }],
                    outputs: vec![PortSpec {
                        name: "out".to_string(),
                        value_type: ValueType::Object,
                        required: true,
                    }],
                    retry: RetryPolicy::default(),
                    config: NodeConfig::Tool {
                        tool_id: "gantry.echo".to_string(),
                        tool_version: "1.0.0".to_string(),
                        input_mapping: BTreeMap::new(),
                        static_args: BTreeMap::new(),
                        idempotency_key_template: None,
                        timeout_ms: Some(5_000),
                    },
                },
                GraphNodeSpec {
                    node_id: "n_val".to_string(),
                    display_name: "Validator".to_string(),
                    node_type: GraphNodeType::ValidatorNode,
                    inputs: vec![PortSpec {
                        name: "in".to_string(),
                        value_type: ValueType::Object,
                        required: true,
                    }],
                    outputs: vec![PortSpec {
                        name: "out".to_string(),
                        value_type: ValueType::Object,
                        required: true,
                    }],
                    retry: RetryPolicy::default(),
                    config: NodeConfig::Validator {
                        validator_id: "schema_check".to_string(),
                        include_harness_files: false,
                        timeout_ms: Some(5_000),
                    },
                },
            ],
            edges: vec![GraphEdgeSpec {
                edge_id: "e1".to_string(),
                from_node: "n_tool".to_string(),
                from_port: "out".to_string(),
                to_node: "n_val".to_string(),
                to_port: "in".to_string(),
                kind: EdgeKind::Control,
            }],
        }
    }

    #[test]
    fn canonicalization_and_compile_hash_are_deterministic_regardless_of_node_order() {
        let g1 = sample_linear_graph();
        let mut g2 = sample_linear_graph();
        g2.nodes.reverse();

        let r1 = compile_graph_definition(&g1, None, &CompileCatalog::default());
        let r2 = compile_graph_definition(&g2, None, &CompileCatalog::default());
        assert_eq!(
            r1.status,
            ValidationStatus::Pass,
            "diags: {:?}",
            r1.diagnostics
        );
        assert_eq!(r2.status, ValidationStatus::Pass);

        let p1 = r1.plan.expect("plan 1");
        let p2 = r2.plan.expect("plan 2");
        assert_eq!(p1.definition_digest, p2.definition_digest);
        assert_eq!(p1.compiled_plan_hash, p2.compiled_plan_hash);
        assert_eq!(p1.topological_order, vec!["n_tool", "n_val"]);
    }

    #[test]
    fn compiler_rejects_unknown_version_cycles_port_mismatch_and_excessive_loop() {
        // Unknown schema version
        let mut bad_ver = sample_linear_graph();
        bad_ver.schema_version = 99;
        let res = compile_graph_definition(&bad_ver, None, &CompileCatalog::default());
        assert_eq!(res.status, ValidationStatus::Fail);
        assert!(res
            .diagnostics
            .iter()
            .any(|d| d.code == "GRAPH_UNSUPPORTED_SCHEMA_VERSION"));

        // Ordinary cycle rejection
        let mut cyclic = sample_linear_graph();
        cyclic.edges.push(GraphEdgeSpec {
            edge_id: "e_back".to_string(),
            from_node: "n_val".to_string(),
            from_port: "out".to_string(),
            to_node: "n_tool".to_string(),
            to_port: "in".to_string(),
            kind: EdgeKind::Control,
        });
        let res = compile_graph_definition(&cyclic, None, &CompileCatalog::default());
        assert_eq!(res.status, ValidationStatus::Fail);
        assert!(res
            .diagnostics
            .iter()
            .any(|d| d.code == "GRAPH_CYCLE_DETECTED"));

        // Port type incompatibility
        let mut bad_port = sample_linear_graph();
        bad_port.nodes[1].inputs[0].value_type = ValueType::Integer;
        let res = compile_graph_definition(&bad_port, None, &CompileCatalog::default());
        assert_eq!(res.status, ValidationStatus::Fail);
        assert!(res
            .diagnostics
            .iter()
            .any(|d| d.code == "GRAPH_EDGE_TYPE_MISMATCH"));

        // Unbounded / excessive loop iterations
        let mut bad_loop = sample_linear_graph();
        bad_loop.nodes.push(GraphNodeSpec {
            node_id: "loop1".to_string(),
            display_name: "Too Many".to_string(),
            node_type: GraphNodeType::BoundedLoopNode,
            inputs: vec![],
            outputs: vec![],
            retry: RetryPolicy::default(),
            config: NodeConfig::BoundedLoop {
                max_iterations: MAX_LOOP_ITERATIONS_CEILING + 1,
                continue_expr: "$.loop.iteration < 5".to_string(),
                loop_timeout_ms: 10_000,
                token_budget: None,
                body_nodes: vec![GraphNodeSpec {
                    node_id: "b1".to_string(),
                    display_name: "Body".to_string(),
                    node_type: GraphNodeType::ValidatorNode,
                    inputs: vec![],
                    outputs: vec![],
                    retry: RetryPolicy::default(),
                    config: NodeConfig::Validator {
                        validator_id: "schema_check".to_string(),
                        include_harness_files: false,
                        timeout_ms: None,
                    },
                }],
                body_edges: vec![],
            },
        });
        let res = compile_graph_definition(&bad_loop, None, &CompileCatalog::default());
        assert_eq!(res.status, ValidationStatus::Fail);
        assert!(res
            .diagnostics
            .iter()
            .any(|d| d.code == "LOOP_MAX_ITERATIONS_OUT_OF_BOUNDS"));
    }

    #[test]
    fn rev09_expression_engine_enforces_strict_types_safety_and_limits() {
        let ctx = EvalContext::new(
            json!({ "score": 85, "env": "prod", "flag": true }),
            json!({ "n1": { "status": "Pass", "count": 2 } }),
            json!({ "iteration": 2 }),
            json!({ "remaining_tokens": 500 }),
        );

        assert!(eval_condition_str(
            "$.inputs.score >= 80 and $.nodes.n1.status == 'Pass' and exists($.inputs.flag)",
            &ctx
        )
        .expect("valid expr"));
        assert!(
            !eval_condition_str("not ($.inputs.flag == true) or /loop/iteration > 5", &ctx)
                .expect("json pointer expr")
        );

        // Strict typing: no silent coercion between string and integer
        assert!(matches!(
            eval_condition_str("$.inputs.score == '85'", &ctx),
            Err(ExprError::TypeMismatch { .. })
        ));

        // Missing path fails structured
        assert!(matches!(
            eval_condition_str("$.inputs.does_not_exist == true", &ctx),
            Err(ExprError::MissingPath { .. })
        ));
        assert!(!eval_condition_str("exists($.inputs.does_not_exist)", &ctx).expect("exists"));

        // Adversarial / injection strings rejected at parse time
        for hostile in [
            "eval('1+1')",
            "$.inputs.env == 'prod'; drop table graph_runs;",
            "$(rm -rf /)",
            "`whoami`",
            "$.secrets.api_key == 'x'",
            "__proto__.polluted == true",
        ] {
            assert!(
                parse_expression(hostile).is_err(),
                "hostile expression must fail: {hostile}"
            );
        }

        // Length & depth ceilings
        let long_expr = "true and ".repeat(200) + "true";
        assert!(matches!(
            parse_expression(&long_expr),
            Err(ExprError::TooLong { .. })
        ));
        let deep_expr = "(".repeat(MAX_EXPR_DEPTH + 4) + "true" + &")".repeat(MAX_EXPR_DEPTH + 4);
        assert!(matches!(
            parse_expression(&deep_expr),
            Err(ExprError::MaxDepthExceeded { .. })
        ));
    }

    #[test]
    fn rev09_budget_exhaustion_produces_terminal_budget_exceeded_error() {
        let budget = GraphBudget {
            max_tokens: 100,
            max_steps: 5,
            max_elapsed_ms: 1000,
            max_parallelism: 2,
            max_total_loop_iterations: 3,
        };
        let mut usage = GraphRunUsage::default();
        assert!(check_budget_exceeded(&budget, &usage).is_none());

        usage.total_tokens = 101;
        let err = check_budget_exceeded(&budget, &usage).expect("token budget exceeded");
        assert_eq!(err.code, "BudgetExceeded");
        assert_eq!(err.dimension, "tokens");

        usage.total_tokens = 50;
        usage.total_steps = 6;
        assert_eq!(
            check_budget_exceeded(&budget, &usage)
                .expect("steps")
                .dimension,
            "steps"
        );
    }

    #[test]
    fn secret_ref_validation_and_redaction_never_leak_raw_secrets() {
        assert!(validate_secret_ref("keychain://gantry/openai_key").is_ok());
        assert!(validate_secret_ref("env://GANTRY_OPENAI_KEY").is_ok());
        assert!(validate_secret_ref("sk-live-secret-12345").is_err());
        assert!(validate_secret_ref("https://example.com/secret").is_err());
        assert_eq!(
            mask_secret_ref(Some("keychain://gantry/openai_key")).as_deref(),
            Some("keychain://***_key")
        );

        let redacted = redact_sensitive_json(&json!({
            "api_key": "sk-1234567890",
            "nested": { "token": "ghp_abcdef", "note": "Bearer my-secret-token ok" },
            "safe": "hello"
        }));
        let serialized = redacted.to_string();
        assert!(!serialized.contains("sk-1234567890"));
        assert!(!serialized.contains("ghp_abcdef"));
        assert!(!serialized.contains("my-secret-token"));
        assert!(serialized.contains("[REDACTED]"));
        assert!(serialized.contains("hello"));
    }

    #[test]
    fn checkpoint_payload_roundtrip_and_tamper_detection() {
        let mut cp = CheckpointPayload::new("run_1");
        cp.journal_seq = 7;
        cp.usage.total_steps = 3;
        let (json, digest) = cp.encode_checked().expect("encode");
        let decoded = CheckpointPayload::decode_verified(&json, &digest).expect("decode");
        assert_eq!(decoded, cp);

        let tampered = json.replace("\"total_steps\":3", "\"total_steps\":999");
        assert!(CheckpointPayload::decode_verified(&tampered, &digest).is_err());
    }

    #[test]
    fn compiler_unconditionally_rejects_non_idempotent_tool_retries_even_with_key() {
        let non_idemp_tool = ToolDefinition {
            tool_id: "gantry.workspace_write".to_string(),
            version: "1.0.0".to_string(),
            project_id: None,
            display_name: "Workspace Write".to_string(),
            description: "Non-idempotent write".to_string(),
            input_schema: SimpleSchema::default(),
            output_schema: SimpleSchema::default(),
            capabilities: vec!["workspace.write".to_string()],
            required_permissions: vec!["workspace:write".to_string()],
            side_effect_class: gantry_domain::SideEffectClass::WorkspaceWrite,
            is_idempotent: false,
            timeout_ms: 5_000,
            max_output_bytes: 65_536,
            availability: ToolAvailability::Enabled,
        };
        let idemp_tool = ToolDefinition {
            tool_id: "gantry.workspace_read".to_string(),
            version: "1.0.0".to_string(),
            project_id: None,
            display_name: "Workspace Read".to_string(),
            description: "Idempotent read".to_string(),
            input_schema: SimpleSchema::default(),
            output_schema: SimpleSchema::default(),
            capabilities: vec!["workspace.read".to_string()],
            required_permissions: vec!["workspace:read".to_string()],
            side_effect_class: gantry_domain::SideEffectClass::ReadOnly,
            is_idempotent: true,
            timeout_ms: 5_000,
            max_output_bytes: 65_536,
            availability: ToolAvailability::Enabled,
        };

        let mut catalog = CompileCatalog {
            enforce_catalog: true,
            ..CompileCatalog::default()
        };
        catalog.tools.insert(
            ("gantry.workspace_write".to_string(), "1.0.0".to_string()),
            non_idemp_tool,
        );
        catalog.tools.insert(
            ("gantry.workspace_read".to_string(), "1.0.0".to_string()),
            idemp_tool,
        );

        // Case 1: non-idempotent + max_attempts=2 + allow=false -> FAIL
        let mut g1 = sample_linear_graph();
        g1.nodes[0].retry = RetryPolicy {
            max_attempts: 2,
            retry_on_transient_only: true,
            allow_non_idempotent_with_key: false,
        };
        g1.nodes[0].config = NodeConfig::Tool {
            tool_id: "gantry.workspace_write".to_string(),
            tool_version: "1.0.0".to_string(),
            input_mapping: BTreeMap::new(),
            static_args: BTreeMap::new(),
            idempotency_key_template: None,
            timeout_ms: Some(5_000),
        };
        let r1 = compile_graph_definition(&g1, None, &catalog);
        assert_eq!(r1.status, ValidationStatus::Fail);
        assert!(r1
            .diagnostics
            .iter()
            .any(|d| d.code == "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE"));

        // Case 2: non-idempotent + max_attempts=2 + allow=true + non-empty key template -> MUST ALSO FAIL (fail-closed)
        let mut g2 = g1.clone();
        g2.nodes[0].retry.allow_non_idempotent_with_key = true;
        g2.nodes[0].config = NodeConfig::Tool {
            tool_id: "gantry.workspace_write".to_string(),
            tool_version: "1.0.0".to_string(),
            input_mapping: BTreeMap::new(),
            static_args: BTreeMap::new(),
            idempotency_key_template: Some("{{run_id}}:{{node_id}}:1".to_string()),
            timeout_ms: Some(5_000),
        };
        let r2 = compile_graph_definition(&g2, None, &catalog);
        assert_eq!(r2.status, ValidationStatus::Fail);
        assert!(r2
            .diagnostics
            .iter()
            .any(|d| d.code == "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE"));

        // Also fail-closed when enforce_catalog=false if allow_non_idempotent_with_key=true & max_attempts>1
        let r2_no_cat = compile_graph_definition(&g2, None, &CompileCatalog::default());
        assert_eq!(r2_no_cat.status, ValidationStatus::Fail);
        assert!(r2_no_cat
            .diagnostics
            .iter()
            .any(|d| d.code == "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE"));

        // Case 3: non-idempotent + max_attempts=1 -> PASS
        let mut g3 = g1.clone();
        g3.nodes[0].retry.max_attempts = 1;
        let r3 = compile_graph_definition(&g3, None, &catalog);
        assert_eq!(
            r3.status,
            ValidationStatus::Pass,
            "diags: {:?}",
            r3.diagnostics
        );

        // Case 4: idempotent + max_attempts=3 -> PASS
        let mut g4 = sample_linear_graph();
        g4.nodes[0].retry = RetryPolicy {
            max_attempts: 3,
            retry_on_transient_only: true,
            allow_non_idempotent_with_key: false,
        };
        g4.nodes[0].config = NodeConfig::Tool {
            tool_id: "gantry.workspace_read".to_string(),
            tool_version: "1.0.0".to_string(),
            input_mapping: BTreeMap::new(),
            static_args: BTreeMap::new(),
            idempotency_key_template: None,
            timeout_ms: Some(5_000),
        };
        let r4 = compile_graph_definition(&g4, None, &catalog);
        assert_eq!(
            r4.status,
            ValidationStatus::Pass,
            "diags: {:?}",
            r4.diagnostics
        );
    }
}
