-- Gantry Engineering Platform — Mission 04 Additive Schema (Migration 0004)
-- Preserves 0001_initial_schema.sql, 0002_mission_02_harness_governance.sql, and
-- 0003_mission_03_graph_tool_provider.sql byte-for-byte.
-- Reuses canonical tables: missions, tasks, loop_evaluations, graph_runs,
-- validation_reports, execution_locks, execution_journal, event_stream,
-- idempotency_keys, audit_events, harness_snapshots, projects.
-- Adds Loop runtime metadata, deterministic Task Graph bindings, single-active
-- TaskAttempt history, and extended Loop evaluation/retry-safety evidence.

-- 1. Extended Mission runtime state & deterministic plan pin
CREATE TABLE IF NOT EXISTS mission_runtime_state (
    mission_id            TEXT PRIMARY KEY REFERENCES missions (mission_id) ON DELETE CASCADE,
    plan_origin           TEXT NOT NULL CHECK (plan_origin IN ('Manual', 'Imported')),
    plan_hash             TEXT,
    plan_frozen_at        TEXT,
    retries_used          INTEGER NOT NULL DEFAULT 0 CHECK (retries_used >= 0),
    default_validator_id  TEXT NOT NULL DEFAULT 'harness_bundle',
    execution_policy_json TEXT NOT NULL,
    active_task_id        TEXT REFERENCES tasks (task_id) ON DELETE SET NULL,
    pause_requested       INTEGER NOT NULL DEFAULT 0 CHECK (pause_requested IN (0, 1)),
    paused_from_status    TEXT CHECK (
        paused_from_status IS NULL OR paused_from_status IN (
            'Requested', 'Analyzing', 'Planning', 'Executing', 'Validating',
            'Evaluating', 'Retrying', 'Blocked'
        )
    ),
    blocked_reason        TEXT,
    last_error_code       TEXT,
    last_error_message    TEXT,
    fencing_token         INTEGER NOT NULL DEFAULT 0 CHECK (fencing_token >= 0),
    started_at            TEXT,
    completed_at          TEXT,
    updated_at            TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mission_runtime_active_task
    ON mission_runtime_state (active_task_id);

-- 2. Task Graph/Validator runtime bindings & optimistic version
CREATE TABLE IF NOT EXISTS task_runtime_bindings (
    task_id                     TEXT PRIMARY KEY REFERENCES tasks (task_id) ON DELETE CASCADE,
    mission_id                  TEXT NOT NULL REFERENCES missions (mission_id) ON DELETE CASCADE,
    max_attempts                INTEGER NOT NULL DEFAULT 1 CHECK (max_attempts >= 1),
    graph_path                  TEXT,
    graph_id                    TEXT,
    graph_version               TEXT,
    graph_definition_digest     TEXT,
    graph_inputs_json           TEXT NOT NULL DEFAULT '{}',
    granted_permissions_json    TEXT NOT NULL DEFAULT '[]',
    validator_id                TEXT NOT NULL DEFAULT 'harness_bundle',
    validation_payload_json     TEXT NOT NULL DEFAULT '{}',
    latest_run_id               TEXT REFERENCES graph_runs (run_id) ON DELETE SET NULL,
    latest_evaluation_id        TEXT REFERENCES loop_evaluations (evaluation_id) ON DELETE SET NULL,
    latest_validation_report_id TEXT REFERENCES validation_reports (report_id) ON DELETE SET NULL,
    blocked_reason              TEXT,
    last_error_code             TEXT,
    last_error_message          TEXT,
    version                     INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    updated_at                  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_task_bindings_mission
    ON task_runtime_bindings (mission_id);

CREATE INDEX IF NOT EXISTS idx_task_bindings_latest_run
    ON task_runtime_bindings (latest_run_id);

-- 3. Append-preserving Task attempt history (1 attempt -> 1 distinct GraphRun; at most 1 active attempt per Task)
CREATE TABLE IF NOT EXISTS task_attempts (
    attempt_id                 TEXT PRIMARY KEY,
    mission_id                 TEXT NOT NULL REFERENCES missions (mission_id) ON DELETE CASCADE,
    task_id                    TEXT NOT NULL REFERENCES tasks (task_id) ON DELETE CASCADE,
    attempt_no                 INTEGER NOT NULL CHECK (attempt_no >= 1),
    run_id                     TEXT NOT NULL UNIQUE REFERENCES graph_runs (run_id) ON DELETE RESTRICT,
    status                     TEXT NOT NULL CHECK (status IN (
        'Queued', 'Running', 'Validating', 'Evaluating', 'WaitingApproval',
        'NeedsIntervention', 'Blocked', 'RetryableFailure', 'Completed', 'Failed', 'Cancelled'
    )),
    is_active                  INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    validation_report_id       TEXT REFERENCES validation_reports (report_id) ON DELETE SET NULL,
    validation_status          TEXT CHECK (validation_status IS NULL OR validation_status IN ('Pass', 'Warn', 'Fail')),
    validation_digest          TEXT,
    evaluation_id              TEXT REFERENCES loop_evaluations (evaluation_id) ON DELETE SET NULL,
    retry_safety_decision      TEXT CHECK (
        retry_safety_decision IS NULL OR retry_safety_decision IN ('SafeToRetry', 'RequiresIntervention', 'NotRetryable')
    ),
    retry_safety_reason        TEXT,
    retry_safety_evidence_json TEXT,
    error_code                 TEXT,
    error_message              TEXT,
    started_at                 TEXT NOT NULL,
    finished_at                TEXT,
    updated_at                 TEXT NOT NULL,
    UNIQUE (task_id, attempt_no)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_task_attempts_single_active
    ON task_attempts (task_id)
    WHERE is_active = 1;

CREATE INDEX IF NOT EXISTS idx_task_attempts_mission_started
    ON task_attempts (mission_id, started_at);

CREATE INDEX IF NOT EXISTS idx_task_attempts_task_attempt
    ON task_attempts (task_id, attempt_no);

-- 4. Extended Loop evaluation details linking evaluation, GraphRun, TaskAttempt, ValidationReport & RetrySafety
CREATE TABLE IF NOT EXISTS loop_evaluation_details (
    evaluation_id         TEXT PRIMARY KEY REFERENCES loop_evaluations (evaluation_id) ON DELETE CASCADE,
    run_id                TEXT REFERENCES graph_runs (run_id) ON DELETE SET NULL,
    attempt_id            TEXT REFERENCES task_attempts (attempt_id) ON DELETE SET NULL,
    validation_report_id  TEXT REFERENCES validation_reports (report_id) ON DELETE SET NULL,
    validation_status     TEXT CHECK (validation_status IS NULL OR validation_status IN ('Pass', 'Warn', 'Fail')),
    validation_digest     TEXT,
    retry_safety_decision TEXT NOT NULL CHECK (retry_safety_decision IN ('SafeToRetry', 'RequiresIntervention', 'NotRetryable')),
    retry_allowed         INTEGER NOT NULL CHECK (retry_allowed IN (0, 1)),
    retry_reason          TEXT NOT NULL,
    reason_code           TEXT NOT NULL,
    stage                 TEXT NOT NULL,
    next_mission_status   TEXT NOT NULL CHECK (next_mission_status IN (
        'Requested', 'Analyzing', 'Planning', 'Executing', 'Validating',
        'Evaluating', 'Retrying', 'Blocked', 'Paused', 'Completed', 'Failed', 'Cancelled'
    )),
    next_task_status      TEXT NOT NULL CHECK (next_task_status IN (
        'Pending', 'Queued', 'Running', 'Validating', 'Retrying',
        'Blocked', 'Completed', 'Failed', 'Cancelled'
    )),
    created_at            TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_loop_eval_details_run
    ON loop_evaluation_details (run_id);

CREATE INDEX IF NOT EXISTS idx_loop_eval_details_attempt
    ON loop_evaluation_details (attempt_id);
