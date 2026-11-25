-- Gantry Engineering Platform — Mission 02 Additive Schema (Migration 0002)
-- Preserves migrations/0001_initial_schema.sql as immutable.
-- Adds narrowly scoped runtime/index metadata required by Project Registry,
-- Harness Scans, Baseline Validations, Change Plan Metadata, Atomic Apply Staging,
-- Rollback Links, and Intervention Tracking.

-- 1. Project extended metadata & platform-aware canonical root uniqueness key
CREATE TABLE IF NOT EXISTS project_metadata (
    project_id                TEXT PRIMARY KEY REFERENCES projects (project_id) ON DELETE CASCADE,
    display_root_path         TEXT NOT NULL,
    canonical_root_key        TEXT NOT NULL UNIQUE,
    description               TEXT NOT NULL DEFAULT '',
    adapter_capabilities_json TEXT NOT NULL DEFAULT '{}',
    last_scan_at              TEXT,
    last_scan_status          TEXT CHECK (last_scan_status IS NULL OR last_scan_status IN ('Succeeded', 'Failed')),
    last_snapshot_id          TEXT REFERENCES harness_snapshots (snapshot_id) ON DELETE SET NULL,
    updated_at                TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_project_metadata_canonical_key
    ON project_metadata (canonical_root_key);

-- 2. Immutable Harness scan run history (preserves last-known-good index on failure)
CREATE TABLE IF NOT EXISTS harness_scan_runs (
    scan_id          TEXT PRIMARY KEY,
    project_id       TEXT NOT NULL REFERENCES projects (project_id) ON DELETE CASCADE,
    snapshot_id      TEXT REFERENCES harness_snapshots (snapshot_id) ON DELETE SET NULL,
    status           TEXT NOT NULL CHECK (status IN ('Succeeded', 'Failed')),
    artifact_count   INTEGER NOT NULL DEFAULT 0 CHECK (artifact_count >= 0),
    warning_count    INTEGER NOT NULL DEFAULT 0 CHECK (warning_count >= 0),
    error_count      INTEGER NOT NULL DEFAULT 0 CHECK (error_count >= 0),
    diagnostics_json TEXT NOT NULL,
    started_at       TEXT NOT NULL,
    completed_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_harness_scan_runs_project_time
    ON harness_scan_runs (project_id, completed_at DESC);

-- 3. Harness baseline/scan validation reports (complementing validation_reports which requires change_id XOR run_id)
CREATE TABLE IF NOT EXISTS harness_validation_runs (
    report_id        TEXT PRIMARY KEY,
    project_id       TEXT NOT NULL REFERENCES projects (project_id) ON DELETE CASCADE,
    snapshot_id      TEXT REFERENCES harness_snapshots (snapshot_id) ON DELETE SET NULL,
    scope            TEXT NOT NULL CHECK (scope IN ('Scan', 'Baseline')),
    status           TEXT NOT NULL CHECK (status IN ('Pass', 'Warn', 'Fail')),
    content_digest   TEXT NOT NULL,
    diagnostics_json TEXT NOT NULL,
    started_at       TEXT NOT NULL,
    completed_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_harness_validation_runs_project_time
    ON harness_validation_runs (project_id, completed_at DESC);

-- 4. Change Request governance metadata (plan origin, plan version, validation binding, rollback link, intervention)
CREATE TABLE IF NOT EXISTS change_request_metadata (
    change_id                 TEXT PRIMARY KEY REFERENCES harness_change_requests (change_id) ON DELETE CASCADE,
    correlation_id            TEXT NOT NULL,
    plan_origin               TEXT NOT NULL CHECK (plan_origin IN ('Manual', 'Imported', 'PlannerAdapter', 'RollbackGenerated')),
    plan_version              INTEGER NOT NULL DEFAULT 0 CHECK (plan_version >= 0),
    validation_report_id      TEXT REFERENCES validation_reports (report_id) ON DELETE SET NULL,
    validation_status         TEXT CHECK (validation_status IS NULL OR validation_status IN ('Pass', 'Warn', 'Fail')),
    validation_plan_hash      TEXT,
    rollback_source_change_id TEXT REFERENCES harness_change_requests (change_id) ON DELETE SET NULL,
    requires_intervention     INTEGER NOT NULL DEFAULT 0 CHECK (requires_intervention IN (0, 1)),
    intervention_reason       TEXT,
    staging_rel_dir           TEXT,
    backup_rel_dir            TEXT,
    apply_summary_json        TEXT,
    updated_at                TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_change_request_metadata_rollback_source
    ON change_request_metadata (rollback_source_change_id);

CREATE INDEX IF NOT EXISTS idx_change_request_metadata_intervention
    ON change_request_metadata (requires_intervention);

-- 5. Per-item execution/rollback metadata (stores hashes/refs/order; file bytes stay on filesystem)
CREATE TABLE IF NOT EXISTS change_request_item_details (
    item_id              TEXT PRIMARY KEY REFERENCES change_request_items (item_id) ON DELETE CASCADE,
    change_id            TEXT NOT NULL REFERENCES harness_change_requests (change_id) ON DELETE CASCADE,
    seq_order            INTEGER NOT NULL CHECK (seq_order >= 1),
    expected_state       TEXT NOT NULL CHECK (expected_state IN ('Absent', 'Present')),
    rationale            TEXT NOT NULL,
    is_binary            INTEGER NOT NULL DEFAULT 0 CHECK (is_binary IN (0, 1)),
    old_size_bytes       INTEGER CHECK (old_size_bytes IS NULL OR old_size_bytes >= 0),
    new_size_bytes       INTEGER CHECK (new_size_bytes IS NULL OR new_size_bytes >= 0),
    staged_rel_path      TEXT,
    backup_rel_path      TEXT,
    apply_state          TEXT NOT NULL DEFAULT 'Pending' CHECK (apply_state IN (
        'Pending', 'Staged', 'BackedUp', 'Applied', 'RolledBack', 'Failed', 'NeedsIntervention'
    )),
    UNIQUE (change_id, seq_order)
);

CREATE INDEX IF NOT EXISTS idx_change_item_details_change_order
    ON change_request_item_details (change_id, seq_order);
