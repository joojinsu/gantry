use chrono::Duration;
use gantry_app::{
    AppError, AppResult, ApprovalDecisionRecord, ApprovalRequestRecord, AsyncJobPatch,
    AsyncJobRecord, AuditEventRecord, BindTaskGraphRow, ChangeItemRecord, ChangeRequestSummary,
    CheckpointRecord, CommitScanPayload, EventEnvelope, ExecutionLockInfo, GitCommitRecord,
    GraphNodeExecutionRecord, GraphRunSnapshotRow, GraphRunSummary, HarnessArtifactSummary,
    HarnessSnapshotSummary, HarnessValidationResult, IdempotencyCheckOutcome, JournalEntryRecord,
    LoopEvaluationRecord, MissionStatePatch, MissionSummary, NewApprovalRequestRow, NewAsyncJobRow,
    NewAuditEventRow, NewChangeRequestRow, NewChangeValidationRow, NewCheckpointRow,
    NewEventStreamRow, NewGitCommitRow, NewGraphRunRow, NewLoopEvaluationRow, NewMissionRow,
    NewNodeApprovalRequestRow, NewNodeExecutionRow, NewProcessExecutionRow, NewProjectRow,
    NewRunValidationReportRow, NewSequentialTaskRunRow, NewSourceApprovalRow, NewTaskAttemptRow,
    NewTaskRow, NewToolInvocationRow, ProcessExecutionPatch, ProcessExecutionRecord,
    ProjectExecutionConfig, ProjectRecord, RenewedLockInfo, ReplacePlanPayload,
    RunValidationReportRecord, SequentialTaskRunPatch, SequentialTaskRunRecord,
    SourceApprovalRecord, StoragePort, StorageStatus, TaskAttemptPatch, TaskAttemptRecord,
    TaskRecord, TaskStatePatch, ToolInvocationRecord, UpsertProjectExecutionConfigRow,
    VerifiedDeadOwnerProof, SINGLETON_LOCK_KEY, SINGLETON_RELEASED_OWNER_PREFIX,
};
use gantry_domain::{
    ApprovalDecisionId, ApprovalMode, ApprovalRequestId, ApprovalRequestStatus, ArtifactKind,
    AsyncJobId, ChangeItemId, ChangeOperationKind, ChangeOrigin, ChangeRequestId,
    ChangeRequestStatus, CorrelationId, ExpectedFileState, GraphRunId, GraphRunStatus,
    HarnessArtifactId, HarnessDiagnostic, HarnessSnapshotId, ItemApplyState, MissionId,
    NodeExecutionId, NodeExecutionStatus, PlanOrigin, ProcessExecutionId, ProjectId, ProjectStatus,
    ProtectionLevel, ScanId, SequentialExecId, TaskId, UtcTimestamp, ValidationReportId,
    ValidationStatus,
};
use gantry_graph::{
    AgentProviderProfile, GraphRunUsage, ProviderAvailability, ToolAvailability, ToolDefinition,
};
use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};

use crate::migrations::sha256_hex;
use crate::sqlite::{map_sql_err, SqliteStorage};

impl StoragePort for SqliteStorage {
    fn get_storage_status(&self) -> AppResult<StorageStatus> {
        self.query_storage_status()
    }

    fn insert_project(&self, row: &NewProjectRow) -> AppResult<ProjectRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "begin_insert_project")?;

        let dup_exists: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM projects p
                    LEFT JOIN project_metadata m ON m.project_id = p.project_id
                    WHERE p.root_path = ?1 OR m.canonical_root_key = ?2
                )",
                params![row.root_path, row.canonical_root_key],
                |r| r.get(0),
            )
            .map_err(|e| map_sql_err("check_duplicate_project_root", e))?;

        if dup_exists {
            return Err(AppError::Conflict {
                kind: "DUPLICATE_PROJECT_ROOT".to_string(),
                message: format!(
                    "project root '{}' is already registered",
                    row.display_root_path
                ),
            });
        }

        tx.execute(
            "INSERT INTO projects (project_id, name, root_path, adapter_profile, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'Active', ?5, ?5)",
            params![
                row.project_id.as_str(),
                row.name,
                row.root_path,
                row.adapter_profile,
                row.now_utc,
            ],
        )
        .map_err(|e| map_sql_err("insert_project", e))?;

        tx.execute(
            "INSERT INTO project_metadata (project_id, display_root_path, canonical_root_key, description, adapter_capabilities_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, '{}', ?5)",
            params![
                row.project_id.as_str(),
                row.display_root_path,
                row.canonical_root_key,
                row.description,
                row.now_utc,
            ],
        )
        .map_err(|e| map_sql_err("insert_project_metadata", e))?;

        tx.commit()
            .map_err(|e| map_sql_err("commit_insert_project", e))?;

        self.get_project(&row.project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Project".to_string(),
                id: row.project_id.to_string(),
            })
    }

    fn list_projects(&self) -> AppResult<Vec<ProjectRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(&format!(
                "{PROJECT_SELECT_SQL} ORDER BY p.created_at ASC, p.project_id ASC"
            ))
            .map_err(|e| map_sql_err("prepare_list_projects", e))?;
        let rows = stmt
            .query_map([], map_project_row)
            .map_err(|e| map_sql_err("list_projects", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_projects", e))?;
        Ok(rows)
    }

    fn get_project(&self, project_id: &ProjectId) -> AppResult<Option<ProjectRecord>> {
        let conn = self.open_connection()?;
        conn.query_row(
            &format!("{PROJECT_SELECT_SQL} WHERE p.project_id = ?1"),
            params![project_id.as_str()],
            map_project_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_project", e))
    }

    fn update_project_metadata(
        &self,
        project_id: &ProjectId,
        name: Option<&str>,
        adapter_profile: Option<&str>,
        description: Option<&str>,
        now_utc: &str,
    ) -> AppResult<ProjectRecord> {
        let existing = self
            .get_project(project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Project".to_string(),
                id: project_id.to_string(),
            })?;

        let next_name = name.unwrap_or(&existing.name);
        let next_profile = adapter_profile.unwrap_or(&existing.adapter_profile);
        let next_desc = description.unwrap_or(&existing.description);

        self.in_immediate_transaction("update_project_metadata", |tx| {
            tx.execute(
                "UPDATE projects SET name = ?1, adapter_profile = ?2, updated_at = ?3 WHERE project_id = ?4",
                params![next_name, next_profile, now_utc, project_id.as_str()],
            )?;
            tx.execute(
                "UPDATE project_metadata SET description = ?1, updated_at = ?2 WHERE project_id = ?3",
                params![next_desc, now_utc, project_id.as_str()],
            )?;
            Ok(())
        })?;

        self.get_project(project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Project".to_string(),
                id: project_id.to_string(),
            })
    }

    fn set_project_status(
        &self,
        project_id: &ProjectId,
        status: ProjectStatus,
        now_utc: &str,
    ) -> AppResult<ProjectRecord> {
        let status_str = match status {
            ProjectStatus::Active => "Active",
            ProjectStatus::Archived => "Archived",
        };
        let changed = self.in_immediate_transaction("set_project_status", |tx| {
            tx.execute(
                "UPDATE projects SET status = ?1, updated_at = ?2 WHERE project_id = ?3",
                params![status_str, now_utc, project_id.as_str()],
            )
        })?;
        if changed == 0 {
            return Err(AppError::NotFound {
                entity: "Project".to_string(),
                id: project_id.to_string(),
            });
        }
        self.get_project(project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Project".to_string(),
                id: project_id.to_string(),
            })
    }

    fn commit_harness_scan(
        &self,
        payload: &CommitScanPayload,
    ) -> AppResult<Vec<HarnessArtifactSummary>> {
        self.in_immediate_transaction("commit_harness_scan", |tx| {
            tx.execute(
                "INSERT INTO harness_snapshots (snapshot_id, project_id, manifest_version, content_digest, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    payload.snapshot_id.as_str(),
                    payload.project_id.as_str(),
                    payload.manifest_version,
                    payload.content_digest,
                    payload.completed_at,
                ],
            )?;

            tx.execute(
                "DELETE FROM harness_artifact_index WHERE project_id = ?1",
                params![payload.project_id.as_str()],
            )?;

            for art in &payload.artifacts {
                let art_id = HarnessArtifactId::new();
                tx.execute(
                    "INSERT INTO harness_artifact_index (
                        artifact_id, project_id, snapshot_id, artifact_kind, logical_key,
                        relative_path, semver, content_sha256, protection_level, indexed_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        art_id.as_str(),
                        payload.project_id.as_str(),
                        payload.snapshot_id.as_str(),
                        art.kind.as_str(),
                        art.logical_key,
                        art.relative_path,
                        art.semver,
                        art.content_sha256,
                        art.protection_level.as_str(),
                        payload.completed_at,
                    ],
                )?;
            }

            tx.execute(
                "INSERT INTO harness_scan_runs (
                    scan_id, project_id, snapshot_id, status, artifact_count,
                    warning_count, error_count, diagnostics_json, started_at, completed_at
                 ) VALUES (?1, ?2, ?3, 'Succeeded', ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    payload.scan_id.as_str(),
                    payload.project_id.as_str(),
                    payload.snapshot_id.as_str(),
                    payload.artifacts.len() as i64,
                    payload.warning_count as i64,
                    payload.error_count as i64,
                    payload.diagnostics_json,
                    payload.started_at,
                    payload.completed_at,
                ],
            )?;

            tx.execute(
                "INSERT INTO harness_validation_runs (
                    report_id, project_id, snapshot_id, scope, status,
                    content_digest, diagnostics_json, started_at, completed_at
                 ) VALUES (?1, ?2, ?3, 'Scan', ?4, ?5, ?6, ?7, ?8)",
                params![
                    payload.validation_report_id.as_str(),
                    payload.project_id.as_str(),
                    payload.snapshot_id.as_str(),
                    payload.status.as_str(),
                    payload.content_digest,
                    payload.diagnostics_json,
                    payload.started_at,
                    payload.completed_at,
                ],
            )?;

            tx.execute(
                "UPDATE project_metadata
                 SET adapter_capabilities_json = ?1,
                     last_scan_at = ?2,
                     last_scan_status = 'Succeeded',
                     last_snapshot_id = ?3,
                     updated_at = ?2
                 WHERE project_id = ?4",
                params![
                    payload.capabilities_json,
                    payload.completed_at,
                    payload.snapshot_id.as_str(),
                    payload.project_id.as_str(),
                ],
            )?;

            Ok(())
        })?;

        self.list_harness_artifacts(&payload.project_id)
    }

    fn record_failed_scan(
        &self,
        scan_id: &ScanId,
        project_id: &ProjectId,
        diagnostics_json: &str,
        started_at: &str,
        completed_at: &str,
    ) -> AppResult<()> {
        // Preserves existing harness_artifact_index & last_snapshot_id untouched!
        self.in_immediate_transaction("record_failed_scan", |tx| {
            tx.execute(
                "INSERT INTO harness_scan_runs (
                    scan_id, project_id, snapshot_id, status, artifact_count,
                    warning_count, error_count, diagnostics_json, started_at, completed_at
                 ) VALUES (?1, ?2, NULL, 'Failed', 0, 0, 1, ?3, ?4, ?5)",
                params![
                    scan_id.as_str(),
                    project_id.as_str(),
                    diagnostics_json,
                    started_at,
                    completed_at,
                ],
            )?;
            tx.execute(
                "UPDATE project_metadata
                 SET last_scan_at = ?1, last_scan_status = 'Failed', updated_at = ?1
                 WHERE project_id = ?2",
                params![completed_at, project_id.as_str()],
            )?;
            Ok(())
        })
    }

    fn list_harness_artifacts(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Vec<HarnessArtifactSummary>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT artifact_id, project_id, snapshot_id, artifact_kind, logical_key,
                        relative_path, semver, content_sha256, protection_level, indexed_at
                 FROM harness_artifact_index
                 WHERE project_id = ?1
                 ORDER BY relative_path ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_artifacts", e))?;
        let rows = stmt
            .query_map(params![project_id.as_str()], map_artifact_row)
            .map_err(|e| map_sql_err("list_artifacts", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_artifacts", e))?;
        Ok(rows)
    }

    fn get_harness_artifact(
        &self,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<Option<HarnessArtifactSummary>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT artifact_id, project_id, snapshot_id, artifact_kind, logical_key,
                    relative_path, semver, content_sha256, protection_level, indexed_at
             FROM harness_artifact_index
             WHERE project_id = ?1 AND relative_path = ?2",
            params![project_id.as_str(), relative_path],
            map_artifact_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_harness_artifact", e))
    }

    fn get_latest_snapshot(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Option<HarnessSnapshotSummary>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT s.snapshot_id, s.project_id, s.manifest_version, s.content_digest,
                    (SELECT COUNT(*) FROM harness_artifact_index a WHERE a.snapshot_id = s.snapshot_id),
                    s.created_at
             FROM harness_snapshots s
             WHERE s.project_id = ?1
             ORDER BY s.created_at DESC, s.rowid DESC
             LIMIT 1",
            params![project_id.as_str()],
            map_snapshot_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_latest_snapshot", e))
    }

    fn get_snapshot_by_id(
        &self,
        snapshot_id: &HarnessSnapshotId,
    ) -> AppResult<Option<HarnessSnapshotSummary>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT s.snapshot_id, s.project_id, s.manifest_version, s.content_digest,
                    (SELECT COUNT(*) FROM harness_artifact_index a WHERE a.snapshot_id = s.snapshot_id),
                    s.created_at
             FROM harness_snapshots s
             WHERE s.snapshot_id = ?1",
            params![snapshot_id.as_str()],
            map_snapshot_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_snapshot_by_id", e))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_baseline_validation(
        &self,
        report_id: &ValidationReportId,
        project_id: &ProjectId,
        snapshot_id: Option<&HarnessSnapshotId>,
        status: ValidationStatus,
        content_digest: &str,
        diagnostics_json: &str,
        started_at: &str,
        completed_at: &str,
    ) -> AppResult<()> {
        self.in_immediate_transaction("record_baseline_validation", |tx| {
            tx.execute(
                "INSERT INTO harness_validation_runs (
                    report_id, project_id, snapshot_id, scope, status,
                    content_digest, diagnostics_json, started_at, completed_at
                 ) VALUES (?1, ?2, ?3, 'Baseline', ?4, ?5, ?6, ?7, ?8)",
                params![
                    report_id.as_str(),
                    project_id.as_str(),
                    snapshot_id.map(|s| s.as_str()),
                    status.as_str(),
                    content_digest,
                    diagnostics_json,
                    started_at,
                    completed_at,
                ],
            )?;
            Ok(())
        })
    }

    fn get_latest_baseline_validation(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Option<HarnessValidationResult>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT report_id, project_id, snapshot_id, scope, status,
                    content_digest, diagnostics_json, started_at, completed_at
             FROM harness_validation_runs
             WHERE project_id = ?1
             ORDER BY completed_at DESC, rowid DESC
             LIMIT 1",
            params![project_id.as_str()],
            |row| {
                let diag_str: String = row.get(6)?;
                let diagnostics: Vec<HarnessDiagnostic> =
                    serde_json::from_str(&diag_str).unwrap_or_default();
                let started = UtcTimestamp::parse_rfc3339(&row.get::<_, String>(7)?)
                    .unwrap_or_else(|_| UtcTimestamp::now());
                let completed = UtcTimestamp::parse_rfc3339(&row.get::<_, String>(8)?)
                    .unwrap_or_else(|_| UtcTimestamp::now());
                Ok(HarnessValidationResult {
                    report_id: ValidationReportId::parse(row.get::<_, String>(0)?)
                        .expect("valid report_id"),
                    project_id: ProjectId::parse(row.get::<_, String>(1)?)
                        .expect("valid project_id"),
                    snapshot_id: row
                        .get::<_, Option<String>>(2)?
                        .and_then(|s| HarnessSnapshotId::parse(s).ok()),
                    scope: row.get(3)?,
                    change_id: None,
                    status: parse_validation_status(&row.get::<_, String>(4)?),
                    content_digest: row.get(5)?,
                    diagnostics,
                    started_at: started,
                    completed_at: completed,
                })
            },
        )
        .optional()
        .map_err(|e| map_sql_err("get_latest_baseline_validation", e))
    }

    fn insert_change_request(&self, row: &NewChangeRequestRow) -> AppResult<ChangeRequestSummary> {
        self.in_immediate_transaction("insert_change_request", |tx| {
            tx.execute(
                "INSERT INTO harness_change_requests (
                    change_id, project_id, base_snapshot_id, origin_type, approval_mode,
                    status, prompt_or_summary, plan_hash, created_by, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'Requested', ?6, NULL, ?7, ?8, ?8)",
                params![
                    row.change_id.as_str(),
                    row.project_id.as_str(),
                    row.base_snapshot_id.as_ref().map(|s| s.as_str()),
                    row.origin_type,
                    approval_mode_str(row.approval_mode),
                    row.prompt_or_summary,
                    row.created_by,
                    row.now_utc,
                ],
            )?;
            tx.execute(
                "INSERT INTO change_request_metadata (
                    change_id, correlation_id, plan_origin, plan_version,
                    rollback_source_change_id, requires_intervention, updated_at
                 ) VALUES (?1, ?2, ?3, 0, ?4, 0, ?5)",
                params![
                    row.change_id.as_str(),
                    row.correlation_id,
                    row.plan_origin.as_str(),
                    row.rollback_source_change_id.as_ref().map(|s| s.as_str()),
                    row.now_utc,
                ],
            )?;
            Ok(())
        })?;

        self.get_change_request(&row.change_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ChangeRequest".to_string(),
                id: row.change_id.to_string(),
            })
    }

    fn get_change_request(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Option<ChangeRequestSummary>> {
        let conn = self.open_connection()?;
        conn.query_row(
            &format!("{CHANGE_SELECT_SQL} WHERE c.change_id = ?1"),
            params![change_id.as_str()],
            map_change_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_change_request", e))
    }

    fn list_change_requests(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>> {
        let conn = self.open_connection()?;
        match project_id {
            Some(pid) => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{CHANGE_SELECT_SQL} WHERE c.project_id = ?1 ORDER BY c.created_at DESC, c.rowid DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_changes", e))?;
                let rows = stmt
                    .query_map(params![pid.as_str()], map_change_row)
                    .map_err(|e| map_sql_err("list_changes", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_changes", e))?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{CHANGE_SELECT_SQL} ORDER BY c.created_at DESC, c.rowid DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_all_changes", e))?;
                let rows = stmt
                    .query_map([], map_change_row)
                    .map_err(|e| map_sql_err("list_all_changes", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_all_changes", e))?;
                Ok(rows)
            }
        }
    }

    fn replace_change_plan(&self, payload: &ReplacePlanPayload) -> AppResult<()> {
        self.in_immediate_transaction("replace_change_plan", |tx| {
            tx.execute(
                "DELETE FROM change_request_items WHERE change_id = ?1",
                params![payload.change_id.as_str()],
            )?;

            for item in &payload.items {
                tx.execute(
                    "INSERT INTO change_request_items (
                        item_id, change_id, relative_path, operation,
                        pre_image_sha256, post_image_sha256, diff_text, is_protected, created_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        item.item_id.as_str(),
                        payload.change_id.as_str(),
                        item.relative_path,
                        item.operation.as_str(),
                        item.pre_image_sha256,
                        item.post_image_sha256,
                        item.diff_text,
                        if item.is_protected { 1 } else { 0 },
                        payload.now_utc,
                    ],
                )?;

                tx.execute(
                    "INSERT INTO change_request_item_details (
                        item_id, change_id, seq_order, expected_state, rationale,
                        is_binary, old_size_bytes, new_size_bytes, staged_rel_path,
                        backup_rel_path, apply_state
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        item.item_id.as_str(),
                        payload.change_id.as_str(),
                        item.seq_order as i64,
                        item.expected_state.as_str(),
                        item.rationale,
                        if item.is_binary { 1 } else { 0 },
                        item.old_size_bytes.map(|v| v as i64),
                        item.new_size_bytes.map(|v| v as i64),
                        item.staged_rel_path,
                        item.backup_rel_path,
                        item.apply_state.as_str(),
                    ],
                )?;
            }

            tx.execute(
                "UPDATE harness_change_requests
                 SET status = ?1, plan_hash = ?2, approval_mode = ?3, updated_at = ?4
                 WHERE change_id = ?5",
                params![
                    change_status_str(payload.status),
                    payload.plan_hash,
                    approval_mode_str(payload.approval_mode),
                    payload.now_utc,
                    payload.change_id.as_str(),
                ],
            )?;

            tx.execute(
                "UPDATE change_request_metadata
                 SET plan_origin = ?1,
                     plan_version = ?2,
                     validation_report_id = NULL,
                     validation_status = NULL,
                     validation_plan_hash = NULL,
                     updated_at = ?3
                 WHERE change_id = ?4",
                params![
                    payload.plan_origin.as_str(),
                    payload.plan_version as i64,
                    payload.now_utc,
                    payload.change_id.as_str(),
                ],
            )?;

            Ok(())
        })
    }

    fn list_change_items(&self, change_id: &ChangeRequestId) -> AppResult<Vec<ChangeItemRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT i.item_id, i.change_id, d.seq_order, i.relative_path, i.operation,
                        d.expected_state, i.pre_image_sha256, i.post_image_sha256,
                        d.old_size_bytes, d.new_size_bytes, i.diff_text, i.is_protected,
                        d.is_binary, d.rationale, d.staged_rel_path, d.backup_rel_path, d.apply_state
                 FROM change_request_items i
                 JOIN change_request_item_details d ON d.item_id = i.item_id
                 WHERE i.change_id = ?1
                 ORDER BY d.seq_order ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_change_items", e))?;
        let rows = stmt
            .query_map(params![change_id.as_str()], map_change_item_row)
            .map_err(|e| map_sql_err("list_change_items", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_change_items", e))?;
        Ok(rows)
    }

    fn record_change_validation(&self, row: &NewChangeValidationRow) -> AppResult<()> {
        self.in_immediate_transaction("record_change_validation", |tx| {
            tx.execute(
                "INSERT INTO validation_reports (
                    report_id, project_id, change_id, run_id, validator_id,
                    status, violations_json, report_digest, created_at
                 ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8)",
                params![
                    row.report_id.as_str(),
                    row.project_id.as_str(),
                    row.change_id.as_str(),
                    row.validator_id,
                    row.status.as_str(),
                    row.violations_json,
                    row.report_digest,
                    row.now_utc,
                ],
            )?;
            tx.execute(
                "UPDATE harness_change_requests
                 SET status = ?1, updated_at = ?2
                 WHERE change_id = ?3",
                params![
                    change_status_str(row.next_change_status),
                    row.now_utc,
                    row.change_id.as_str(),
                ],
            )?;
            tx.execute(
                "UPDATE change_request_metadata
                 SET validation_report_id = ?1,
                     validation_status = ?2,
                     validation_plan_hash = ?3,
                     updated_at = ?4
                 WHERE change_id = ?5",
                params![
                    row.report_id.as_str(),
                    row.status.as_str(),
                    row.plan_hash,
                    row.now_utc,
                    row.change_id.as_str(),
                ],
            )?;
            Ok(())
        })
    }

    fn get_latest_change_validation(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Option<HarnessValidationResult>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT report_id, project_id, change_id, status, violations_json, report_digest, created_at
             FROM validation_reports
             WHERE change_id = ?1
             ORDER BY created_at DESC, rowid DESC
             LIMIT 1",
            params![change_id.as_str()],
            |row| {
                let diag_str: String = row.get(4)?;
                let diagnostics: Vec<HarnessDiagnostic> =
                    serde_json::from_str(&diag_str).unwrap_or_default();
                let ts = UtcTimestamp::parse_rfc3339(&row.get::<_, String>(6)?)
                    .unwrap_or_else(|_| UtcTimestamp::now());
                Ok(HarnessValidationResult {
                    report_id: ValidationReportId::parse(row.get::<_, String>(0)?)
                        .expect("valid report_id"),
                    project_id: ProjectId::parse(row.get::<_, String>(1)?)
                        .expect("valid project_id"),
                    scope: "ProposedChange".to_string(),
                    snapshot_id: None,
                    change_id: row
                        .get::<_, Option<String>>(2)?
                        .and_then(|s| ChangeRequestId::parse(s).ok()),
                    status: parse_validation_status(&row.get::<_, String>(3)?),
                    content_digest: row.get(5)?,
                    diagnostics,
                    started_at: ts,
                    completed_at: ts,
                })
            },
        )
        .optional()
        .map_err(|e| map_sql_err("get_latest_change_validation", e))
    }

    fn create_approval_request(
        &self,
        row: &NewApprovalRequestRow,
    ) -> AppResult<ApprovalRequestRecord> {
        self.in_immediate_transaction("create_approval_request", |tx| {
            tx.execute(
                "INSERT INTO approval_requests (
                    approval_id, project_id, change_id, run_id, node_exec_id,
                    approval_mode, bound_hash, pre_image_hashes_json, scope_summary,
                    status, expires_at, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, ?6, ?7, 'Pending', ?8, ?9, ?9)",
                params![
                    row.approval_id.as_str(),
                    row.project_id.as_str(),
                    row.change_id.as_str(),
                    approval_mode_str(row.approval_mode),
                    row.bound_hash,
                    row.pre_image_hashes_json,
                    row.scope_summary,
                    row.expires_at,
                    row.now_utc,
                ],
            )?;
            Ok(())
        })?;

        self.get_approval_request(&row.approval_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ApprovalRequest".to_string(),
                id: row.approval_id.to_string(),
            })
    }

    fn list_approvals_for_change(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Vec<ApprovalRequestRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT approval_id, project_id, change_id, run_id, node_exec_id, approval_mode,
                        bound_hash, pre_image_hashes_json, scope_summary, status, expires_at,
                        created_at, updated_at
                 FROM approval_requests
                 WHERE change_id = ?1
                 ORDER BY created_at DESC, rowid DESC",
            )
            .map_err(|e| map_sql_err("prepare_list_approvals", e))?;
        let mut list = stmt
            .query_map(params![change_id.as_str()], map_approval_row)
            .map_err(|e| map_sql_err("list_approvals", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_approvals", e))?;

        for apr in &mut list {
            apr.decisions = load_decisions_for_approval(&conn, &apr.approval_id)?;
        }
        Ok(list)
    }

    fn get_approval_request(
        &self,
        approval_id: &ApprovalRequestId,
    ) -> AppResult<Option<ApprovalRequestRecord>> {
        let conn = self.open_connection()?;
        let mut rec = conn
            .query_row(
                "SELECT approval_id, project_id, change_id, run_id, node_exec_id, approval_mode,
                        bound_hash, pre_image_hashes_json, scope_summary, status, expires_at,
                        created_at, updated_at
                 FROM approval_requests
                 WHERE approval_id = ?1",
                params![approval_id.as_str()],
                map_approval_row,
            )
            .optional()
            .map_err(|e| map_sql_err("get_approval_request", e))?;

        if let Some(ref mut apr) = rec {
            apr.decisions = load_decisions_for_approval(&conn, &apr.approval_id)?;
        }
        Ok(rec)
    }

    fn record_approval_decision(
        &self,
        decision: &ApprovalDecisionRecord,
        new_approval_status: ApprovalRequestStatus,
        new_change_status: Option<ChangeRequestStatus>,
        now_utc: &str,
    ) -> AppResult<()> {
        self.in_immediate_transaction("record_approval_decision", |tx| {
            tx.execute(
                "INSERT INTO approval_decisions (
                    decision_id, approval_id, decision, approval_mode, bound_hash,
                    actor, rationale, decided_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    decision.decision_id.as_str(),
                    decision.approval_id.as_str(),
                    decision.decision,
                    approval_mode_str(decision.approval_mode),
                    decision.bound_hash,
                    decision.actor,
                    decision.rationale,
                    decision.decided_at,
                ],
            )?;
            tx.execute(
                "UPDATE approval_requests SET status = ?1, updated_at = ?2 WHERE approval_id = ?3",
                params![
                    approval_status_str(new_approval_status),
                    now_utc,
                    decision.approval_id.as_str(),
                ],
            )?;

            if let Some(ch_status) = new_change_status {
                let change_id: Option<String> = tx
                    .query_row(
                        "SELECT change_id FROM approval_requests WHERE approval_id = ?1",
                        params![decision.approval_id.as_str()],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                if let Some(cid) = change_id {
                    tx.execute(
                        "UPDATE harness_change_requests SET status = ?1, updated_at = ?2 WHERE change_id = ?3",
                        params![change_status_str(ch_status), now_utc, cid],
                    )?;
                }
            }
            Ok(())
        })
    }

    fn invalidate_pending_approvals(
        &self,
        change_id: &ChangeRequestId,
        now_utc: &str,
    ) -> AppResult<()> {
        self.in_immediate_transaction("invalidate_pending_approvals", |tx| {
            tx.execute(
                "UPDATE approval_requests
                 SET status = 'Cancelled', updated_at = ?1
                 WHERE change_id = ?2 AND status IN ('Pending', 'Approved')",
                params![now_utc, change_id.as_str()],
            )?;
            Ok(())
        })
    }

    fn acquire_execution_lock(
        &self,
        resource_key: &str,
        project_id: Option<&ProjectId>,
        owner_id: &str,
        ttl_seconds: i64,
        now_utc: &str,
    ) -> AppResult<i64> {
        if resource_key == SINGLETON_LOCK_KEY {
            return Err(AppError::Conflict {
                kind: "SINGLETON_LOCK_PROTECTED".to_string(),
                message: "use claim_singleton_lock for system:engine:singleton".to_string(),
            });
        }
        let now_ts = UtcTimestamp::parse_rfc3339(now_utc).unwrap_or_else(|_| UtcTimestamp::now());
        let expires_at = UtcTimestamp::from_datetime(
            now_ts.as_datetime() + Duration::seconds(ttl_seconds.max(1)),
        )
        .to_rfc3339_utc();

        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "begin_acquire_lock")?;

        let existing: Option<(String, i64, String)> = tx
            .query_row(
                "SELECT owner_id, fencing_token, expires_at FROM execution_locks WHERE resource_key = ?1",
                params![resource_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| map_sql_err("query_execution_lock", e))?;

        let next_token = match existing {
            Some((cur_owner, cur_token, cur_expires)) => {
                let expired = UtcTimestamp::parse_rfc3339(&cur_expires)
                    .map(|exp| exp < now_ts)
                    .unwrap_or(true);
                if cur_owner != owner_id && !expired {
                    return Err(AppError::Conflict {
                        kind: "LOCK_CONFLICT".to_string(),
                        message: format!(
                            "resource '{resource_key}' is currently locked by '{cur_owner}' until {cur_expires}"
                        ),
                    });
                }
                let next = cur_token + 1;
                tx.execute(
                    "UPDATE execution_locks
                     SET project_id = ?1, owner_id = ?2, fencing_token = ?3,
                         heartbeat_at = ?4, expires_at = ?5, acquired_at = ?4
                     WHERE resource_key = ?6",
                    params![
                        project_id.map(|p| p.as_str()),
                        owner_id,
                        next,
                        now_utc,
                        expires_at,
                        resource_key,
                    ],
                )
                .map_err(|e| map_sql_err("update_execution_lock", e))?;
                next
            }
            None => {
                tx.execute(
                    "INSERT INTO execution_locks (
                        resource_key, project_id, owner_id, fencing_token,
                        heartbeat_at, expires_at, acquired_at
                     ) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?4)",
                    params![
                        resource_key,
                        project_id.map(|p| p.as_str()),
                        owner_id,
                        now_utc,
                        expires_at,
                    ],
                )
                .map_err(|e| map_sql_err("insert_execution_lock", e))?;
                1
            }
        };

        tx.commit()
            .map_err(|e| map_sql_err("commit_acquire_lock", e))?;
        Ok(next_token)
    }

    fn release_execution_lock(&self, resource_key: &str, owner_id: &str) -> AppResult<()> {
        if resource_key == SINGLETON_LOCK_KEY {
            return Err(AppError::Conflict {
                kind: "SINGLETON_LOCK_PROTECTED".to_string(),
                message: "use release_singleton_lock_in_place for system:engine:singleton"
                    .to_string(),
            });
        }
        self.in_immediate_transaction("release_execution_lock", |tx| {
            tx.execute(
                "DELETE FROM execution_locks WHERE resource_key = ?1 AND owner_id = ?2",
                params![resource_key, owner_id],
            )?;
            Ok(())
        })
    }

    fn update_change_status(
        &self,
        change_id: &ChangeRequestId,
        status: ChangeRequestStatus,
        requires_intervention: Option<bool>,
        intervention_reason: Option<&str>,
        now_utc: &str,
    ) -> AppResult<()> {
        self.in_immediate_transaction("update_change_status", |tx| {
            tx.execute(
                "UPDATE harness_change_requests SET status = ?1, updated_at = ?2 WHERE change_id = ?3",
                params![change_status_str(status), now_utc, change_id.as_str()],
            )?;
            if let Some(flag) = requires_intervention {
                tx.execute(
                    "UPDATE change_request_metadata
                     SET requires_intervention = ?1, intervention_reason = ?2, updated_at = ?3
                     WHERE change_id = ?4",
                    params![
                        if flag { 1 } else { 0 },
                        intervention_reason,
                        now_utc,
                        change_id.as_str(),
                    ],
                )?;
            }
            Ok(())
        })
    }

    fn update_change_item_apply_state(
        &self,
        item_id: &ChangeItemId,
        apply_state: ItemApplyState,
        backup_rel_path: Option<&str>,
    ) -> AppResult<()> {
        self.in_immediate_transaction("update_change_item_apply_state", |tx| {
            if let Some(bak) = backup_rel_path {
                tx.execute(
                    "UPDATE change_request_item_details
                     SET apply_state = ?1, backup_rel_path = ?2
                     WHERE item_id = ?3",
                    params![apply_state.as_str(), bak, item_id.as_str()],
                )?;
            } else {
                tx.execute(
                    "UPDATE change_request_item_details SET apply_state = ?1 WHERE item_id = ?2",
                    params![apply_state.as_str(), item_id.as_str()],
                )?;
            }
            Ok(())
        })
    }

    fn append_change_journal(
        &self,
        change_id: &ChangeRequestId,
        entry_type: &str,
        payload_json: &str,
        recorded_at: &str,
    ) -> AppResult<JournalEntryRecord> {
        self.in_immediate_transaction("append_change_journal", |tx| {
            let prev_hash: String = tx
                .query_row(
                    "SELECT entry_hash FROM execution_journal
                     WHERE journal_scope = 'HarnessChange' AND change_id = ?1
                     ORDER BY journal_seq DESC
                     LIMIT 1",
                    params![change_id.as_str()],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_else(|| "genesis".to_string());

            let chain_input =
                format!("{prev_hash}|{change_id}|{entry_type}|{payload_json}|{recorded_at}");
            let entry_hash = sha256_hex(&chain_input);

            tx.execute(
                "INSERT INTO execution_journal (
                    journal_scope, run_id, change_id, entry_type,
                    payload_json, prev_hash, entry_hash, recorded_at
                 ) VALUES ('HarnessChange', NULL, ?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    change_id.as_str(),
                    entry_type,
                    payload_json,
                    prev_hash,
                    entry_hash,
                    recorded_at,
                ],
            )?;
            let seq = tx.last_insert_rowid();
            Ok(JournalEntryRecord {
                journal_seq: seq,
                journal_scope: "HarnessChange".to_string(),
                change_id: Some(change_id.clone()),
                entry_type: entry_type.to_string(),
                payload_json: payload_json.to_string(),
                prev_hash,
                entry_hash,
                recorded_at: recorded_at.to_string(),
            })
        })
    }

    fn list_change_journal(
        &self,
        change_id: &ChangeRequestId,
    ) -> AppResult<Vec<JournalEntryRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT journal_seq, journal_scope, change_id, entry_type,
                        payload_json, prev_hash, entry_hash, recorded_at
                 FROM execution_journal
                 WHERE journal_scope = 'HarnessChange' AND change_id = ?1
                 ORDER BY journal_seq ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_journal", e))?;
        let rows = stmt
            .query_map(params![change_id.as_str()], |row| {
                Ok(JournalEntryRecord {
                    journal_seq: row.get(0)?,
                    journal_scope: row.get(1)?,
                    change_id: row
                        .get::<_, Option<String>>(2)?
                        .and_then(|s| ChangeRequestId::parse(s).ok()),
                    entry_type: row.get(3)?,
                    payload_json: row.get(4)?,
                    prev_hash: row.get(5)?,
                    entry_hash: row.get(6)?,
                    recorded_at: row.get(7)?,
                })
            })
            .map_err(|e| map_sql_err("list_journal", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_journal", e))?;
        Ok(rows)
    }

    fn list_recovery_change_requests(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ChangeRequestSummary>> {
        let conn = self.open_connection()?;
        match project_id {
            Some(pid) => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{CHANGE_SELECT_SQL} WHERE c.project_id = ?1 AND (c.status = 'Applying' OR m.requires_intervention = 1) ORDER BY c.updated_at DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_recovery", e))?;
                let rows = stmt
                    .query_map(params![pid.as_str()], map_change_row)
                    .map_err(|e| map_sql_err("list_recovery", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_recovery", e))?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{CHANGE_SELECT_SQL} WHERE c.status = 'Applying' OR m.requires_intervention = 1 ORDER BY c.updated_at DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_all_recovery", e))?;
                let rows = stmt
                    .query_map([], map_change_row)
                    .map_err(|e| map_sql_err("list_all_recovery", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_all_recovery", e))?;
                Ok(rows)
            }
        }
    }

    fn append_audit_event(&self, row: &NewAuditEventRow) -> AppResult<AuditEventRecord> {
        self.in_immediate_transaction("append_audit_event", |tx| {
            tx.execute(
                "INSERT INTO audit_events (
                    project_id, correlation_id, actor, action, target_ref,
                    policy_decision, outcome, details_digest, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    row.project_id.as_ref().map(|p| p.as_str()),
                    row.correlation_id,
                    row.actor,
                    row.action,
                    row.target_ref,
                    row.policy_decision,
                    row.outcome,
                    row.details_digest,
                    row.created_at,
                ],
            )?;
            let seq = tx.last_insert_rowid();
            Ok(AuditEventRecord {
                audit_seq: seq,
                project_id: row.project_id.clone(),
                correlation_id: row.correlation_id.clone(),
                actor: row.actor.clone(),
                action: row.action.clone(),
                target_ref: row.target_ref.clone(),
                policy_decision: row.policy_decision.clone(),
                outcome: row.outcome.clone(),
                details_digest: row.details_digest.clone(),
                created_at: row.created_at.clone(),
            })
        })
    }

    fn list_audit_events(
        &self,
        project_id: Option<&ProjectId>,
        limit: usize,
    ) -> AppResult<Vec<AuditEventRecord>> {
        let conn = self.open_connection()?;
        let lim = limit as i64;
        match project_id {
            Some(pid) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT audit_seq, project_id, correlation_id, actor, action,
                                target_ref, policy_decision, outcome, details_digest, created_at
                         FROM audit_events
                         WHERE project_id = ?1
                         ORDER BY audit_seq DESC
                         LIMIT ?2",
                    )
                    .map_err(|e| map_sql_err("prepare_list_audit", e))?;
                let rows = stmt
                    .query_map(params![pid.as_str(), lim], map_audit_row)
                    .map_err(|e| map_sql_err("list_audit", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_audit", e))?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn
                    .prepare(
                        "SELECT audit_seq, project_id, correlation_id, actor, action,
                                target_ref, policy_decision, outcome, details_digest, created_at
                         FROM audit_events
                         ORDER BY audit_seq DESC
                         LIMIT ?1",
                    )
                    .map_err(|e| map_sql_err("prepare_list_all_audit", e))?;
                let rows = stmt
                    .query_map(params![lim], map_audit_row)
                    .map_err(|e| map_sql_err("list_all_audit", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_all_audit", e))?;
                Ok(rows)
            }
        }
    }

    fn append_event_stream(&self, row: &NewEventStreamRow) -> AppResult<i64> {
        self.in_immediate_transaction("append_event_stream", |tx| {
            tx.execute(
                "INSERT INTO event_stream (
                    project_id, category, event_type, correlation_id,
                    entity_ref, payload_json, emitted_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    row.project_id.as_ref().map(|p| p.as_str()),
                    row.category,
                    row.event_type,
                    row.correlation_id,
                    row.entity_ref,
                    row.payload_json,
                    row.emitted_at,
                ],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    fn poll_event_stream(
        &self,
        project_id: Option<&ProjectId>,
        after_seq: i64,
        limit: usize,
    ) -> AppResult<(Vec<EventEnvelope>, i64)> {
        self.poll_event_stream_impl(project_id, after_seq, limit)
    }

    fn check_or_begin_idempotency(
        &self,
        idempotency_key: &str,
        command_name: &str,
        request_hash: &str,
        now_utc: &str,
        expires_at: &str,
    ) -> AppResult<IdempotencyCheckOutcome> {
        self.check_or_begin_idempotency_impl(
            idempotency_key,
            command_name,
            request_hash,
            now_utc,
            expires_at,
        )
    }

    fn complete_idempotency(
        &self,
        idempotency_key: &str,
        status: &str,
        response_json: Option<&str>,
    ) -> AppResult<()> {
        self.complete_idempotency_impl(idempotency_key, status, response_json)
    }

    fn verify_execution_lock_fencing(
        &self,
        resource_key: &str,
        owner_id: &str,
        expected_fencing_token: i64,
    ) -> AppResult<()> {
        self.verify_execution_lock_fencing_impl(resource_key, owner_id, expected_fencing_token)
    }

    fn get_execution_lock_info(&self, resource_key: &str) -> AppResult<Option<ExecutionLockInfo>> {
        self.get_execution_lock_info_impl(resource_key)
    }

    fn list_execution_locks(&self) -> AppResult<Vec<ExecutionLockInfo>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT resource_key, owner_id, fencing_token, heartbeat_at, expires_at
                 FROM execution_locks ORDER BY resource_key ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_execution_locks", e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ExecutionLockInfo {
                    resource_key: r.get(0)?,
                    owner_id: r.get(1)?,
                    fencing_token: r.get(2)?,
                    heartbeat_at: r.get(3)?,
                    expires_at: r.get(4)?,
                })
            })
            .map_err(|e| map_sql_err("query_list_execution_locks", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_execution_locks", e))?;
        Ok(rows)
    }

    fn renew_execution_lock(
        &self,
        resource_key: &str,
        owner_id: &str,
        expected_fencing_token: i64,
        ttl_seconds: i64,
        now_utc: &str,
    ) -> AppResult<RenewedLockInfo> {
        let now_ts = UtcTimestamp::parse_rfc3339(now_utc).map_err(|err| AppError::Conflict {
            kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
            message: format!("invalid renewal timestamp '{now_utc}': {err}"),
        })?;
        let new_expires_at = UtcTimestamp::from_datetime(
            now_ts.as_datetime() + Duration::seconds(ttl_seconds.max(1)),
        )
        .to_rfc3339_utc();

        let mut conn = self.open_connection()?;
        let tx = if resource_key == SINGLETON_LOCK_KEY {
            conn.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| map_sql_err("begin_renew_execution_lock", e))?
        } else {
            self.begin_fenced_immediate_tx(&mut conn, "begin_renew_execution_lock")?
        };

        let existing: Option<(String, i64, String)> = tx
            .query_row(
                "SELECT owner_id, fencing_token, expires_at FROM execution_locks WHERE resource_key = ?1",
                params![resource_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| map_sql_err("query_renew_execution_lock", e))?;

        let (cur_owner, cur_token, cur_expires) = existing.ok_or_else(|| AppError::Conflict {
            kind: "STALE_FENCING_TOKEN".to_string(),
            message: format!("execution lock '{resource_key}' missing on renewal"),
        })?;

        let parsed_exp =
            UtcTimestamp::parse_rfc3339(&cur_expires).map_err(|_| AppError::Conflict {
                kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                message: format!(
                    "execution lock '{resource_key}' has malformed expires_at '{cur_expires}'"
                ),
            })?;

        if cur_owner != owner_id || cur_token != expected_fencing_token {
            return Err(AppError::Conflict {
                kind: "STALE_FENCING_TOKEN".to_string(),
                message: format!(
                    "renewal rejected for '{resource_key}': expected '{owner_id}' token {expected_fencing_token}, found '{cur_owner}' token {cur_token}"
                ),
            });
        }

        if parsed_exp < now_ts {
            return Err(AppError::Conflict {
                kind: "LOCK_EXPIRED".to_string(),
                message: format!(
                    "execution lock '{resource_key}' expired at '{cur_expires}' before renewal at '{now_utc}'"
                ),
            });
        }

        let updated = tx
            .execute(
                "UPDATE execution_locks
                 SET heartbeat_at = ?1, expires_at = ?2
                 WHERE resource_key = ?3 AND owner_id = ?4 AND fencing_token = ?5",
                params![
                    now_utc,
                    new_expires_at,
                    resource_key,
                    owner_id,
                    expected_fencing_token
                ],
            )
            .map_err(|e| map_sql_err("update_renew_execution_lock", e))?;

        if updated != 1 {
            return Err(AppError::Conflict {
                kind: "STALE_FENCING_TOKEN".to_string(),
                message: format!("CAS update failed during renewal for '{resource_key}'"),
            });
        }

        tx.commit()
            .map_err(|e| map_sql_err("commit_renew_execution_lock", e))?;

        Ok(RenewedLockInfo {
            resource_key: resource_key.to_string(),
            owner_id: owner_id.to_string(),
            fencing_token: expected_fencing_token,
            heartbeat_at: now_utc.to_string(),
            expires_at: new_expires_at,
        })
    }

    fn claim_singleton_lock(
        &self,
        new_owner_id: &str,
        ttl_seconds: i64,
        now_utc: &str,
        dead_owner_proof: Option<&VerifiedDeadOwnerProof>,
    ) -> AppResult<i64> {
        let now_ts = UtcTimestamp::parse_rfc3339(now_utc).map_err(|err| AppError::Conflict {
            kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
            message: format!("invalid claim timestamp '{now_utc}': {err}"),
        })?;
        if new_owner_id.starts_with(SINGLETON_RELEASED_OWNER_PREFIX)
            || new_owner_id.trim().is_empty()
        {
            return Err(AppError::Conflict {
                kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                message: "invalid new singleton owner_id".to_string(),
            });
        }
        let expires_at = UtcTimestamp::from_datetime(
            now_ts.as_datetime() + Duration::seconds(ttl_seconds.max(1)),
        )
        .to_rfc3339_utc();

        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_claim_singleton_lock", e))?;

        let existing: Option<(String, i64, String)> = tx
            .query_row(
                "SELECT owner_id, fencing_token, expires_at FROM execution_locks WHERE resource_key = ?1",
                params![SINGLETON_LOCK_KEY],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| map_sql_err("query_claim_singleton_lock", e))?;

        let next_token = match existing {
            None => {
                tx.execute(
                    "INSERT INTO execution_locks (
                        resource_key, project_id, owner_id, fencing_token,
                        heartbeat_at, expires_at, acquired_at
                     ) VALUES (?1, NULL, ?2, 1, ?3, ?4, ?3)",
                    params![SINGLETON_LOCK_KEY, new_owner_id, now_utc, expires_at],
                )
                .map_err(|e| map_sql_err("insert_singleton_lock", e))?;
                1
            }
            Some((cur_owner, cur_token, cur_expires)) => {
                UtcTimestamp::parse_rfc3339(&cur_expires).map_err(|_| AppError::Conflict {
                    kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                    message: format!("singleton lock expires_at '{cur_expires}' is malformed"),
                })?;

                if !cur_owner.starts_with(SINGLETON_RELEASED_OWNER_PREFIX) {
                    let proof = dead_owner_proof.ok_or_else(|| AppError::Conflict {
                        kind: "LOCK_CONFLICT".to_string(),
                        message: format!(
                            "singleton lock is held by unreleased owner '{cur_owner}' without verified dead-owner proof"
                        ),
                    })?;
                    if proof.resource_key() != SINGLETON_LOCK_KEY
                        || proof.expected_owner_id() != cur_owner
                        || proof.expected_fencing_token() != cur_token
                    {
                        return Err(AppError::Conflict {
                            kind: "STALE_FENCING_TOKEN".to_string(),
                            message: format!(
                                "dead-owner proof mismatch for singleton: proof ({}, '{}', {}), db ('{}', {})",
                                proof.resource_key(),
                                proof.expected_owner_id(),
                                proof.expected_fencing_token(),
                                cur_owner,
                                cur_token
                            ),
                        });
                    }
                }

                let next = cur_token + 1;
                let updated = tx
                    .execute(
                        "UPDATE execution_locks
                         SET project_id = NULL, owner_id = ?1, fencing_token = ?2,
                             heartbeat_at = ?3, expires_at = ?4, acquired_at = ?3
                         WHERE resource_key = ?5 AND owner_id = ?6 AND fencing_token = ?7",
                        params![
                            new_owner_id,
                            next,
                            now_utc,
                            expires_at,
                            SINGLETON_LOCK_KEY,
                            cur_owner,
                            cur_token
                        ],
                    )
                    .map_err(|e| map_sql_err("cas_update_singleton_lock", e))?;

                if updated != 1 {
                    return Err(AppError::Conflict {
                        kind: "STALE_FENCING_TOKEN".to_string(),
                        message: "singleton CAS update lost concurrent race".to_string(),
                    });
                }
                next
            }
        };

        tx.commit()
            .map_err(|e| map_sql_err("commit_claim_singleton_lock", e))?;
        Ok(next_token)
    }

    fn release_singleton_lock_in_place(
        &self,
        owner_id: &str,
        expected_fencing_token: i64,
        now_utc: &str,
    ) -> AppResult<()> {
        UtcTimestamp::parse_rfc3339(now_utc).map_err(|err| AppError::Conflict {
            kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
            message: format!("invalid release timestamp '{now_utc}': {err}"),
        })?;
        let released_owner = format!("{SINGLETON_RELEASED_OWNER_PREFIX}{owner_id}");
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_release_singleton_lock_in_place", e))?;

        let updated = tx
            .execute(
                "UPDATE execution_locks
                 SET owner_id = ?1, heartbeat_at = ?2, expires_at = '1970-01-01T00:00:00Z'
                 WHERE resource_key = ?3 AND owner_id = ?4 AND fencing_token = ?5",
                params![
                    released_owner,
                    now_utc,
                    SINGLETON_LOCK_KEY,
                    owner_id,
                    expected_fencing_token
                ],
            )
            .map_err(|e| map_sql_err("update_release_singleton_lock_in_place", e))?;

        if updated != 1 {
            return Err(AppError::Conflict {
                kind: "STALE_FENCING_TOKEN".to_string(),
                message: format!(
                    "in-place singleton release rejected: owner '{owner_id}' token {expected_fencing_token} no longer owns lock"
                ),
            });
        }

        tx.commit()
            .map_err(|e| map_sql_err("commit_release_singleton_lock_in_place", e))?;
        Ok(())
    }

    fn insert_graph_run(&self, row: &NewGraphRunRow) -> AppResult<GraphRunSummary> {
        self.insert_graph_run_impl(row)
    }

    fn get_graph_run_snapshot(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Option<GraphRunSnapshotRow>> {
        self.get_graph_run_snapshot_impl(run_id)
    }

    fn list_graph_runs(&self, project_id: Option<&ProjectId>) -> AppResult<Vec<GraphRunSummary>> {
        self.list_graph_runs_impl(project_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn update_graph_run_state(
        &self,
        run_id: &GraphRunId,
        status: GraphRunStatus,
        current_seq: i64,
        usage: &GraphRunUsage,
        error_code: Option<&str>,
        error_message: Option<&str>,
        intervention_reason: Option<&str>,
        fencing_token: Option<i64>,
        now_utc: &str,
    ) -> AppResult<()> {
        self.update_graph_run_state_impl(
            run_id,
            status,
            current_seq,
            usage,
            error_code,
            error_message,
            intervention_reason,
            fencing_token,
            now_utc,
        )
    }

    fn insert_node_execution(
        &self,
        row: &NewNodeExecutionRow,
    ) -> AppResult<GraphNodeExecutionRecord> {
        self.insert_node_execution_impl(row)
    }

    #[allow(clippy::too_many_arguments)]
    fn update_node_execution(
        &self,
        node_exec_id: &NodeExecutionId,
        status: NodeExecutionStatus,
        output_digest: Option<&str>,
        output_json: Option<&str>,
        duration_ms: Option<u64>,
        error_code: Option<&str>,
        error_message: Option<&str>,
        provider_usage_json: Option<&str>,
        finished_at: Option<&str>,
        now_utc: &str,
    ) -> AppResult<()> {
        self.update_node_execution_impl(
            node_exec_id,
            status,
            output_digest,
            output_json,
            duration_ms,
            error_code,
            error_message,
            provider_usage_json,
            finished_at,
            now_utc,
        )
    }

    fn list_node_executions(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<GraphNodeExecutionRecord>> {
        self.list_node_executions_impl(run_id)
    }

    fn insert_tool_invocation(
        &self,
        row: &NewToolInvocationRow,
    ) -> AppResult<ToolInvocationRecord> {
        self.insert_tool_invocation_impl(row)
    }

    fn list_tool_invocations(&self, run_id: &GraphRunId) -> AppResult<Vec<ToolInvocationRecord>> {
        self.list_tool_invocations_impl(run_id)
    }

    fn insert_run_validation_report(&self, row: &NewRunValidationReportRow) -> AppResult<()> {
        self.insert_run_validation_report_impl(row)
    }

    fn insert_checkpoint(&self, row: &NewCheckpointRow) -> AppResult<CheckpointRecord> {
        self.insert_checkpoint_impl(row)
    }

    fn list_checkpoints(&self, run_id: &GraphRunId) -> AppResult<Vec<CheckpointRecord>> {
        self.list_checkpoints_impl(run_id)
    }

    fn append_graph_journal(
        &self,
        run_id: &GraphRunId,
        entry_type: &str,
        payload_json: &str,
        recorded_at: &str,
    ) -> AppResult<JournalEntryRecord> {
        self.append_graph_journal_impl(run_id, entry_type, payload_json, recorded_at)
    }

    fn list_graph_journal(&self, run_id: &GraphRunId) -> AppResult<Vec<JournalEntryRecord>> {
        self.list_graph_journal_impl(run_id)
    }

    fn create_node_approval_request(
        &self,
        row: &NewNodeApprovalRequestRow,
    ) -> AppResult<ApprovalRequestRecord> {
        self.create_node_approval_request_impl(row)
    }

    fn list_approvals_for_run(&self, run_id: &GraphRunId) -> AppResult<Vec<ApprovalRequestRecord>> {
        self.list_approvals_for_run_impl(run_id)
    }

    fn list_recovery_graph_runs(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>> {
        self.list_recovery_graph_runs_impl(project_id)
    }

    fn upsert_tool_definition(
        &self,
        tool: &ToolDefinition,
        allow_overwrite: bool,
        now_utc: &str,
    ) -> AppResult<(ToolDefinition, String, String)> {
        self.upsert_tool_definition_impl(tool, allow_overwrite, now_utc)
    }

    fn list_tool_definitions(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<(ToolDefinition, String, String)>> {
        self.list_tool_definitions_impl(project_id)
    }

    fn get_tool_definition(
        &self,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Option<(ToolDefinition, String, String)>> {
        self.get_tool_definition_impl(tool_id, version, project_id)
    }

    fn set_tool_availability(
        &self,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
        availability: ToolAvailability,
        now_utc: &str,
    ) -> AppResult<(ToolDefinition, String, String)> {
        self.set_tool_availability_impl(tool_id, version, project_id, availability, now_utc)
    }

    fn upsert_provider_profile(
        &self,
        profile: &AgentProviderProfile,
        allow_overwrite: bool,
        now_utc: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)> {
        self.upsert_provider_profile_impl(profile, allow_overwrite, now_utc)
    }

    fn list_provider_profiles(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<(AgentProviderProfile, String, String)>> {
        self.list_provider_profiles_impl(project_id)
    }

    fn get_provider_profile(
        &self,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Option<(AgentProviderProfile, String, String)>> {
        self.get_provider_profile_impl(profile_id, project_id)
    }

    fn set_provider_availability(
        &self,
        profile_id: &str,
        project_id: Option<&ProjectId>,
        availability: ProviderAvailability,
        now_utc: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)> {
        self.set_provider_availability_impl(profile_id, project_id, availability, now_utc)
    }

    fn insert_mission(&self, row: &NewMissionRow) -> AppResult<MissionSummary> {
        self.insert_mission_impl(row)
    }

    fn get_mission(&self, mission_id: &MissionId) -> AppResult<Option<MissionSummary>> {
        self.get_mission_impl(mission_id)
    }

    fn list_missions(&self, project_id: Option<&ProjectId>) -> AppResult<Vec<MissionSummary>> {
        self.list_missions_impl(project_id)
    }

    fn update_mission_metadata(
        &self,
        mission_id: &MissionId,
        expected_version: u32,
        title: Option<&str>,
        goal: Option<&str>,
        retry_budget: Option<u32>,
        default_validator_id: Option<&str>,
        execution_policy_json: Option<&str>,
        now_utc: &str,
    ) -> AppResult<MissionSummary> {
        self.update_mission_metadata_impl(
            mission_id,
            expected_version,
            title,
            goal,
            retry_budget,
            default_validator_id,
            execution_policy_json,
            now_utc,
        )
    }

    fn update_mission_runtime_state(&self, patch: &MissionStatePatch) -> AppResult<MissionSummary> {
        self.update_mission_runtime_state_impl(patch)
    }

    fn insert_task(&self, row: &NewTaskRow) -> AppResult<TaskRecord> {
        self.insert_task_impl(row)
    }

    fn get_task(&self, task_id: &TaskId) -> AppResult<Option<TaskRecord>> {
        self.get_task_impl(task_id)
    }

    fn list_tasks_for_mission(&self, mission_id: &MissionId) -> AppResult<Vec<TaskRecord>> {
        self.list_tasks_for_mission_impl(mission_id)
    }

    fn update_task_metadata(
        &self,
        task_id: &TaskId,
        expected_version: u32,
        title: Option<&str>,
        acceptance_criteria: Option<&str>,
        max_attempts: Option<u32>,
        validator_id: Option<&str>,
        validation_payload_json: Option<&str>,
        now_utc: &str,
    ) -> AppResult<TaskRecord> {
        self.update_task_metadata_impl(
            task_id,
            expected_version,
            title,
            acceptance_criteria,
            max_attempts,
            validator_id,
            validation_payload_json,
            now_utc,
        )
    }

    fn bind_task_graph_row(&self, row: &BindTaskGraphRow) -> AppResult<TaskRecord> {
        self.bind_task_graph_row_impl(row)
    }

    fn reorder_mission_tasks(
        &self,
        mission_id: &MissionId,
        expected_mission_version: u32,
        ordered_task_ids: &[TaskId],
        now_utc: &str,
    ) -> AppResult<Vec<TaskRecord>> {
        self.reorder_mission_tasks_impl(
            mission_id,
            expected_mission_version,
            ordered_task_ids,
            now_utc,
        )
    }

    fn update_task_runtime_state(&self, patch: &TaskStatePatch) -> AppResult<TaskRecord> {
        self.update_task_runtime_state_impl(patch)
    }

    fn insert_task_attempt(&self, row: &NewTaskAttemptRow) -> AppResult<TaskAttemptRecord> {
        self.insert_task_attempt_impl(row)
    }

    fn update_task_attempt(&self, patch: &TaskAttemptPatch) -> AppResult<TaskAttemptRecord> {
        self.update_task_attempt_impl(patch)
    }

    fn list_task_attempts_for_mission(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskAttemptRecord>> {
        self.list_task_attempts_for_mission_impl(mission_id)
    }

    fn list_task_attempts_for_task(&self, task_id: &TaskId) -> AppResult<Vec<TaskAttemptRecord>> {
        self.list_task_attempts_for_task_impl(task_id)
    }

    fn insert_loop_evaluation(
        &self,
        row: &NewLoopEvaluationRow,
    ) -> AppResult<LoopEvaluationRecord> {
        self.insert_loop_evaluation_impl(row)
    }

    fn list_loop_evaluations(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<LoopEvaluationRecord>> {
        self.list_loop_evaluations_impl(mission_id)
    }

    fn list_run_validation_reports_for_run(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<RunValidationReportRecord>> {
        self.list_run_validation_reports_for_run_impl(run_id)
    }

    fn list_run_validation_reports_for_mission(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<RunValidationReportRecord>> {
        self.list_run_validation_reports_for_mission_impl(mission_id)
    }

    fn list_graph_runs_for_mission(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<GraphRunSummary>> {
        self.list_graph_runs_for_mission_impl(mission_id)
    }

    fn list_orphan_graph_runs_for_task(&self, task_id: &TaskId) -> AppResult<Vec<GraphRunSummary>> {
        self.list_orphan_graph_runs_for_task_impl(task_id)
    }

    fn upsert_project_execution_config(
        &self,
        cfg: &UpsertProjectExecutionConfigRow,
    ) -> AppResult<ProjectExecutionConfig> {
        self.upsert_project_execution_config_impl(cfg)
    }

    fn get_project_execution_config(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Option<ProjectExecutionConfig>> {
        self.get_project_execution_config_impl(project_id)
    }

    fn set_active_selected_project(
        &self,
        project_id: &ProjectId,
        now_utc: &str,
    ) -> AppResult<ProjectExecutionConfig> {
        self.set_active_selected_project_impl(project_id, now_utc)
    }

    fn get_active_selected_project_id(&self) -> AppResult<Option<ProjectId>> {
        self.get_active_selected_project_id_impl()
    }

    fn insert_source_approval(
        &self,
        row: &NewSourceApprovalRow,
    ) -> AppResult<SourceApprovalRecord> {
        self.insert_source_approval_impl(row)
    }

    fn get_source_approval(&self, approval_id: &str) -> AppResult<Option<SourceApprovalRecord>> {
        self.get_source_approval_impl(approval_id)
    }

    fn list_source_approvals(
        &self,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        self.list_source_approvals_impl(project_id, mission_id)
    }

    fn decide_source_approval(
        &self,
        approval_id: &str,
        status: ApprovalRequestStatus,
        decided_by: &str,
        rationale: &str,
        decided_at: &str,
    ) -> AppResult<SourceApprovalRecord> {
        self.decide_source_approval_impl(approval_id, status, decided_by, rationale, decided_at)
    }

    fn insert_sequential_task_run(
        &self,
        row: &NewSequentialTaskRunRow,
    ) -> AppResult<SequentialTaskRunRecord> {
        self.insert_sequential_task_run_impl(row)
    }

    fn update_sequential_task_run(
        &self,
        patch: &SequentialTaskRunPatch,
    ) -> AppResult<SequentialTaskRunRecord> {
        self.update_sequential_task_run_impl(patch)
    }

    fn get_sequential_task_run(
        &self,
        exec_id: &SequentialExecId,
    ) -> AppResult<Option<SequentialTaskRunRecord>> {
        self.get_sequential_task_run_impl(exec_id)
    }

    fn list_sequential_task_runs(
        &self,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        self.list_sequential_task_runs_impl(mission_id, task_id)
    }

    fn insert_process_execution(
        &self,
        row: &NewProcessExecutionRow,
    ) -> AppResult<ProcessExecutionRecord> {
        self.insert_process_execution_impl(row)
    }

    fn update_process_execution(
        &self,
        patch: &ProcessExecutionPatch,
    ) -> AppResult<ProcessExecutionRecord> {
        self.update_process_execution_impl(patch)
    }

    fn get_process_execution(
        &self,
        proc_id: &ProcessExecutionId,
    ) -> AppResult<Option<ProcessExecutionRecord>> {
        self.get_process_execution_impl(proc_id)
    }

    fn list_process_executions(
        &self,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        self.list_process_executions_impl(project_id, mission_id, task_id)
    }

    fn insert_git_commit_record(&self, row: &NewGitCommitRow) -> AppResult<GitCommitRecord> {
        self.insert_git_commit_record_impl(row)
    }

    fn list_git_commit_records(&self, project_id: &ProjectId) -> AppResult<Vec<GitCommitRecord>> {
        self.list_git_commit_records_impl(project_id)
    }

    fn insert_async_job(&self, row: &NewAsyncJobRow) -> AppResult<AsyncJobRecord> {
        self.insert_async_job_impl(row)
    }

    fn update_async_job(&self, patch: &AsyncJobPatch) -> AppResult<AsyncJobRecord> {
        self.update_async_job_impl(patch)
    }

    fn get_async_job(&self, job_id: &AsyncJobId) -> AppResult<Option<AsyncJobRecord>> {
        self.get_async_job_impl(job_id)
    }

    fn list_async_jobs(&self, mission_id: Option<&MissionId>) -> AppResult<Vec<AsyncJobRecord>> {
        self.list_async_jobs_impl(mission_id)
    }

    fn has_v5_mvp_schema(&self) -> bool {
        self.has_v5_mvp_schema_impl()
    }

    fn mark_inflight_mvp_rows_interrupted(&self, now_utc: &str) -> AppResult<u64> {
        self.mark_inflight_mvp_rows_interrupted_impl(now_utc)
    }
}

const PROJECT_SELECT_SQL: &str = "
SELECT
    p.project_id,
    p.name,
    p.root_path,
    COALESCE(m.display_root_path, p.root_path),
    COALESCE(m.canonical_root_key, lower(p.root_path)),
    p.adapter_profile,
    COALESCE(m.description, ''),
    p.status,
    COALESCE(m.adapter_capabilities_json, '{}'),
    m.last_scan_at,
    m.last_scan_status,
    m.last_snapshot_id,
    (SELECT v.status FROM harness_validation_runs v WHERE v.project_id = p.project_id ORDER BY v.completed_at DESC, v.rowid DESC LIMIT 1),
    p.created_at,
    p.updated_at
FROM projects p
LEFT JOIN project_metadata m ON m.project_id = p.project_id
";

const CHANGE_SELECT_SQL: &str = "
SELECT
    c.change_id,
    c.project_id,
    c.base_snapshot_id,
    c.origin_type,
    COALESCE(m.plan_origin, 'Manual'),
    COALESCE(m.plan_version, 0),
    c.approval_mode,
    c.status,
    c.prompt_or_summary,
    c.plan_hash,
    m.validation_report_id,
    m.validation_status,
    m.rollback_source_change_id,
    COALESCE(m.requires_intervention, 0),
    m.intervention_reason,
    COALESCE(m.correlation_id, 'cor_legacy'),
    c.created_by,
    c.created_at,
    c.updated_at
FROM harness_change_requests c
LEFT JOIN change_request_metadata m ON m.change_id = c.change_id
";

fn map_project_row(row: &Row<'_>) -> rusqlite::Result<ProjectRecord> {
    let caps_json: String = row.get(8)?;
    let parsed_caps: serde_json::Value =
        serde_json::from_str(&caps_json).unwrap_or_else(|_| serde_json::json!({}));
    let adapter_capabilities = parsed_caps
        .get("capabilities")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let secret_refs = parsed_caps
        .get("secret_refs")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let health_str: Option<String> = row.get(12)?;
    let harness_health = health_str.as_deref().map(parse_validation_status);

    Ok(ProjectRecord {
        project_id: ProjectId::parse(row.get::<_, String>(0)?).expect("valid project_id"),
        name: row.get(1)?,
        root_path: row.get(2)?,
        display_root_path: row.get(3)?,
        canonical_root_key: row.get(4)?,
        adapter_profile: row.get(5)?,
        description: row.get(6)?,
        status: match row.get::<_, String>(7)?.as_str() {
            "Archived" => ProjectStatus::Archived,
            _ => ProjectStatus::Active,
        },
        root_available: false,
        adapter_capabilities,
        secret_refs,
        last_scan_at: row.get(9)?,
        last_scan_status: row.get(10)?,
        last_snapshot_id: row
            .get::<_, Option<String>>(11)?
            .and_then(|s| HarnessSnapshotId::parse(s).ok()),
        harness_health,
        created_at: UtcTimestamp::parse_rfc3339(&row.get::<_, String>(13)?)
            .unwrap_or_else(|_| UtcTimestamp::now()),
        updated_at: UtcTimestamp::parse_rfc3339(&row.get::<_, String>(14)?)
            .unwrap_or_else(|_| UtcTimestamp::now()),
    })
}

fn map_artifact_row(row: &Row<'_>) -> rusqlite::Result<HarnessArtifactSummary> {
    Ok(HarnessArtifactSummary {
        artifact_id: HarnessArtifactId::parse(row.get::<_, String>(0)?).expect("valid artifact_id"),
        project_id: ProjectId::parse(row.get::<_, String>(1)?).expect("valid project_id"),
        snapshot_id: row
            .get::<_, Option<String>>(2)?
            .and_then(|s| HarnessSnapshotId::parse(s).ok()),
        kind: parse_artifact_kind(&row.get::<_, String>(3)?),
        logical_key: row.get(4)?,
        relative_path: row.get(5)?,
        semver: row.get(6)?,
        content_sha256: row.get(7)?,
        protection_level: parse_protection_level(&row.get::<_, String>(8)?),
        indexed_at: row.get(9)?,
    })
}

fn map_snapshot_row(row: &Row<'_>) -> rusqlite::Result<HarnessSnapshotSummary> {
    Ok(HarnessSnapshotSummary {
        snapshot_id: HarnessSnapshotId::parse(row.get::<_, String>(0)?).expect("valid snapshot_id"),
        project_id: ProjectId::parse(row.get::<_, String>(1)?).expect("valid project_id"),
        manifest_version: row.get(2)?,
        content_digest: row.get(3)?,
        artifact_count: row.get::<_, i64>(4)? as usize,
        created_at: row.get(5)?,
    })
}

fn map_change_row(row: &Row<'_>) -> rusqlite::Result<ChangeRequestSummary> {
    Ok(ChangeRequestSummary {
        change_id: ChangeRequestId::parse(row.get::<_, String>(0)?).expect("valid change_id"),
        project_id: ProjectId::parse(row.get::<_, String>(1)?).expect("valid project_id"),
        base_snapshot_id: row
            .get::<_, Option<String>>(2)?
            .and_then(|s| HarnessSnapshotId::parse(s).ok()),
        origin: match row.get::<_, String>(3)?.as_str() {
            "DirectEdit" => ChangeOrigin::DirectEdit,
            "Rollback" => ChangeOrigin::Rollback,
            _ => ChangeOrigin::AiNaturalLanguage,
        },
        plan_origin: match row.get::<_, String>(4)?.as_str() {
            "Imported" => PlanOrigin::Imported,
            "PlannerAdapter" => PlanOrigin::PlannerAdapter,
            "RollbackGenerated" => PlanOrigin::RollbackGenerated,
            _ => PlanOrigin::Manual,
        },
        plan_version: row.get::<_, i64>(5)? as u32,
        approval_mode: parse_approval_mode(&row.get::<_, String>(6)?),
        status: parse_change_status(&row.get::<_, String>(7)?),
        prompt_or_summary: row.get(8)?,
        plan_hash: row.get(9)?,
        validation_report_id: row
            .get::<_, Option<String>>(10)?
            .and_then(|s| ValidationReportId::parse(s).ok()),
        validation_status: row
            .get::<_, Option<String>>(11)?
            .as_deref()
            .map(parse_validation_status),
        rollback_source_change_id: row
            .get::<_, Option<String>>(12)?
            .and_then(|s| ChangeRequestId::parse(s).ok()),
        requires_intervention: row.get::<_, i64>(13)? != 0,
        intervention_reason: row.get(14)?,
        correlation_id: CorrelationId::parse(row.get::<_, String>(15)?)
            .unwrap_or_else(|_| CorrelationId::new()),
        created_by: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
    })
}

fn map_change_item_row(row: &Row<'_>) -> rusqlite::Result<ChangeItemRecord> {
    Ok(ChangeItemRecord {
        item_id: ChangeItemId::parse(row.get::<_, String>(0)?).expect("valid item_id"),
        change_id: ChangeRequestId::parse(row.get::<_, String>(1)?).expect("valid change_id"),
        seq_order: row.get::<_, i64>(2)? as u32,
        relative_path: row.get(3)?,
        operation: match row.get::<_, String>(4)?.as_str() {
            "Create" => ChangeOperationKind::Create,
            "Delete" => ChangeOperationKind::Delete,
            _ => ChangeOperationKind::Modify,
        },
        expected_state: match row.get::<_, String>(5)?.as_str() {
            "Absent" => ExpectedFileState::Absent,
            _ => ExpectedFileState::Present,
        },
        pre_image_sha256: row.get(6)?,
        post_image_sha256: row.get(7)?,
        old_size_bytes: row.get::<_, Option<i64>>(8)?.map(|v| v as u64),
        new_size_bytes: row.get::<_, Option<i64>>(9)?.map(|v| v as u64),
        diff_text: row.get(10)?,
        is_protected: row.get::<_, i64>(11)? != 0,
        is_binary: row.get::<_, i64>(12)? != 0,
        rationale: row.get(13)?,
        staged_rel_path: row.get(14)?,
        backup_rel_path: row.get(15)?,
        apply_state: parse_item_apply_state(&row.get::<_, String>(16)?),
    })
}

fn map_approval_row(row: &Row<'_>) -> rusqlite::Result<ApprovalRequestRecord> {
    Ok(ApprovalRequestRecord {
        approval_id: ApprovalRequestId::parse(row.get::<_, String>(0)?).expect("valid approval_id"),
        project_id: ProjectId::parse(row.get::<_, String>(1)?).expect("valid project_id"),
        change_id: row
            .get::<_, Option<String>>(2)?
            .and_then(|s| ChangeRequestId::parse(s).ok()),
        run_id: row
            .get::<_, Option<String>>(3)?
            .and_then(|s| GraphRunId::parse(s).ok()),
        node_exec_id: row
            .get::<_, Option<String>>(4)?
            .and_then(|s| NodeExecutionId::parse(s).ok()),
        approval_mode: parse_approval_mode(&row.get::<_, String>(5)?),
        bound_hash: row.get(6)?,
        pre_image_hashes_json: row.get(7)?,
        scope_summary: row.get(8)?,
        status: parse_approval_status(&row.get::<_, String>(9)?),
        expires_at: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        decisions: vec![],
    })
}

fn load_decisions_for_approval(
    conn: &rusqlite::Connection,
    approval_id: &ApprovalRequestId,
) -> AppResult<Vec<ApprovalDecisionRecord>> {
    let mut stmt = conn
        .prepare(
            "SELECT decision_id, approval_id, decision, approval_mode, bound_hash,
                    actor, rationale, decided_at
             FROM approval_decisions
             WHERE approval_id = ?1
             ORDER BY decided_at ASC, rowid ASC",
        )
        .map_err(|e| map_sql_err("prepare_load_decisions", e))?;
    let rows = stmt
        .query_map(params![approval_id.as_str()], |r| {
            Ok(ApprovalDecisionRecord {
                decision_id: ApprovalDecisionId::parse(r.get::<_, String>(0)?)
                    .expect("valid decision_id"),
                approval_id: ApprovalRequestId::parse(r.get::<_, String>(1)?)
                    .expect("valid approval_id"),
                decision: r.get(2)?,
                approval_mode: parse_approval_mode(&r.get::<_, String>(3)?),
                bound_hash: r.get(4)?,
                actor: r.get(5)?,
                rationale: r.get(6)?,
                decided_at: r.get(7)?,
            })
        })
        .map_err(|e| map_sql_err("load_decisions", e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| map_sql_err("collect_decisions", e))?;
    Ok(rows)
}

fn map_audit_row(row: &Row<'_>) -> rusqlite::Result<AuditEventRecord> {
    Ok(AuditEventRecord {
        audit_seq: row.get(0)?,
        project_id: row
            .get::<_, Option<String>>(1)?
            .and_then(|s| ProjectId::parse(s).ok()),
        correlation_id: row.get(2)?,
        actor: row.get(3)?,
        action: row.get(4)?,
        target_ref: row.get(5)?,
        policy_decision: row.get(6)?,
        outcome: row.get(7)?,
        details_digest: row.get(8)?,
        created_at: row.get(9)?,
    })
}

fn parse_artifact_kind(s: &str) -> ArtifactKind {
    match s {
        "Manifest" => ArtifactKind::Manifest,
        "Policy" => ArtifactKind::Policy,
        "Validator" => ArtifactKind::Validator,
        "Skill" => ArtifactKind::Skill,
        "ReferenceDoc" => ArtifactKind::ReferenceDoc,
        "GraphTemplate" => ArtifactKind::GraphTemplate,
        _ => ArtifactKind::AdapterConfig,
    }
}

fn parse_protection_level(s: &str) -> ProtectionLevel {
    match s {
        "Forbidden" => ProtectionLevel::Forbidden,
        "Protected" => ProtectionLevel::Protected,
        _ => ProtectionLevel::AllowedWrite,
    }
}

fn parse_validation_status(s: &str) -> ValidationStatus {
    match s {
        "Pass" => ValidationStatus::Pass,
        "Warn" => ValidationStatus::Warn,
        _ => ValidationStatus::Fail,
    }
}

fn parse_approval_mode(s: &str) -> ApprovalMode {
    match s {
        "DirectUserCommit" => ApprovalMode::DirectUserCommit,
        _ => ApprovalMode::ExplicitGate,
    }
}

fn approval_mode_str(m: ApprovalMode) -> &'static str {
    match m {
        ApprovalMode::DirectUserCommit => "DirectUserCommit",
        ApprovalMode::ExplicitGate => "ExplicitGate",
    }
}

fn parse_approval_status(s: &str) -> ApprovalRequestStatus {
    match s {
        "Pending" => ApprovalRequestStatus::Pending,
        "Approved" => ApprovalRequestStatus::Approved,
        "Rejected" => ApprovalRequestStatus::Rejected,
        "Expired" => ApprovalRequestStatus::Expired,
        _ => ApprovalRequestStatus::Cancelled,
    }
}

fn approval_status_str(s: ApprovalRequestStatus) -> &'static str {
    match s {
        ApprovalRequestStatus::Pending => "Pending",
        ApprovalRequestStatus::Approved => "Approved",
        ApprovalRequestStatus::Rejected => "Rejected",
        ApprovalRequestStatus::Expired => "Expired",
        ApprovalRequestStatus::Cancelled => "Cancelled",
    }
}

fn parse_change_status(s: &str) -> ChangeRequestStatus {
    match s {
        "Requested" => ChangeRequestStatus::Requested,
        "Planning" => ChangeRequestStatus::Planning,
        "Planned" => ChangeRequestStatus::Planned,
        "Validating" => ChangeRequestStatus::Validating,
        "ValidationFailed" => ChangeRequestStatus::ValidationFailed,
        "PendingApproval" => ChangeRequestStatus::PendingApproval,
        "Approved" => ChangeRequestStatus::Approved,
        "Applying" => ChangeRequestStatus::Applying,
        "StaleConflict" => ChangeRequestStatus::StaleConflict,
        "Applied" => ChangeRequestStatus::Applied,
        "Rejected" => ChangeRequestStatus::Rejected,
        "Expired" => ChangeRequestStatus::Expired,
        _ => ChangeRequestStatus::RolledBack,
    }
}

fn change_status_str(s: ChangeRequestStatus) -> &'static str {
    match s {
        ChangeRequestStatus::Requested => "Requested",
        ChangeRequestStatus::Planning => "Planning",
        ChangeRequestStatus::Planned => "Planned",
        ChangeRequestStatus::Validating => "Validating",
        ChangeRequestStatus::ValidationFailed => "ValidationFailed",
        ChangeRequestStatus::PendingApproval => "PendingApproval",
        ChangeRequestStatus::Approved => "Approved",
        ChangeRequestStatus::Applying => "Applying",
        ChangeRequestStatus::StaleConflict => "StaleConflict",
        ChangeRequestStatus::Applied => "Applied",
        ChangeRequestStatus::Rejected => "Rejected",
        ChangeRequestStatus::Expired => "Expired",
        ChangeRequestStatus::RolledBack => "RolledBack",
    }
}

fn parse_item_apply_state(s: &str) -> ItemApplyState {
    match s {
        "Pending" => ItemApplyState::Pending,
        "Staged" => ItemApplyState::Staged,
        "BackedUp" => ItemApplyState::BackedUp,
        "Applied" => ItemApplyState::Applied,
        "RolledBack" => ItemApplyState::RolledBack,
        "Failed" => ItemApplyState::Failed,
        _ => ItemApplyState::NeedsIntervention,
    }
}
