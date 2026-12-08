-- Gantry Engineering Platform — Personal MVP Sequential Loop Additive Schema (Migration 0005)
-- Strictly additive forward migration preserving 0001..0004 byte-for-byte.
-- Removes GraphRun as a prerequisite for sequential Task attempts while retaining
-- full backward compatibility for existing Graph-bound runs, checkpoints, and attempts.

-- 1. Per-project execution configuration, active selection & local Git/Agent/Test settings
CREATE TABLE IF NOT EXISTS project_execution_configs (
    project_id          TEXT PRIMARY KEY REFERENCES projects (project_id) ON DELETE CASCADE,
    is_active_selected  INTEGER NOT NULL DEFAULT 0 CHECK (is_active_selected IN (0, 1)),
    is_git_repo         INTEGER NOT NULL DEFAULT 0 CHECK (is_git_repo IN (0, 1)),
    git_default_branch  TEXT,
    agent_executable    TEXT,
    agent_args_json     TEXT NOT NULL DEFAULT '[]',
    agent_timeout_secs  INTEGER NOT NULL DEFAULT 300 CHECK (agent_timeout_secs >= 1),
    test_executable     TEXT,
    test_args_json      TEXT NOT NULL DEFAULT '[]',
    test_timeout_secs   INTEGER NOT NULL DEFAULT 300 CHECK (test_timeout_secs >= 1),
    allow_self_approval INTEGER NOT NULL DEFAULT 0 CHECK (allow_self_approval IN (0, 1)),
    push_enabled        INTEGER NOT NULL DEFAULT 0 CHECK (push_enabled = 0),
    updated_at          TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_project_exec_single_active_selected
    ON project_execution_configs (is_active_selected)
    WHERE is_active_selected = 1;

-- 2. Bounded daemon-owned Async Jobs (start / get / list / read-output / cancel)
CREATE TABLE IF NOT EXISTS async_jobs (
    job_id          TEXT PRIMARY KEY,
    project_id      TEXT REFERENCES projects (project_id) ON DELETE SET NULL,
    mission_id      TEXT REFERENCES missions (mission_id) ON DELETE SET NULL,
    task_id         TEXT REFERENCES tasks (task_id) ON DELETE SET NULL,
    operation       TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN (
        'Queued', 'Running', 'Succeeded', 'Failed', 'Cancelled', 'Interrupted'
    )),
    actor           TEXT NOT NULL,
    correlation_id  TEXT NOT NULL,
    idempotency_key TEXT,
    payload_json    TEXT NOT NULL DEFAULT '{}',
    result_json     TEXT,
    output_tail     TEXT NOT NULL DEFAULT '',
    error_code      TEXT,
    error_message   TEXT,
    created_at      TEXT NOT NULL,
    started_at      TEXT,
    finished_at     TEXT,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_async_jobs_status
    ON async_jobs (status, created_at);

CREATE INDEX IF NOT EXISTS idx_async_jobs_mission
    ON async_jobs (mission_id, created_at);

-- 3. Cryptographically bound Source Approvals (TaskExecution & GitCommit)
CREATE TABLE IF NOT EXISTS source_approvals (
    approval_id            TEXT PRIMARY KEY,
    project_id             TEXT NOT NULL REFERENCES projects (project_id) ON DELETE CASCADE,
    mission_id             TEXT REFERENCES missions (mission_id) ON DELETE SET NULL,
    task_id                TEXT REFERENCES tasks (task_id) ON DELETE SET NULL,
    exec_id                TEXT,
    approval_kind          TEXT NOT NULL CHECK (approval_kind IN ('TaskExecution', 'GitCommit')),
    status                 TEXT NOT NULL CHECK (status IN (
        'Pending', 'Approved', 'Rejected', 'Expired', 'Cancelled'
    )),
    canonical_project_root TEXT NOT NULL,
    base_git_head          TEXT NOT NULL,
    selected_files_json    TEXT NOT NULL DEFAULT '[]',
    diff_or_op_digest      TEXT NOT NULL,
    summary                TEXT NOT NULL,
    requested_by           TEXT NOT NULL,
    decided_by             TEXT,
    decision_rationale     TEXT,
    expires_at             TEXT NOT NULL,
    created_at             TEXT NOT NULL,
    decided_at             TEXT
);

CREATE INDEX IF NOT EXISTS idx_source_approvals_project
    ON source_approvals (project_id, status, created_at);

CREATE INDEX IF NOT EXISTS idx_source_approvals_exec
    ON source_approvals (exec_id);

-- 4. Graph-free Sequential Task Runs (at most 1 active per Mission and per Task)
CREATE TABLE IF NOT EXISTS sequential_task_runs (
    exec_id                        TEXT PRIMARY KEY,
    mission_id                     TEXT NOT NULL REFERENCES missions (mission_id) ON DELETE CASCADE,
    task_id                        TEXT NOT NULL REFERENCES tasks (task_id) ON DELETE CASCADE,
    project_id                     TEXT NOT NULL REFERENCES projects (project_id) ON DELETE CASCADE,
    attempt_no                     INTEGER NOT NULL CHECK (attempt_no >= 1),
    status                         TEXT NOT NULL CHECK (status IN (
        'Queued', 'WaitingApproval', 'Approved', 'RunningAgent', 'ValidatingHarness',
        'RunningTest', 'WaitingCommitApproval', 'Committing', 'Completed',
        'Failed', 'Cancelled', 'NeedsIntervention'
    )),
    is_active                      INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    base_git_head                  TEXT NOT NULL,
    approval_id                    TEXT REFERENCES source_approvals (approval_id) ON DELETE SET NULL,
    commit_approval_id             TEXT REFERENCES source_approvals (approval_id) ON DELETE SET NULL,
    agent_exec_id                  TEXT,
    test_exec_id                   TEXT,
    post_agent_validation_status   TEXT CHECK (
        post_agent_validation_status IS NULL OR post_agent_validation_status IN ('Pass', 'Warn', 'Fail')
    ),
    post_agent_validation_digest   TEXT,
    commit_sha                     TEXT,
    error_code                     TEXT,
    error_message                  TEXT,
    started_at                     TEXT NOT NULL,
    finished_at                    TEXT,
    updated_at                     TEXT NOT NULL,
    UNIQUE (task_id, attempt_no)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_seq_task_runs_single_active
    ON sequential_task_runs (mission_id)
    WHERE is_active = 1;

CREATE UNIQUE INDEX IF NOT EXISTS idx_seq_task_runs_single_active_task
    ON sequential_task_runs (task_id)
    WHERE is_active = 1;

-- 5. Real supervised OS Process Executions (Agent CLI & Project Test Runner)
CREATE TABLE IF NOT EXISTS process_executions (
    proc_id          TEXT PRIMARY KEY,
    project_id       TEXT NOT NULL REFERENCES projects (project_id) ON DELETE CASCADE,
    mission_id       TEXT REFERENCES missions (mission_id) ON DELETE SET NULL,
    task_id          TEXT REFERENCES tasks (task_id) ON DELETE SET NULL,
    exec_id          TEXT REFERENCES sequential_task_runs (exec_id) ON DELETE SET NULL,
    job_id           TEXT REFERENCES async_jobs (job_id) ON DELETE SET NULL,
    kind             TEXT NOT NULL CHECK (kind IN ('Agent', 'Test')),
    executable       TEXT NOT NULL,
    args_json        TEXT NOT NULL DEFAULT '[]',
    working_dir      TEXT NOT NULL,
    status           TEXT NOT NULL CHECK (status IN (
        'Running', 'Succeeded', 'Failed', 'TimedOut', 'Cancelled'
    )),
    exit_code        INTEGER,
    stdout_redacted  TEXT NOT NULL DEFAULT '',
    stderr_redacted  TEXT NOT NULL DEFAULT '',
    output_truncated INTEGER NOT NULL DEFAULT 0 CHECK (output_truncated IN (0, 1)),
    failure_reason   TEXT,
    started_at       TEXT NOT NULL,
    finished_at      TEXT,
    duration_ms      INTEGER CHECK (duration_ms IS NULL OR duration_ms >= 0),
    updated_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_process_exec_project
    ON process_executions (project_id, started_at);

CREATE INDEX IF NOT EXISTS idx_process_exec_exec_id
    ON process_executions (exec_id);

-- 6. Approved local Git commits
CREATE TABLE IF NOT EXISTS git_commit_records (
    commit_record_id   TEXT PRIMARY KEY,
    project_id         TEXT NOT NULL REFERENCES projects (project_id) ON DELETE CASCADE,
    mission_id         TEXT REFERENCES missions (mission_id) ON DELETE SET NULL,
    task_id            TEXT REFERENCES tasks (task_id) ON DELETE SET NULL,
    exec_id            TEXT REFERENCES sequential_task_runs (exec_id) ON DELETE SET NULL,
    approval_id        TEXT NOT NULL REFERENCES source_approvals (approval_id) ON DELETE RESTRICT,
    branch_name        TEXT NOT NULL,
    base_head_sha      TEXT NOT NULL,
    commit_sha         TEXT NOT NULL,
    commit_message     TEXT NOT NULL,
    staged_files_json  TEXT NOT NULL DEFAULT '[]',
    staged_diff_digest TEXT NOT NULL,
    created_by         TEXT NOT NULL,
    created_at         TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_git_commits_project
    ON git_commit_records (project_id, created_at);
