-- Gantry Engineering Platform — Mission 03 Additive Schema (Migration 0003)
-- Preserves 0001_initial_schema.sql and 0002_mission_02_harness_governance.sql byte-for-byte.
-- Reuses canonical tables from 0001: graph_runs, graph_node_executions, checkpoints,
-- tool_invocations, validation_reports, approval_requests, approval_decisions,
-- audit_events, execution_locks, execution_journal, event_stream, idempotency_keys.
-- Adds immutable run snapshots, per-node execution details, Tool Registry, and
-- Provider/Model Profiles (storing only opaque secret_ref, never raw credentials).

-- 1. Immutable Graph Run snapshot pinning definition, compiled plan, tools, providers, inputs, and budget
CREATE TABLE IF NOT EXISTS graph_run_snapshots (
    run_id                TEXT PRIMARY KEY REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    source_path           TEXT,
    compiler_version      TEXT NOT NULL,
    compiled_plan_hash    TEXT NOT NULL,
    definition_json       TEXT NOT NULL,
    pinned_tools_json     TEXT NOT NULL,
    pinned_providers_json TEXT NOT NULL,
    inputs_json           TEXT NOT NULL,
    inputs_digest         TEXT NOT NULL,
    budget_json           TEXT NOT NULL,
    usage_json            TEXT NOT NULL,
    error_code            TEXT,
    error_message         TEXT,
    intervention_reason   TEXT,
    correlation_id        TEXT NOT NULL,
    fencing_token         INTEGER NOT NULL DEFAULT 0 CHECK (fencing_token >= 0),
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_graph_run_snapshots_correlation
    ON graph_run_snapshots (correlation_id);

-- 2. Extended per-node execution payload, timing, error classification, and side-effect metadata
CREATE TABLE IF NOT EXISTS graph_node_execution_details (
    node_exec_id        TEXT PRIMARY KEY REFERENCES graph_node_executions (node_exec_id) ON DELETE CASCADE,
    run_id              TEXT NOT NULL REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    input_json          TEXT,
    output_json         TEXT,
    duration_ms         INTEGER CHECK (duration_ms IS NULL OR duration_ms >= 0),
    error_code          TEXT,
    error_message       TEXT,
    side_effect_class   TEXT CHECK (side_effect_class IS NULL OR side_effect_class IN (
        'ReadOnly', 'WorkspaceWrite', 'ProcessExec', 'ExternalNetwork'
    )),
    is_idempotent       INTEGER NOT NULL DEFAULT 1 CHECK (is_idempotent IN (0, 1)),
    provider_usage_json TEXT,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_graph_node_details_run
    ON graph_node_execution_details (run_id);

-- 3. Typed Tool Registry (global or project-scoped; zero secrets)
CREATE TABLE IF NOT EXISTS tool_registry (
    scope_key                 TEXT NOT NULL,
    tool_id                   TEXT NOT NULL,
    version                   TEXT NOT NULL,
    project_id                TEXT REFERENCES projects (project_id) ON DELETE CASCADE,
    display_name              TEXT NOT NULL,
    description               TEXT NOT NULL,
    input_schema_json         TEXT NOT NULL,
    output_schema_json        TEXT NOT NULL,
    capabilities_json         TEXT NOT NULL,
    required_permissions_json TEXT NOT NULL,
    side_effect_class         TEXT NOT NULL CHECK (side_effect_class IN (
        'ReadOnly', 'WorkspaceWrite', 'ProcessExec', 'ExternalNetwork'
    )),
    is_idempotent             INTEGER NOT NULL CHECK (is_idempotent IN (0, 1)),
    timeout_ms                INTEGER NOT NULL CHECK (timeout_ms > 0),
    max_output_bytes          INTEGER NOT NULL CHECK (max_output_bytes > 0),
    availability              TEXT NOT NULL CHECK (availability IN ('Enabled', 'Disabled', 'Deprecated')),
    created_at                TEXT NOT NULL,
    updated_at                TEXT NOT NULL,
    PRIMARY KEY (scope_key, tool_id, version),
    CHECK (
        (project_id IS NULL AND scope_key = 'global')
        OR
        (project_id IS NOT NULL AND scope_key = project_id)
    )
);

CREATE INDEX IF NOT EXISTS idx_tool_registry_project_avail
    ON tool_registry (project_id, availability);

-- 4. Agent Provider & Model Profiles (project or global scoped; opaque secret_ref only)
CREATE TABLE IF NOT EXISTS agent_provider_profiles (
    scope_key         TEXT NOT NULL,
    profile_id        TEXT NOT NULL,
    project_id        TEXT REFERENCES projects (project_id) ON DELETE CASCADE,
    provider_id       TEXT NOT NULL,
    provider_kind     TEXT NOT NULL CHECK (provider_kind IN (
        'Mock', 'OpenAiCompatible', 'AnthropicCompatible', 'GeminiCompatible', 'LocalOllama'
    )),
    provider_version  TEXT NOT NULL,
    model_id          TEXT NOT NULL,
    display_name      TEXT NOT NULL,
    secret_ref        TEXT CHECK (
        secret_ref IS NULL
        OR secret_ref LIKE 'keychain://%'
        OR secret_ref LIKE 'env://%'
    ),
    capabilities_json TEXT NOT NULL,
    availability      TEXT NOT NULL CHECK (availability IN ('Enabled', 'Disabled')),
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    PRIMARY KEY (scope_key, profile_id),
    CHECK (
        (project_id IS NULL AND scope_key = 'global')
        OR
        (project_id IS NOT NULL AND scope_key = project_id)
    )
);

CREATE INDEX IF NOT EXISTS idx_provider_profiles_project_avail
    ON agent_provider_profiles (project_id, availability);
