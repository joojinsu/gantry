use serde::{Deserialize, Serialize};

/// Hard resource and security ceilings enforced by the Graph compiler and runtime (§6).
pub const MAX_GRAPH_FILE_BYTES: usize = 512 * 1024;
pub const MAX_GRAPH_NODES: usize = 128;
pub const MAX_GRAPH_EDGES: usize = 512;
pub const MAX_LOOP_NESTING_DEPTH: usize = 2;
pub const MAX_EXPR_BYTES: usize = 1024;
pub const MAX_EXPR_DEPTH: usize = 16;
pub const MAX_EXPR_OPS: usize = 128;
pub const MAX_LOOP_ITERATIONS_CEILING: u32 = 100;
pub const MAX_COMBINED_LOOP_ITERATIONS_CEILING: u32 = 200;
pub const MAX_TOTAL_STEPS_CEILING: u32 = 500;
pub const MAX_PARALLEL_WORKERS_CEILING: u32 = 8;
pub const MAX_NODE_TIMEOUT_MS_CEILING: u64 = 300_000;
pub const MAX_RUN_TIMEOUT_MS_CEILING: u64 = 1_800_000;
pub const MAX_IO_PAYLOAD_BYTES: usize = 256 * 1024;
pub const MAX_TOOL_RESPONSE_BYTES: usize = 256 * 1024;
pub const MAX_PROVIDER_RESPONSE_BYTES: usize = 256 * 1024;
pub const MAX_RETRIES_CEILING: u32 = 5;
pub const MAX_CHECKPOINT_BYTES: usize = 512 * 1024;
pub const MAX_TOKEN_BUDGET_CEILING: u64 = 2_000_000;

/// Supported canonical Graph Definition schema version. Unknown versions fail closed.
pub const GRAPH_SCHEMA_VERSION: u32 = 1;

/// Compiler identifier pinned in every run snapshot.
pub const GRAPH_COMPILER_VERSION: &str = "gantry-graph-compiler/1.0.0";

/// Checkpoint payload schema version for integrity-checked persistence.
pub const CHECKPOINT_SCHEMA_VERSION: u32 = 1;

/// Execution budget declared on a GraphDefinition (bounded by hard ceilings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphBudget {
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u64,
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
    #[serde(default = "default_max_elapsed_ms")]
    pub max_elapsed_ms: u64,
    #[serde(default = "default_max_parallelism")]
    pub max_parallelism: u32,
    #[serde(default = "default_max_total_loop_iterations")]
    pub max_total_loop_iterations: u32,
}

fn default_max_tokens() -> u64 {
    100_000
}
fn default_max_steps() -> u32 {
    64
}
fn default_max_elapsed_ms() -> u64 {
    300_000
}
fn default_max_parallelism() -> u32 {
    4
}
fn default_max_total_loop_iterations() -> u32 {
    50
}

impl Default for GraphBudget {
    fn default() -> Self {
        Self {
            max_tokens: default_max_tokens(),
            max_steps: default_max_steps(),
            max_elapsed_ms: default_max_elapsed_ms(),
            max_parallelism: default_max_parallelism(),
            max_total_loop_iterations: default_max_total_loop_iterations(),
        }
    }
}
