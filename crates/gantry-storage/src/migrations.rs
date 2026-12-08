use sha2::{Digest, Sha256};

/// All 20 canonical logical tables ratified by Mission 00 / REV-04.
pub const CANONICAL_TABLES: [&str; 20] = [
    // Domain 1: Registry & Harness Index
    "projects",
    "harness_snapshots",
    "harness_artifact_index",
    // Domain 2: Harness Change Governance
    "harness_change_requests",
    "change_request_items",
    "validation_reports",
    // Domain 3: Engineering Loop
    "missions",
    "tasks",
    "loop_evaluations",
    // Domain 4: Graph Runtime & Trace
    "graph_runs",
    "graph_node_executions",
    "checkpoints",
    "tool_invocations",
    // Domain 5: Governance & Approvals
    "approval_requests",
    "approval_decisions",
    "audit_events",
    // Domain 6: Reliability & Concurrency
    "execution_locks",
    "execution_journal",
    "event_stream",
    "idempotency_keys",
];

#[derive(Debug, Clone, Copy)]
pub struct SqlMigration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Ordered forward-only SQL migrations embedded from the workspace `migrations/` directory.
/// `0001_initial_schema.sql` is immutable after Mission 01 commit `5517914`.
pub const MIGRATIONS: &[SqlMigration] = &[
    SqlMigration {
        version: 1,
        name: "0001_initial_schema",
        sql: include_str!("../../../migrations/0001_initial_schema.sql"),
    },
    SqlMigration {
        version: 2,
        name: "0002_mission_02_harness_governance",
        sql: include_str!("../../../migrations/0002_mission_02_harness_governance.sql"),
    },
    SqlMigration {
        version: 3,
        name: "0003_mission_03_graph_tool_provider",
        sql: include_str!("../../../migrations/0003_mission_03_graph_tool_provider.sql"),
    },
    SqlMigration {
        version: 4,
        name: "0004_mission_04_engineering_loop",
        sql: include_str!("../../../migrations/0004_mission_04_engineering_loop.sql"),
    },
    SqlMigration {
        version: 5,
        name: "0005_personal_mvp_sequential_loop",
        sql: include_str!("../../../migrations/0005_personal_mvp_sequential_loop.sql"),
    },
];

pub fn sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}
