-- Gantry Engineering Platform — Initial Physical Schema (Migration 0001)
-- Covers all 20 canonical logical tables from docs/architecture/domain-and-data-model.md
-- Enforces Mission 00 review findings: REV-03, REV-04, REV-06, REV-07.
-- Requires PRAGMA foreign_keys = ON on every SQLite connection.

-- ============================================================================
-- Domain 1: Registry & Harness Index (3 tables)
-- ============================================================================

CREATE TABLE IF NOT EXISTS projects (
    project_id      TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    root_path       TEXT NOT NULL UNIQUE,
    adapter_profile TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('Active', 'Archived')),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_projects_status
    ON projects (status);

CREATE TABLE IF NOT EXISTS harness_snapshots (
    snapshot_id      TEXT PRIMARY KEY,
    project_id       TEXT NOT NULL REFERENCES projects (project_id) ON DELETE RESTRICT,
    manifest_version TEXT NOT NULL,
    content_digest   TEXT NOT NULL,
    created_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_harness_snapshots_project_created
    ON harness_snapshots (project_id, created_at);

CREATE TABLE IF NOT EXISTS harness_artifact_index (
    artifact_id      TEXT PRIMARY KEY,
    project_id       TEXT NOT NULL REFERENCES projects (project_id) ON DELETE CASCADE,
    snapshot_id      TEXT REFERENCES harness_snapshots (snapshot_id) ON DELETE SET NULL,
    artifact_kind    TEXT NOT NULL CHECK (artifact_kind IN (
        'Manifest', 'Skill', 'Policy', 'Validator', 'ReferenceDoc', 'GraphTemplate', 'AdapterConfig'
    )),
    logical_key      TEXT NOT NULL,
    relative_path    TEXT NOT NULL,
    semver           TEXT,
    content_sha256   TEXT NOT NULL,
    protection_level TEXT NOT NULL CHECK (protection_level IN ('AllowedWrite', 'Protected', 'Forbidden')),
    indexed_at       TEXT NOT NULL,
    UNIQUE (project_id, relative_path)
);

CREATE INDEX IF NOT EXISTS idx_harness_artifact_project_kind
    ON harness_artifact_index (project_id, artifact_kind);

-- ============================================================================
-- Domain 2: Harness Change Governance (2 base tables + validation_reports below)
-- ============================================================================

CREATE TABLE IF NOT EXISTS harness_change_requests (
    change_id         TEXT PRIMARY KEY,
    project_id        TEXT NOT NULL REFERENCES projects (project_id) ON DELETE RESTRICT,
    base_snapshot_id  TEXT REFERENCES harness_snapshots (snapshot_id) ON DELETE SET NULL,
    origin_type       TEXT NOT NULL CHECK (origin_type IN ('DirectEdit', 'AiNaturalLanguage', 'Rollback')),
    approval_mode     TEXT NOT NULL CHECK (approval_mode IN ('DirectUserCommit', 'ExplicitGate')),
    status            TEXT NOT NULL CHECK (status IN (
        'Requested', 'Planning', 'Planned', 'Validating', 'ValidationFailed',
        'PendingApproval', 'Approved', 'Applying', 'StaleConflict',
        'Applied', 'Rejected', 'Expired', 'RolledBack'
    )),
    prompt_or_summary TEXT NOT NULL,
    plan_hash         TEXT,
    created_by        TEXT NOT NULL,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_change_requests_project_status
    ON harness_change_requests (project_id, status);

CREATE TABLE IF NOT EXISTS change_request_items (
    item_id           TEXT PRIMARY KEY,
    change_id         TEXT NOT NULL REFERENCES harness_change_requests (change_id) ON DELETE CASCADE,
    relative_path     TEXT NOT NULL,
    operation         TEXT NOT NULL CHECK (operation IN ('Create', 'Modify', 'Delete')),
    pre_image_sha256  TEXT,
    post_image_sha256 TEXT,
    diff_text         TEXT,
    is_protected      INTEGER NOT NULL DEFAULT 0 CHECK (is_protected IN (0, 1)),
    created_at        TEXT NOT NULL,
    UNIQUE (change_id, relative_path)
);

CREATE INDEX IF NOT EXISTS idx_change_items_change
    ON change_request_items (change_id);

-- ============================================================================
-- Domain 3: Engineering Loop (3 tables)
-- ============================================================================

CREATE TABLE IF NOT EXISTS missions (
    mission_id   TEXT PRIMARY KEY,
    project_id   TEXT NOT NULL REFERENCES projects (project_id) ON DELETE RESTRICT,
    snapshot_id  TEXT NOT NULL REFERENCES harness_snapshots (snapshot_id) ON DELETE RESTRICT,
    title        TEXT NOT NULL,
    goal         TEXT NOT NULL,
    status       TEXT NOT NULL CHECK (status IN (
        'Requested', 'Analyzing', 'Planning', 'Executing', 'Validating',
        'Evaluating', 'Retrying', 'Blocked', 'Paused', 'Completed', 'Failed', 'Cancelled'
    )),
    retry_budget INTEGER NOT NULL DEFAULT 0 CHECK (retry_budget >= 0),
    version      INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    created_by   TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_missions_project_status
    ON missions (project_id, status);

CREATE TABLE IF NOT EXISTS tasks (
    task_id             TEXT PRIMARY KEY,
    mission_id          TEXT NOT NULL REFERENCES missions (mission_id) ON DELETE CASCADE,
    seq_no              INTEGER NOT NULL CHECK (seq_no >= 1),
    title               TEXT NOT NULL,
    acceptance_criteria TEXT NOT NULL,
    assigned_graph_ref  TEXT,
    status              TEXT NOT NULL CHECK (status IN (
        'Pending', 'Queued', 'Running', 'Validating', 'Retrying',
        'Blocked', 'Completed', 'Failed', 'Cancelled'
    )),
    attempt_count       INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE (mission_id, seq_no)
);

CREATE INDEX IF NOT EXISTS idx_tasks_mission_status
    ON tasks (mission_id, status);

CREATE TABLE IF NOT EXISTS loop_evaluations (
    evaluation_id TEXT PRIMARY KEY,
    mission_id    TEXT NOT NULL REFERENCES missions (mission_id) ON DELETE CASCADE,
    task_id       TEXT REFERENCES tasks (task_id) ON DELETE SET NULL,
    attempt_no    INTEGER NOT NULL CHECK (attempt_no >= 1),
    verdict       TEXT NOT NULL CHECK (verdict IN (
        'Pass', 'RetryableFailure', 'EscalationRequired', 'TerminalFailure'
    )),
    summary       TEXT NOT NULL,
    evidence_json TEXT NOT NULL,
    evaluated_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_loop_evaluations_mission
    ON loop_evaluations (mission_id, evaluated_at);

-- ============================================================================
-- Domain 4: Graph Runtime & Trace (4 tables)
-- ============================================================================

-- REV-03: project_id is NOT NULL FK; task_id is nullable FK for standalone Graph Studio runs.
-- REV-07: NeedsIntervention is an explicit GraphRun status.
CREATE TABLE IF NOT EXISTS graph_runs (
    run_id            TEXT PRIMARY KEY,
    project_id        TEXT NOT NULL REFERENCES projects (project_id) ON DELETE RESTRICT,
    task_id           TEXT REFERENCES tasks (task_id) ON DELETE SET NULL,
    graph_id          TEXT NOT NULL,
    graph_version     TEXT NOT NULL,
    definition_digest TEXT NOT NULL,
    status            TEXT NOT NULL CHECK (status IN (
        'Created', 'Queued', 'Running', 'WaitingApproval', 'Cancelling',
        'Interrupted', 'Recovering', 'NeedsIntervention', 'Succeeded', 'Failed', 'Cancelled'
    )),
    current_seq       INTEGER NOT NULL DEFAULT 0 CHECK (current_seq >= 0),
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_graph_runs_project_status
    ON graph_runs (project_id, status);

CREATE INDEX IF NOT EXISTS idx_graph_runs_task
    ON graph_runs (task_id);

CREATE TABLE IF NOT EXISTS graph_node_executions (
    node_exec_id  TEXT PRIMARY KEY,
    run_id        TEXT NOT NULL REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    node_id       TEXT NOT NULL,
    node_type     TEXT NOT NULL CHECK (node_type IN (
        'AgentNode', 'ToolNode', 'ValidatorNode', 'ApprovalGateNode',
        'DecisionNode', 'ParallelJoinNode', 'BoundedLoopNode'
    )),
    loop_path     TEXT NOT NULL DEFAULT '',
    attempt       INTEGER NOT NULL DEFAULT 1 CHECK (attempt >= 1),
    status        TEXT NOT NULL CHECK (status IN (
        'Queued', 'Running', 'WaitingApproval', 'Succeeded', 'Failed', 'Cancelled', 'Skipped'
    )),
    output_digest TEXT,
    started_at    TEXT,
    finished_at   TEXT,
    UNIQUE (run_id, node_id, loop_path, attempt)
);

CREATE INDEX IF NOT EXISTS idx_node_execs_run_status
    ON graph_node_executions (run_id, status);

CREATE TABLE IF NOT EXISTS checkpoints (
    checkpoint_id TEXT PRIMARY KEY,
    run_id        TEXT NOT NULL REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    journal_seq   INTEGER NOT NULL CHECK (journal_seq >= 0),
    state_json    TEXT NOT NULL,
    state_digest  TEXT NOT NULL,
    created_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_checkpoints_run_seq
    ON checkpoints (run_id, journal_seq DESC);

CREATE TABLE IF NOT EXISTS tool_invocations (
    invocation_id         TEXT PRIMARY KEY,
    run_id                TEXT NOT NULL REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    node_exec_id          TEXT NOT NULL REFERENCES graph_node_executions (node_exec_id) ON DELETE CASCADE,
    tool_id               TEXT NOT NULL,
    tool_version          TEXT NOT NULL,
    side_effect_class     TEXT NOT NULL CHECK (side_effect_class IN (
        'ReadOnly', 'WorkspaceWrite', 'ProcessExec', 'ExternalNetwork'
    )),
    is_idempotent         INTEGER NOT NULL CHECK (is_idempotent IN (0, 1)),
    args_summary_redacted TEXT NOT NULL,
    exit_code             INTEGER,
    duration_ms           INTEGER CHECK (duration_ms IS NULL OR duration_ms >= 0),
    output_digest         TEXT,
    invoked_at            TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tool_invocations_run
    ON tool_invocations (run_id, invoked_at);

CREATE INDEX IF NOT EXISTS idx_tool_invocations_node
    ON tool_invocations (node_exec_id);

-- Validation reports (Domain 2 — placed after graph_runs for topological FK ordering)
CREATE TABLE IF NOT EXISTS validation_reports (
    report_id       TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL REFERENCES projects (project_id) ON DELETE RESTRICT,
    change_id       TEXT REFERENCES harness_change_requests (change_id) ON DELETE CASCADE,
    run_id          TEXT REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    validator_id    TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('Pass', 'Warn', 'Fail')),
    violations_json TEXT NOT NULL,
    report_digest   TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    CHECK (
        (CASE WHEN change_id IS NOT NULL THEN 1 ELSE 0 END)
      + (CASE WHEN run_id IS NOT NULL THEN 1 ELSE 0 END)
        = 1
    )
);

CREATE INDEX IF NOT EXISTS idx_validation_reports_change
    ON validation_reports (change_id);

CREATE INDEX IF NOT EXISTS idx_validation_reports_run
    ON validation_reports (run_id);

-- ============================================================================
-- Domain 5: Governance & Approvals (3 tables)
-- ============================================================================

-- REV-04: Dedicated nullable target FKs instead of polymorphic (subject_type, subject_id).
-- Exactly one of change_id, run_id, node_exec_id must be non-NULL.
CREATE TABLE IF NOT EXISTS approval_requests (
    approval_id           TEXT PRIMARY KEY,
    project_id            TEXT NOT NULL REFERENCES projects (project_id) ON DELETE RESTRICT,
    change_id             TEXT REFERENCES harness_change_requests (change_id) ON DELETE CASCADE,
    run_id                TEXT REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    node_exec_id          TEXT REFERENCES graph_node_executions (node_exec_id) ON DELETE CASCADE,
    approval_mode         TEXT NOT NULL CHECK (approval_mode IN ('DirectUserCommit', 'ExplicitGate')),
    bound_hash            TEXT NOT NULL,
    pre_image_hashes_json TEXT NOT NULL,
    scope_summary         TEXT NOT NULL,
    status                TEXT NOT NULL CHECK (status IN (
        'Pending', 'Approved', 'Rejected', 'Expired', 'Cancelled'
    )),
    expires_at            TEXT NOT NULL,
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL,
    CHECK (
        (CASE WHEN change_id IS NOT NULL THEN 1 ELSE 0 END)
      + (CASE WHEN run_id IS NOT NULL THEN 1 ELSE 0 END)
      + (CASE WHEN node_exec_id IS NOT NULL THEN 1 ELSE 0 END)
        = 1
    )
);

CREATE INDEX IF NOT EXISTS idx_approval_requests_project_status
    ON approval_requests (project_id, status);

CREATE INDEX IF NOT EXISTS idx_approval_requests_change
    ON approval_requests (change_id);

CREATE INDEX IF NOT EXISTS idx_approval_requests_run
    ON approval_requests (run_id);

CREATE INDEX IF NOT EXISTS idx_approval_requests_node
    ON approval_requests (node_exec_id);

CREATE TABLE IF NOT EXISTS approval_decisions (
    decision_id   TEXT PRIMARY KEY,
    approval_id   TEXT NOT NULL REFERENCES approval_requests (approval_id) ON DELETE RESTRICT,
    decision      TEXT NOT NULL CHECK (decision IN ('Approved', 'Rejected')),
    approval_mode TEXT NOT NULL CHECK (approval_mode IN ('DirectUserCommit', 'ExplicitGate')),
    bound_hash    TEXT NOT NULL,
    actor         TEXT NOT NULL,
    rationale     TEXT NOT NULL,
    decided_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_approval_decisions_approval
    ON approval_decisions (approval_id, decided_at);

CREATE TABLE IF NOT EXISTS audit_events (
    audit_seq       INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id      TEXT REFERENCES projects (project_id) ON DELETE SET NULL,
    correlation_id  TEXT NOT NULL,
    actor           TEXT NOT NULL,
    action          TEXT NOT NULL,
    target_ref      TEXT NOT NULL,
    policy_decision TEXT NOT NULL,
    outcome         TEXT NOT NULL,
    details_digest  TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_audit_events_correlation
    ON audit_events (correlation_id);

CREATE INDEX IF NOT EXISTS idx_audit_events_project_time
    ON audit_events (project_id, created_at);

-- ============================================================================
-- Domain 6: Reliability & Concurrency (4 tables)
-- ============================================================================

CREATE TABLE IF NOT EXISTS execution_locks (
    resource_key  TEXT PRIMARY KEY,
    project_id    TEXT REFERENCES projects (project_id) ON DELETE CASCADE,
    owner_id      TEXT NOT NULL,
    fencing_token INTEGER NOT NULL CHECK (fencing_token >= 1),
    heartbeat_at  TEXT NOT NULL,
    expires_at    TEXT NOT NULL,
    acquired_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_execution_locks_expires
    ON execution_locks (expires_at);

CREATE INDEX IF NOT EXISTS idx_execution_locks_project
    ON execution_locks (project_id);

-- REV-07: Generalized execution_journal supporting both GraphRun and HarnessChange scopes.
CREATE TABLE IF NOT EXISTS execution_journal (
    journal_seq   INTEGER PRIMARY KEY AUTOINCREMENT,
    journal_scope TEXT NOT NULL CHECK (journal_scope IN ('GraphRun', 'HarnessChange')),
    run_id        TEXT REFERENCES graph_runs (run_id) ON DELETE CASCADE,
    change_id     TEXT REFERENCES harness_change_requests (change_id) ON DELETE CASCADE,
    entry_type    TEXT NOT NULL,
    payload_json  TEXT NOT NULL,
    prev_hash     TEXT NOT NULL,
    entry_hash    TEXT NOT NULL,
    recorded_at   TEXT NOT NULL,
    CHECK (
        (journal_scope = 'GraphRun' AND run_id IS NOT NULL AND change_id IS NULL)
        OR
        (journal_scope = 'HarnessChange' AND change_id IS NOT NULL AND run_id IS NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_execution_journal_run
    ON execution_journal (run_id, journal_seq);

CREATE INDEX IF NOT EXISTS idx_execution_journal_change
    ON execution_journal (change_id, journal_seq);

CREATE TABLE IF NOT EXISTS event_stream (
    event_seq      INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     TEXT REFERENCES projects (project_id) ON DELETE SET NULL,
    category       TEXT NOT NULL CHECK (category IN (
        'Harness', 'Loop', 'Graph', 'Approval', 'Lock', 'System'
    )),
    event_type     TEXT NOT NULL,
    correlation_id TEXT NOT NULL,
    entity_ref     TEXT NOT NULL,
    payload_json   TEXT NOT NULL,
    emitted_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_event_stream_project_seq
    ON event_stream (project_id, event_seq);

CREATE INDEX IF NOT EXISTS idx_event_stream_category_seq
    ON event_stream (category, event_seq);

CREATE TABLE IF NOT EXISTS idempotency_keys (
    idempotency_key TEXT PRIMARY KEY,
    command_name    TEXT NOT NULL,
    request_hash    TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('InProgress', 'Completed', 'Failed')),
    response_json   TEXT,
    created_at      TEXT NOT NULL,
    expires_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_idempotency_keys_expires
    ON idempotency_keys (expires_at);
