use gantry_app::{
    AppError, AppResult, BindTaskGraphRow, GraphRunSummary, LoopEvaluationRecord,
    MissionExecutionPolicy, MissionStatePatch, MissionSummary, NewLoopEvaluationRow, NewMissionRow,
    NewTaskAttemptRow, NewTaskRow, RunValidationReportRecord, TaskAttemptPatch, TaskAttemptRecord,
    TaskRecord, TaskStatePatch,
};
use gantry_domain::{
    EvaluationId, EvaluationVerdict, GraphRunId, GraphRunStatus, HarnessDiagnostic,
    HarnessSnapshotId, MissionId, MissionStatus, PlanOrigin, ProjectId, TaskAttemptId, TaskId,
    TaskStatus, ValidationReportId, ValidationStatus,
};
use gantry_graph::GraphRunUsage;
use gantry_loop::RetrySafetyDecision;
use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};
use serde_json::Value;

use crate::sqlite::{map_sql_err, SqliteStorage};

const MISSION_SELECT_SQL: &str = "
SELECT m.mission_id, m.project_id, m.snapshot_id, m.title, m.goal, m.status,
       m.retry_budget, COALESCE(r.retries_used, 0), m.version,
       COALESCE(r.plan_origin, 'Manual'), r.plan_hash, r.plan_frozen_at,
       COALESCE(r.default_validator_id, 'harness_bundle'),
       COALESCE(r.execution_policy_json, '{}'),
       r.active_task_id, COALESCE(r.pause_requested, 0), r.paused_from_status,
       r.blocked_reason, r.last_error_code, r.last_error_message,
       COALESCE(r.fencing_token, 0), m.created_by, r.started_at, r.completed_at,
       m.created_at, m.updated_at
FROM missions m
LEFT JOIN mission_runtime_state r ON r.mission_id = m.mission_id
";

const TASK_SELECT_SQL: &str = "
SELECT t.task_id, t.mission_id, t.seq_no, t.title, t.acceptance_criteria,
       t.assigned_graph_ref, b.graph_path, b.graph_id, b.graph_version,
       b.graph_definition_digest, COALESCE(b.graph_inputs_json, '{}'),
       COALESCE(b.granted_permissions_json, '[]'),
       COALESCE(b.validator_id, 'harness_bundle'),
       COALESCE(b.validation_payload_json, '{}'),
       t.status, t.attempt_count, COALESCE(b.max_attempts, 1),
       b.latest_run_id, b.latest_evaluation_id, b.latest_validation_report_id,
       b.blocked_reason, b.last_error_code, b.last_error_message,
       COALESCE(b.version, 1), t.created_at, t.updated_at
FROM tasks t
LEFT JOIN task_runtime_bindings b ON b.task_id = t.task_id
";

const ATTEMPT_SELECT_SQL: &str = "
SELECT attempt_id, mission_id, task_id, attempt_no, run_id, status, is_active,
       validation_report_id, validation_status, validation_digest, evaluation_id,
       retry_safety_decision, retry_safety_reason, retry_safety_evidence_json,
       error_code, error_message, started_at, finished_at, updated_at
FROM task_attempts
";

const EVALUATION_SELECT_SQL: &str = "
SELECT e.evaluation_id, e.mission_id, e.task_id, e.attempt_no, e.verdict,
       e.summary, e.evidence_json, e.evaluated_at,
       d.run_id, d.attempt_id, d.validation_report_id, d.validation_status,
       d.validation_digest, COALESCE(d.retry_safety_decision, 'NotRetryable'),
       COALESCE(d.retry_allowed, 0), COALESCE(d.retry_reason, ''),
       COALESCE(d.reason_code, ''), COALESCE(d.stage, 'Evaluating'),
       COALESCE(d.next_mission_status, 'Blocked'), COALESCE(d.next_task_status, 'Blocked')
FROM loop_evaluations e
LEFT JOIN loop_evaluation_details d ON d.evaluation_id = e.evaluation_id
";

impl SqliteStorage {
    pub(crate) fn insert_mission_impl(&self, row: &NewMissionRow) -> AppResult<MissionSummary> {
        let created = self.in_immediate_transaction("insert_mission", |tx| {
            tx.execute(
                "INSERT INTO missions (
                    mission_id, project_id, snapshot_id, title, goal, status,
                    retry_budget, version, created_by, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'Requested', ?6, 1, ?7, ?8, ?8)",
                params![
                    row.mission_id.as_str(),
                    row.project_id.as_str(),
                    row.snapshot_id.as_str(),
                    row.title,
                    row.goal,
                    row.retry_budget as i64,
                    row.created_by,
                    row.now_utc,
                ],
            )?;
            tx.execute(
                "INSERT INTO mission_runtime_state (
                    mission_id, plan_origin, plan_hash, plan_frozen_at, retries_used,
                    default_validator_id, execution_policy_json, active_task_id,
                    pause_requested, paused_from_status, blocked_reason, last_error_code,
                    last_error_message, fencing_token, started_at, completed_at, updated_at
                 ) VALUES (?1, ?2, NULL, NULL, 0, ?3, ?4, NULL, 0, NULL, NULL, NULL, NULL, 0, NULL, NULL, ?5)",
                params![
                    row.mission_id.as_str(),
                    row.plan_origin.as_str(),
                    row.default_validator_id,
                    row.execution_policy_json,
                    row.now_utc,
                ],
            )?;
            let summary = tx.query_row(
                &format!("{MISSION_SELECT_SQL} WHERE m.mission_id = ?1"),
                params![row.mission_id.as_str()],
                map_mission_row,
            )?;
            if let Some(ref key) = row.idempotency_key {
                let stored = serde_json::to_string(&summary).ok();
                tx.execute(
                    "UPDATE idempotency_keys
                     SET status = 'Completed', response_json = ?1
                     WHERE idempotency_key = ?2",
                    params![stored.as_deref(), key],
                )?;
            }
            Ok(summary)
        })?;

        Ok(created)
    }

    pub(crate) fn get_mission_impl(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Option<MissionSummary>> {
        let conn = self.open_connection()?;
        conn.query_row(
            &format!("{MISSION_SELECT_SQL} WHERE m.mission_id = ?1"),
            params![mission_id.as_str()],
            map_mission_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_mission", e))
    }

    pub(crate) fn list_missions_impl(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<MissionSummary>> {
        let conn = self.open_connection()?;
        match project_id {
            Some(pid) => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{MISSION_SELECT_SQL} WHERE m.project_id = ?1 ORDER BY m.created_at DESC, m.rowid DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_missions_proj", e))?;
                let rows = stmt
                    .query_map(params![pid.as_str()], map_mission_row)
                    .map_err(|e| map_sql_err("list_missions_proj", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_missions_proj", e))?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{MISSION_SELECT_SQL} ORDER BY m.created_at DESC, m.rowid DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_missions_all", e))?;
                let rows = stmt
                    .query_map([], map_mission_row)
                    .map_err(|e| map_sql_err("list_missions_all", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_missions_all", e))?;
                Ok(rows)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_mission_metadata_impl(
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
        let current = self
            .get_mission_impl(mission_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Mission".to_string(),
                id: mission_id.to_string(),
            })?;
        if current.version != expected_version {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!(
                    "Mission {mission_id} expected version {expected_version}, found {}",
                    current.version
                ),
            });
        }

        let next_title = title.unwrap_or(&current.title);
        let next_goal = goal.unwrap_or(&current.goal);
        let next_budget = retry_budget.unwrap_or(current.retry_budget);
        let next_val = default_validator_id.unwrap_or(&current.default_validator_id);
        let current_pol =
            serde_json::to_string(&current.execution_policy).unwrap_or_else(|_| "{}".to_string());
        let next_pol = execution_policy_json.unwrap_or(&current_pol);

        let updated = self.in_immediate_transaction("update_mission_metadata", |tx| {
            let n = tx.execute(
                "UPDATE missions
                 SET title = ?1, goal = ?2, retry_budget = ?3, version = version + 1, updated_at = ?4
                 WHERE mission_id = ?5 AND version = ?6",
                params![
                    next_title,
                    next_goal,
                    next_budget as i64,
                    now_utc,
                    mission_id.as_str(),
                    expected_version as i64,
                ],
            )?;
            if n == 0 {
                return Ok(0);
            }
            tx.execute(
                "UPDATE mission_runtime_state
                 SET default_validator_id = ?1, execution_policy_json = ?2, updated_at = ?3
                 WHERE mission_id = ?4",
                params![next_val, next_pol, now_utc, mission_id.as_str()],
            )?;
            Ok(n)
        })?;
        if updated == 0 {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!(
                    "Mission {mission_id} version {expected_version} was modified concurrently"
                ),
            });
        }

        self.get_mission_impl(mission_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Mission".to_string(),
                id: mission_id.to_string(),
            })
    }

    pub(crate) fn update_mission_runtime_state_impl(
        &self,
        patch: &MissionStatePatch,
    ) -> AppResult<MissionSummary> {
        let current =
            self.get_mission_impl(&patch.mission_id)?
                .ok_or_else(|| AppError::NotFound {
                    entity: "Mission".to_string(),
                    id: patch.mission_id.to_string(),
                })?;
        if let Some(exp) = patch.expected_version {
            if current.version != exp {
                return Err(AppError::Conflict {
                    kind: "VERSION_CONFLICT".to_string(),
                    message: format!(
                        "Mission {} expected version {exp}, found {}",
                        patch.mission_id, current.version
                    ),
                });
            }
        }

        let next_plan_hash = patch.plan_hash.clone().unwrap_or(current.plan_hash);
        let next_plan_frozen = patch
            .plan_frozen_at
            .clone()
            .unwrap_or(current.plan_frozen_at);
        let next_retries_used = patch.retries_used.unwrap_or(current.retries_used);
        let next_active_task = patch
            .active_task_id
            .clone()
            .unwrap_or(current.active_task_id);
        let next_pause_req = patch.pause_requested.unwrap_or(current.pause_requested);
        let next_paused_from = patch
            .paused_from_status
            .unwrap_or(current.paused_from_status);
        let next_blocked = patch
            .blocked_reason
            .clone()
            .unwrap_or(current.blocked_reason);
        let next_err_code = patch
            .last_error_code
            .clone()
            .unwrap_or(current.last_error_code);
        let next_err_msg = patch
            .last_error_message
            .clone()
            .unwrap_or(current.last_error_message);
        let next_fence = patch.fencing_token.unwrap_or(current.fencing_token);
        let next_started = patch.started_at.clone().unwrap_or(current.started_at);
        let next_completed = patch.completed_at.clone().unwrap_or(current.completed_at);

        let updated = self.in_immediate_transaction("update_mission_runtime_state", |tx| {
            let n = if let Some(exp) = patch.expected_version {
                tx.execute(
                    "UPDATE missions
                     SET status = ?1, version = version + 1, updated_at = ?2
                     WHERE mission_id = ?3 AND version = ?4",
                    params![
                        patch.status.as_str(),
                        patch.now_utc,
                        patch.mission_id.as_str(),
                        exp as i64,
                    ],
                )?
            } else {
                tx.execute(
                    "UPDATE missions
                     SET status = ?1, version = version + 1, updated_at = ?2
                     WHERE mission_id = ?3",
                    params![
                        patch.status.as_str(),
                        patch.now_utc,
                        patch.mission_id.as_str(),
                    ],
                )?
            };
            if n == 0 {
                return Ok(0);
            }
            tx.execute(
                "UPDATE mission_runtime_state
                 SET plan_hash = ?1, plan_frozen_at = ?2, retries_used = ?3,
                     active_task_id = ?4, pause_requested = ?5, paused_from_status = ?6,
                     blocked_reason = ?7, last_error_code = ?8, last_error_message = ?9,
                     fencing_token = ?10, started_at = ?11, completed_at = ?12, updated_at = ?13
                 WHERE mission_id = ?14",
                params![
                    next_plan_hash,
                    next_plan_frozen,
                    next_retries_used as i64,
                    next_active_task.as_ref().map(|t| t.as_str().to_string()),
                    if next_pause_req { 1i64 } else { 0i64 },
                    next_paused_from.map(|s| s.as_str().to_string()),
                    next_blocked,
                    next_err_code,
                    next_err_msg,
                    next_fence,
                    next_started,
                    next_completed,
                    patch.now_utc,
                    patch.mission_id.as_str(),
                ],
            )?;
            Ok(n)
        })?;
        if updated == 0 {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!("Mission {} concurrent update conflict", patch.mission_id),
            });
        }

        self.get_mission_impl(&patch.mission_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Mission".to_string(),
                id: patch.mission_id.to_string(),
            })
    }

    pub(crate) fn insert_task_impl(&self, row: &NewTaskRow) -> AppResult<TaskRecord> {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_insert_task", e))?;

        let dup_seq: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM tasks WHERE mission_id = ?1 AND seq_no = ?2",
                params![row.mission_id.as_str(), row.seq_no as i64],
                |r| r.get(0),
            )
            .map_err(|e| map_sql_err("check_task_seq", e))?;
        if dup_seq > 0 {
            return Err(AppError::Conflict {
                kind: "DUPLICATE_TASK_SEQ_NO".to_string(),
                message: format!(
                    "Mission {} already contains a task with seq_no {}",
                    row.mission_id, row.seq_no
                ),
            });
        }

        tx.execute(
            "INSERT INTO tasks (
                task_id, mission_id, seq_no, title, acceptance_criteria,
                assigned_graph_ref, status, attempt_count, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'Pending', 0, ?7, ?7)",
            params![
                row.task_id.as_str(),
                row.mission_id.as_str(),
                row.seq_no as i64,
                row.title,
                row.acceptance_criteria,
                row.assigned_graph_ref,
                row.now_utc,
            ],
        )
        .map_err(|e| map_sql_err("insert_task_row", e))?;

        tx.execute(
            "INSERT INTO task_runtime_bindings (
                task_id, mission_id, max_attempts, graph_path, graph_id, graph_version,
                graph_definition_digest, graph_inputs_json, granted_permissions_json,
                validator_id, validation_payload_json, latest_run_id, latest_evaluation_id,
                latest_validation_report_id, blocked_reason, last_error_code, last_error_message,
                version, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, NULL, NULL, NULL, NULL, 1, ?12)",
            params![
                row.task_id.as_str(),
                row.mission_id.as_str(),
                row.max_attempts as i64,
                row.graph_path,
                row.graph_id,
                row.graph_version,
                row.graph_definition_digest,
                row.graph_inputs_json,
                row.granted_permissions_json,
                row.validator_id,
                row.validation_payload_json,
                row.now_utc,
            ],
        )
        .map_err(|e| map_sql_err("insert_task_binding", e))?;

        let created = tx
            .query_row(
                &format!("{TASK_SELECT_SQL} WHERE t.task_id = ?1"),
                params![row.task_id.as_str()],
                map_task_row,
            )
            .map_err(|e| map_sql_err("reload_inserted_task", e))?;

        if let Some(ref key) = row.idempotency_key {
            let stored = serde_json::to_string(&created).ok();
            tx.execute(
                "UPDATE idempotency_keys
                 SET status = 'Completed', response_json = ?1
                 WHERE idempotency_key = ?2",
                params![stored.as_deref(), key],
            )
            .map_err(|e| map_sql_err("complete_task_idempotency", e))?;
        }

        tx.commit()
            .map_err(|e| map_sql_err("commit_insert_task", e))?;

        Ok(created)
    }

    pub(crate) fn get_task_impl(&self, task_id: &TaskId) -> AppResult<Option<TaskRecord>> {
        let conn = self.open_connection()?;
        conn.query_row(
            &format!("{TASK_SELECT_SQL} WHERE t.task_id = ?1"),
            params![task_id.as_str()],
            map_task_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_task", e))
    }

    pub(crate) fn list_tasks_for_mission_impl(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(&format!(
                "{TASK_SELECT_SQL} WHERE t.mission_id = ?1 ORDER BY t.seq_no ASC, t.created_at ASC"
            ))
            .map_err(|e| map_sql_err("prepare_list_tasks", e))?;
        let rows = stmt
            .query_map(params![mission_id.as_str()], map_task_row)
            .map_err(|e| map_sql_err("list_tasks", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_tasks", e))?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_task_metadata_impl(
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
        let current = self
            .get_task_impl(task_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Task".to_string(),
                id: task_id.to_string(),
            })?;
        if current.version != expected_version {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!(
                    "Task {task_id} expected version {expected_version}, found {}",
                    current.version
                ),
            });
        }

        let next_title = title.unwrap_or(&current.title);
        let next_acc = acceptance_criteria.unwrap_or(&current.acceptance_criteria);
        let next_max = max_attempts.unwrap_or(current.max_attempts);
        let next_val = validator_id.unwrap_or(&current.validator_id);
        let cur_payload =
            serde_json::to_string(&current.validation_payload).unwrap_or_else(|_| "{}".to_string());
        let next_payload = validation_payload_json.unwrap_or(&cur_payload);

        let updated = self.in_immediate_transaction("update_task_metadata", |tx| {
            let n = tx.execute(
                "UPDATE task_runtime_bindings
                 SET max_attempts = ?1, validator_id = ?2, validation_payload_json = ?3,
                     version = version + 1, updated_at = ?4
                 WHERE task_id = ?5 AND version = ?6",
                params![
                    next_max as i64,
                    next_val,
                    next_payload,
                    now_utc,
                    task_id.as_str(),
                    expected_version as i64,
                ],
            )?;
            if n == 0 {
                return Ok(0);
            }
            tx.execute(
                "UPDATE tasks SET title = ?1, acceptance_criteria = ?2, updated_at = ?3 WHERE task_id = ?4",
                params![next_title, next_acc, now_utc, task_id.as_str()],
            )?;
            Ok(n)
        })?;
        if updated == 0 {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!("Task {task_id} concurrent update conflict"),
            });
        }

        self.get_task_impl(task_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Task".to_string(),
                id: task_id.to_string(),
            })
    }

    pub(crate) fn bind_task_graph_row_impl(&self, row: &BindTaskGraphRow) -> AppResult<TaskRecord> {
        let current = self
            .get_task_impl(&row.task_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Task".to_string(),
                id: row.task_id.to_string(),
            })?;
        if current.version != row.expected_version {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!(
                    "Task {} expected version {}, found {}",
                    row.task_id, row.expected_version, current.version
                ),
            });
        }

        let next_validator = row.validator_id.as_deref().unwrap_or(&current.validator_id);
        let cur_payload =
            serde_json::to_string(&current.validation_payload).unwrap_or_else(|_| "{}".to_string());
        let next_payload = row
            .validation_payload_json
            .as_deref()
            .unwrap_or(&cur_payload);

        let updated = self.in_immediate_transaction("bind_task_graph_row", |tx| {
            let n = tx.execute(
                "UPDATE task_runtime_bindings
                 SET graph_path = ?1, graph_id = ?2, graph_version = ?3,
                     graph_definition_digest = ?4, graph_inputs_json = ?5,
                     granted_permissions_json = ?6, validator_id = ?7,
                     validation_payload_json = ?8, version = version + 1, updated_at = ?9
                 WHERE task_id = ?10 AND version = ?11",
                params![
                    row.graph_path,
                    row.graph_id,
                    row.graph_version,
                    row.graph_definition_digest,
                    row.graph_inputs_json,
                    row.granted_permissions_json,
                    next_validator,
                    next_payload,
                    row.now_utc,
                    row.task_id.as_str(),
                    row.expected_version as i64,
                ],
            )?;
            if n == 0 {
                return Ok(0);
            }
            tx.execute(
                "UPDATE tasks SET assigned_graph_ref = ?1, updated_at = ?2 WHERE task_id = ?3",
                params![row.assigned_graph_ref, row.now_utc, row.task_id.as_str()],
            )?;
            Ok(n)
        })?;
        if updated == 0 {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!("Task {} concurrent bind conflict", row.task_id),
            });
        }

        self.get_task_impl(&row.task_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Task".to_string(),
                id: row.task_id.to_string(),
            })
    }

    pub(crate) fn reorder_mission_tasks_impl(
        &self,
        mission_id: &MissionId,
        expected_mission_version: u32,
        ordered_task_ids: &[TaskId],
        now_utc: &str,
    ) -> AppResult<Vec<TaskRecord>> {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_reorder_tasks", e))?;

        let n = tx
            .execute(
                "UPDATE missions SET version = version + 1, updated_at = ?1
                 WHERE mission_id = ?2 AND version = ?3",
                params![
                    now_utc,
                    mission_id.as_str(),
                    expected_mission_version as i64
                ],
            )
            .map_err(|e| map_sql_err("bump_mission_version_reorder", e))?;
        if n == 0 {
            return Err(AppError::Conflict {
                kind: "VERSION_CONFLICT".to_string(),
                message: format!(
                    "Mission {mission_id} expected version {expected_mission_version} before reorder"
                ),
            });
        }

        // Phase 1: move existing seq_no above temporary sentinel offset (+1_000_000) to avoid UNIQUE(mission_id, seq_no) collisions
        // while staying >= 1 to satisfy CHECK (seq_no >= 1).
        tx.execute(
            "UPDATE tasks SET seq_no = seq_no + 1000000 WHERE mission_id = ?1",
            params![mission_id.as_str()],
        )
        .map_err(|e| map_sql_err("offset_seq_no", e))?;

        for (idx, tid) in ordered_task_ids.iter().enumerate() {
            let new_seq = (idx + 1) as i64;
            let updated = tx
                .execute(
                    "UPDATE tasks SET seq_no = ?1, updated_at = ?2 WHERE task_id = ?3 AND mission_id = ?4",
                    params![new_seq, now_utc, tid.as_str(), mission_id.as_str()],
                )
                .map_err(|e| map_sql_err("assign_new_seq_no", e))?;
            if updated != 1 {
                return Err(AppError::ValidationFailed {
                    message: format!("task '{tid}' does not belong to mission '{mission_id}'"),
                    diagnostics: vec![],
                });
            }
            tx.execute(
                "UPDATE task_runtime_bindings SET version = version + 1, updated_at = ?1 WHERE task_id = ?2",
                params![now_utc, tid.as_str()],
            )
            .map_err(|e| map_sql_err("bump_task_version_reorder", e))?;
        }

        tx.commit()
            .map_err(|e| map_sql_err("commit_reorder_tasks", e))?;
        self.list_tasks_for_mission_impl(mission_id)
    }

    pub(crate) fn update_task_runtime_state_impl(
        &self,
        patch: &TaskStatePatch,
    ) -> AppResult<TaskRecord> {
        let current = self
            .get_task_impl(&patch.task_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Task".to_string(),
                id: patch.task_id.to_string(),
            })?;

        let next_attempt_count = patch.attempt_count.unwrap_or(current.attempt_count);
        let next_latest_run = patch.latest_run_id.clone().unwrap_or(current.latest_run_id);
        let next_latest_eval = patch
            .latest_evaluation_id
            .clone()
            .unwrap_or(current.latest_evaluation_id);
        let next_latest_val = patch
            .latest_validation_report_id
            .clone()
            .unwrap_or(current.latest_validation_report_id);
        let next_blocked = patch
            .blocked_reason
            .clone()
            .unwrap_or(current.blocked_reason);
        let next_err_code = patch
            .last_error_code
            .clone()
            .unwrap_or(current.last_error_code);
        let next_err_msg = patch
            .last_error_message
            .clone()
            .unwrap_or(current.last_error_message);

        self.in_immediate_transaction("update_task_runtime_state", |tx| {
            tx.execute(
                "UPDATE tasks
                 SET status = ?1, attempt_count = ?2, updated_at = ?3
                 WHERE task_id = ?4",
                params![
                    patch.status.as_str(),
                    next_attempt_count as i64,
                    patch.now_utc,
                    patch.task_id.as_str(),
                ],
            )?;
            tx.execute(
                "UPDATE task_runtime_bindings
                 SET latest_run_id = ?1, latest_evaluation_id = ?2,
                     latest_validation_report_id = ?3, blocked_reason = ?4,
                     last_error_code = ?5, last_error_message = ?6,
                     version = version + 1, updated_at = ?7
                 WHERE task_id = ?8",
                params![
                    next_latest_run.as_ref().map(|r| r.as_str().to_string()),
                    next_latest_eval.as_ref().map(|e| e.as_str().to_string()),
                    next_latest_val.as_ref().map(|v| v.as_str().to_string()),
                    next_blocked,
                    next_err_code,
                    next_err_msg,
                    patch.now_utc,
                    patch.task_id.as_str(),
                ],
            )?;
            Ok(())
        })?;

        self.get_task_impl(&patch.task_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Task".to_string(),
                id: patch.task_id.to_string(),
            })
    }

    pub(crate) fn insert_task_attempt_impl(
        &self,
        row: &NewTaskAttemptRow,
    ) -> AppResult<TaskAttemptRecord> {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_insert_task_attempt", e))?;

        let active_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM task_attempts WHERE task_id = ?1 AND is_active = 1",
                params![row.task_id.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| map_sql_err("check_active_attempt", e))?;
        if active_count > 0 {
            return Err(AppError::Conflict {
                kind: "ACTIVE_ATTEMPT_ALREADY_EXISTS".to_string(),
                message: format!("Task {} already has an active attempt", row.task_id),
            });
        }

        tx.execute(
            "INSERT INTO task_attempts (
                attempt_id, mission_id, task_id, attempt_no, run_id, status, is_active,
                validation_report_id, validation_status, validation_digest, evaluation_id,
                retry_safety_decision, retry_safety_reason, retry_safety_evidence_json,
                error_code, error_message, started_at, finished_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, ?7, NULL, ?7)",
            params![
                row.attempt_id.as_str(),
                row.mission_id.as_str(),
                row.task_id.as_str(),
                row.attempt_no as i64,
                row.run_id.as_str(),
                row.status,
                row.now_utc,
            ],
        )
        .map_err(|e| map_sql_err("insert_task_attempt", e))?;

        tx.commit()
            .map_err(|e| map_sql_err("commit_insert_task_attempt", e))?;

        conn.query_row(
            &format!("{ATTEMPT_SELECT_SQL} WHERE attempt_id = ?1"),
            params![row.attempt_id.as_str()],
            map_attempt_row,
        )
        .map_err(|e| map_sql_err("reload_task_attempt", e))
    }

    pub(crate) fn update_task_attempt_impl(
        &self,
        patch: &TaskAttemptPatch,
    ) -> AppResult<TaskAttemptRecord> {
        let conn = self.open_connection()?;
        let current: TaskAttemptRecord = conn
            .query_row(
                &format!("{ATTEMPT_SELECT_SQL} WHERE attempt_id = ?1"),
                params![patch.attempt_id.as_str()],
                map_attempt_row,
            )
            .optional()
            .map_err(|e| map_sql_err("load_task_attempt", e))?
            .ok_or_else(|| AppError::NotFound {
                entity: "TaskAttempt".to_string(),
                id: patch.attempt_id.to_string(),
            })?;
        drop(conn);

        let next_active = patch.is_active.unwrap_or(current.is_active);
        let next_val_rep = patch
            .validation_report_id
            .clone()
            .unwrap_or(current.validation_report_id);
        let next_val_status = patch.validation_status.unwrap_or(current.validation_status);
        let next_val_digest = patch
            .validation_digest
            .clone()
            .unwrap_or(current.validation_digest);
        let next_eval_id = patch.evaluation_id.clone().unwrap_or(current.evaluation_id);
        let next_rs_dec = patch
            .retry_safety_decision
            .unwrap_or(current.retry_safety_decision);
        let next_rs_reason = patch
            .retry_safety_reason
            .clone()
            .unwrap_or(current.retry_safety_reason);
        let cur_rs_ev = current.retry_safety_evidence.map(|v| v.to_string());
        let next_rs_ev = patch
            .retry_safety_evidence_json
            .clone()
            .unwrap_or(cur_rs_ev);
        let next_err_code = patch.error_code.clone().unwrap_or(current.error_code);
        let next_err_msg = patch.error_message.clone().unwrap_or(current.error_message);
        let next_finished = patch.finished_at.clone().unwrap_or(current.finished_at);

        self.in_immediate_transaction("update_task_attempt", |tx| {
            tx.execute(
                "UPDATE task_attempts
                 SET status = ?1, is_active = ?2, validation_report_id = ?3,
                     validation_status = ?4, validation_digest = ?5, evaluation_id = ?6,
                     retry_safety_decision = ?7, retry_safety_reason = ?8,
                     retry_safety_evidence_json = ?9, error_code = ?10, error_message = ?11,
                     finished_at = ?12, updated_at = ?13
                 WHERE attempt_id = ?14",
                params![
                    patch.status,
                    if next_active { 1i64 } else { 0i64 },
                    next_val_rep.as_ref().map(|v| v.as_str().to_string()),
                    next_val_status.map(|s| s.as_str().to_string()),
                    next_val_digest,
                    next_eval_id.as_ref().map(|e| e.as_str().to_string()),
                    next_rs_dec.map(|d| d.as_str().to_string()),
                    next_rs_reason,
                    next_rs_ev,
                    next_err_code,
                    next_err_msg,
                    next_finished,
                    patch.now_utc,
                    patch.attempt_id.as_str(),
                ],
            )?;
            Ok(())
        })?;

        let conn2 = self.open_connection()?;
        conn2
            .query_row(
                &format!("{ATTEMPT_SELECT_SQL} WHERE attempt_id = ?1"),
                params![patch.attempt_id.as_str()],
                map_attempt_row,
            )
            .map_err(|e| map_sql_err("reload_updated_task_attempt", e))
    }

    pub(crate) fn list_task_attempts_for_mission_impl(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<TaskAttemptRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(&format!(
                "{ATTEMPT_SELECT_SQL} WHERE mission_id = ?1 ORDER BY started_at ASC, rowid ASC"
            ))
            .map_err(|e| map_sql_err("prepare_list_mission_attempts", e))?;
        let rows = stmt
            .query_map(params![mission_id.as_str()], map_attempt_row)
            .map_err(|e| map_sql_err("list_mission_attempts", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_mission_attempts", e))?;
        Ok(rows)
    }

    pub(crate) fn list_task_attempts_for_task_impl(
        &self,
        task_id: &TaskId,
    ) -> AppResult<Vec<TaskAttemptRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(&format!(
                "{ATTEMPT_SELECT_SQL} WHERE task_id = ?1 ORDER BY attempt_no ASC, rowid ASC"
            ))
            .map_err(|e| map_sql_err("prepare_list_task_attempts", e))?;
        let rows = stmt
            .query_map(params![task_id.as_str()], map_attempt_row)
            .map_err(|e| map_sql_err("list_task_attempts", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_task_attempts", e))?;
        Ok(rows)
    }

    pub(crate) fn insert_loop_evaluation_impl(
        &self,
        row: &NewLoopEvaluationRow,
    ) -> AppResult<LoopEvaluationRecord> {
        self.in_immediate_transaction("insert_loop_evaluation", |tx| {
            tx.execute(
                "INSERT INTO loop_evaluations (
                    evaluation_id, mission_id, task_id, attempt_no, verdict,
                    summary, evidence_json, evaluated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    row.evaluation_id.as_str(),
                    row.mission_id.as_str(),
                    row.task_id.as_ref().map(|t| t.as_str().to_string()),
                    row.attempt_no as i64,
                    row.verdict.as_str(),
                    row.summary,
                    row.evidence_json,
                    row.evaluated_at,
                ],
            )?;
            tx.execute(
                "INSERT INTO loop_evaluation_details (
                    evaluation_id, run_id, attempt_id, validation_report_id,
                    validation_status, validation_digest, retry_safety_decision,
                    retry_allowed, retry_reason, reason_code, stage,
                    next_mission_status, next_task_status, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    row.evaluation_id.as_str(),
                    row.run_id.as_ref().map(|r| r.as_str().to_string()),
                    row.attempt_id.as_ref().map(|a| a.as_str().to_string()),
                    row.validation_report_id
                        .as_ref()
                        .map(|v| v.as_str().to_string()),
                    row.validation_status.map(|s| s.as_str().to_string()),
                    row.validation_digest,
                    row.retry_safety_decision.as_str(),
                    if row.retry_allowed { 1i64 } else { 0i64 },
                    row.retry_reason,
                    row.reason_code,
                    row.stage,
                    row.next_mission_status.as_str(),
                    row.next_task_status.as_str(),
                    row.evaluated_at,
                ],
            )?;
            Ok(())
        })?;

        let conn = self.open_connection()?;
        conn.query_row(
            &format!("{EVALUATION_SELECT_SQL} WHERE e.evaluation_id = ?1"),
            params![row.evaluation_id.as_str()],
            map_evaluation_row,
        )
        .map_err(|e| map_sql_err("reload_loop_evaluation", e))
    }

    pub(crate) fn list_loop_evaluations_impl(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<LoopEvaluationRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(&format!(
                "{EVALUATION_SELECT_SQL} WHERE e.mission_id = ?1 ORDER BY e.evaluated_at ASC, e.rowid ASC"
            ))
            .map_err(|e| map_sql_err("prepare_list_loop_evaluations", e))?;
        let rows = stmt
            .query_map(params![mission_id.as_str()], map_evaluation_row)
            .map_err(|e| map_sql_err("list_loop_evaluations", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_loop_evaluations", e))?;
        Ok(rows)
    }

    pub(crate) fn list_run_validation_reports_for_run_impl(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<RunValidationReportRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT report_id, project_id, run_id, validator_id, status,
                        violations_json, report_digest, created_at
                 FROM validation_reports
                 WHERE run_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_run_val_reports", e))?;
        let rows = stmt
            .query_map(params![run_id.as_str()], map_validation_report_row)
            .map_err(|e| map_sql_err("list_run_val_reports", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_run_val_reports", e))?;
        Ok(rows)
    }

    pub(crate) fn list_run_validation_reports_for_mission_impl(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<RunValidationReportRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT v.report_id, v.project_id, v.run_id, v.validator_id, v.status,
                        v.violations_json, v.report_digest, v.created_at
                 FROM validation_reports v
                 INNER JOIN task_attempts a ON a.run_id = v.run_id
                 WHERE a.mission_id = ?1
                 ORDER BY v.created_at ASC, v.rowid ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_mission_val_reports", e))?;
        let rows = stmt
            .query_map(params![mission_id.as_str()], map_validation_report_row)
            .map_err(|e| map_sql_err("list_mission_val_reports", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_mission_val_reports", e))?;
        Ok(rows)
    }

    pub(crate) fn list_graph_runs_for_mission_impl(
        &self,
        mission_id: &MissionId,
    ) -> AppResult<Vec<GraphRunSummary>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT r.run_id, r.project_id, r.task_id, r.graph_id, r.graph_version,
                        r.definition_digest, COALESCE(s.compiled_plan_hash, ''),
                        COALESCE(s.compiler_version, ''), r.status, r.current_seq,
                        s.error_code, s.error_message, s.intervention_reason,
                        COALESCE(s.usage_json, '{}'), r.created_at, r.updated_at
                 FROM graph_runs r
                 LEFT JOIN graph_run_snapshots s ON s.run_id = r.run_id
                 WHERE r.run_id IN (
                     SELECT run_id FROM task_attempts WHERE mission_id = ?1
                     UNION
                     SELECT r2.run_id FROM graph_runs r2
                     INNER JOIN tasks t2 ON t2.task_id = r2.task_id
                     WHERE t2.mission_id = ?1
                 )
                 ORDER BY r.created_at ASC, r.rowid ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_mission_graph_runs", e))?;
        let rows = stmt
            .query_map(params![mission_id.as_str()], map_graph_run_summary_row)
            .map_err(|e| map_sql_err("list_mission_graph_runs", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_mission_graph_runs", e))?;
        Ok(rows)
    }

    pub(crate) fn list_orphan_graph_runs_for_task_impl(
        &self,
        task_id: &TaskId,
    ) -> AppResult<Vec<GraphRunSummary>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT r.run_id, r.project_id, r.task_id, r.graph_id, r.graph_version,
                        r.definition_digest, COALESCE(s.compiled_plan_hash, ''),
                        COALESCE(s.compiler_version, ''), r.status, r.current_seq,
                        s.error_code, s.error_message, s.intervention_reason,
                        COALESCE(s.usage_json, '{}'), r.created_at, r.updated_at
                 FROM graph_runs r
                 LEFT JOIN graph_run_snapshots s ON s.run_id = r.run_id
                 LEFT JOIN task_attempts a ON a.run_id = r.run_id
                 WHERE r.task_id = ?1 AND a.run_id IS NULL
                 ORDER BY r.created_at ASC, r.rowid ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_orphan_graph_runs", e))?;
        let rows = stmt
            .query_map(params![task_id.as_str()], map_graph_run_summary_row)
            .map_err(|e| map_sql_err("list_orphan_graph_runs", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_orphan_graph_runs", e))?;
        Ok(rows)
    }
}

fn map_mission_row(row: &Row<'_>) -> rusqlite::Result<MissionSummary> {
    let policy_json: String = row.get(13)?;
    let execution_policy = serde_json::from_str::<MissionExecutionPolicy>(&policy_json)
        .unwrap_or_else(|_| MissionExecutionPolicy::default());
    let paused_from: Option<String> = row.get(16)?;
    Ok(MissionSummary {
        mission_id: MissionId::parse(row.get::<_, String>(0)?).expect("valid mission_id"),
        project_id: ProjectId::parse(row.get::<_, String>(1)?).expect("valid project_id"),
        snapshot_id: HarnessSnapshotId::parse(row.get::<_, String>(2)?).expect("valid snapshot_id"),
        title: row.get(3)?,
        goal: row.get(4)?,
        status: MissionStatus::parse_str(&row.get::<_, String>(5)?)
            .unwrap_or(MissionStatus::Blocked),
        retry_budget: row.get::<_, i64>(6)?.max(0) as u32,
        retries_used: row.get::<_, i64>(7)?.max(0) as u32,
        version: row.get::<_, i64>(8)?.max(1) as u32,
        plan_origin: match row.get::<_, String>(9)?.as_str() {
            "Imported" => PlanOrigin::Imported,
            _ => PlanOrigin::Manual,
        },
        plan_hash: row.get(10)?,
        plan_frozen_at: row.get(11)?,
        default_validator_id: row.get(12)?,
        execution_policy,
        active_task_id: row
            .get::<_, Option<String>>(14)?
            .and_then(|s| TaskId::parse(s).ok()),
        pause_requested: row.get::<_, i64>(15)? != 0,
        paused_from_status: paused_from.as_deref().and_then(MissionStatus::parse_str),
        blocked_reason: row.get(17)?,
        last_error_code: row.get(18)?,
        last_error_message: row.get(19)?,
        fencing_token: row.get(20)?,
        created_by: row.get(21)?,
        started_at: row.get(22)?,
        completed_at: row.get(23)?,
        created_at: row.get(24)?,
        updated_at: row.get(25)?,
    })
}

fn map_task_row(row: &Row<'_>) -> rusqlite::Result<TaskRecord> {
    let inputs_str: String = row.get(10)?;
    let perms_str: String = row.get(11)?;
    let payload_str: String = row.get(13)?;
    Ok(TaskRecord {
        task_id: TaskId::parse(row.get::<_, String>(0)?).expect("valid task_id"),
        mission_id: MissionId::parse(row.get::<_, String>(1)?).expect("valid mission_id"),
        seq_no: row.get::<_, i64>(2)?.max(1) as u32,
        title: row.get(3)?,
        acceptance_criteria: row.get(4)?,
        assigned_graph_ref: row.get(5)?,
        graph_path: row.get(6)?,
        graph_id: row.get(7)?,
        graph_version: row.get(8)?,
        graph_definition_digest: row.get(9)?,
        graph_inputs: serde_json::from_str(&inputs_str)
            .unwrap_or_else(|_| Value::Object(Default::default())),
        granted_permissions: serde_json::from_str(&perms_str).unwrap_or_default(),
        validator_id: row.get(12)?,
        validation_payload: serde_json::from_str(&payload_str)
            .unwrap_or_else(|_| Value::Object(Default::default())),
        status: TaskStatus::parse_str(&row.get::<_, String>(14)?).unwrap_or(TaskStatus::Blocked),
        attempt_count: row.get::<_, i64>(15)?.max(0) as u32,
        max_attempts: row.get::<_, i64>(16)?.max(1) as u32,
        latest_run_id: row
            .get::<_, Option<String>>(17)?
            .and_then(|s| GraphRunId::parse(s).ok()),
        latest_evaluation_id: row
            .get::<_, Option<String>>(18)?
            .and_then(|s| EvaluationId::parse(s).ok()),
        latest_validation_report_id: row
            .get::<_, Option<String>>(19)?
            .and_then(|s| ValidationReportId::parse(s).ok()),
        blocked_reason: row.get(20)?,
        last_error_code: row.get(21)?,
        last_error_message: row.get(22)?,
        version: row.get::<_, i64>(23)?.max(1) as u32,
        created_at: row.get(24)?,
        updated_at: row.get(25)?,
    })
}

fn parse_val_status(raw: &str) -> ValidationStatus {
    match raw {
        "Pass" => ValidationStatus::Pass,
        "Warn" => ValidationStatus::Warn,
        _ => ValidationStatus::Fail,
    }
}

fn map_attempt_row(row: &Row<'_>) -> rusqlite::Result<TaskAttemptRecord> {
    let val_status: Option<String> = row.get(8)?;
    let rs_dec: Option<String> = row.get(11)?;
    let rs_ev: Option<String> = row.get(13)?;
    Ok(TaskAttemptRecord {
        attempt_id: TaskAttemptId::parse(row.get::<_, String>(0)?).expect("valid attempt_id"),
        mission_id: MissionId::parse(row.get::<_, String>(1)?).expect("valid mission_id"),
        task_id: TaskId::parse(row.get::<_, String>(2)?).expect("valid task_id"),
        attempt_no: row.get::<_, i64>(3)?.max(1) as u32,
        run_id: GraphRunId::parse(row.get::<_, String>(4)?).expect("valid run_id"),
        status: row.get(5)?,
        is_active: row.get::<_, i64>(6)? != 0,
        validation_report_id: row
            .get::<_, Option<String>>(7)?
            .and_then(|s| ValidationReportId::parse(s).ok()),
        validation_status: val_status.as_deref().map(parse_val_status),
        validation_digest: row.get(9)?,
        evaluation_id: row
            .get::<_, Option<String>>(10)?
            .and_then(|s| EvaluationId::parse(s).ok()),
        retry_safety_decision: rs_dec.as_deref().and_then(RetrySafetyDecision::parse_str),
        retry_safety_reason: row.get(12)?,
        retry_safety_evidence: rs_ev.as_deref().and_then(|s| serde_json::from_str(s).ok()),
        error_code: row.get(14)?,
        error_message: row.get(15)?,
        started_at: row.get(16)?,
        finished_at: row.get(17)?,
        updated_at: row.get(18)?,
    })
}

fn map_evaluation_row(row: &Row<'_>) -> rusqlite::Result<LoopEvaluationRecord> {
    let evidence_str: String = row.get(6)?;
    let val_status: Option<String> = row.get(11)?;
    Ok(LoopEvaluationRecord {
        evaluation_id: EvaluationId::parse(row.get::<_, String>(0)?).expect("valid evaluation_id"),
        mission_id: MissionId::parse(row.get::<_, String>(1)?).expect("valid mission_id"),
        task_id: row
            .get::<_, Option<String>>(2)?
            .and_then(|s| TaskId::parse(s).ok()),
        attempt_no: row.get::<_, i64>(3)?.max(1) as u32,
        verdict: EvaluationVerdict::parse_str(&row.get::<_, String>(4)?)
            .unwrap_or(EvaluationVerdict::TerminalFailure),
        summary: row.get(5)?,
        evidence: serde_json::from_str(&evidence_str)
            .unwrap_or_else(|_| Value::Object(Default::default())),
        evaluated_at: row.get(7)?,
        run_id: row
            .get::<_, Option<String>>(8)?
            .and_then(|s| GraphRunId::parse(s).ok()),
        attempt_id: row
            .get::<_, Option<String>>(9)?
            .and_then(|s| TaskAttemptId::parse(s).ok()),
        validation_report_id: row
            .get::<_, Option<String>>(10)?
            .and_then(|s| ValidationReportId::parse(s).ok()),
        validation_status: val_status.as_deref().map(parse_val_status),
        validation_digest: row.get(12)?,
        retry_safety_decision: RetrySafetyDecision::parse_str(&row.get::<_, String>(13)?)
            .unwrap_or(RetrySafetyDecision::RequiresIntervention),
        retry_allowed: row.get::<_, i64>(14)? != 0,
        retry_reason: row.get(15)?,
        reason_code: row.get(16)?,
        stage: row.get(17)?,
        next_mission_status: MissionStatus::parse_str(&row.get::<_, String>(18)?)
            .unwrap_or(MissionStatus::Blocked),
        next_task_status: TaskStatus::parse_str(&row.get::<_, String>(19)?)
            .unwrap_or(TaskStatus::Blocked),
    })
}

fn map_validation_report_row(row: &Row<'_>) -> rusqlite::Result<RunValidationReportRecord> {
    let diag_str: String = row.get(5)?;
    let diagnostics: Vec<HarnessDiagnostic> = serde_json::from_str(&diag_str).unwrap_or_default();
    Ok(RunValidationReportRecord {
        report_id: ValidationReportId::parse(row.get::<_, String>(0)?).expect("valid report_id"),
        project_id: ProjectId::parse(row.get::<_, String>(1)?).expect("valid project_id"),
        run_id: GraphRunId::parse(row.get::<_, String>(2)?).expect("valid run_id"),
        validator_id: row.get(3)?,
        status: parse_val_status(&row.get::<_, String>(4)?),
        diagnostics,
        report_digest: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn map_graph_run_summary_row(row: &Row<'_>) -> rusqlite::Result<GraphRunSummary> {
    let usage_str: String = row.get(13)?;
    Ok(GraphRunSummary {
        run_id: GraphRunId::parse(row.get::<_, String>(0)?).expect("valid run_id"),
        project_id: ProjectId::parse(row.get::<_, String>(1)?).expect("valid project_id"),
        task_id: row
            .get::<_, Option<String>>(2)?
            .and_then(|s| TaskId::parse(s).ok()),
        graph_id: row.get(3)?,
        graph_version: row.get(4)?,
        definition_digest: row.get(5)?,
        compiled_plan_hash: row.get(6)?,
        compiler_version: row.get(7)?,
        status: GraphRunStatus::parse_str(&row.get::<_, String>(8)?)
            .unwrap_or(GraphRunStatus::Failed),
        current_seq: row.get(9)?,
        error_code: row.get(10)?,
        error_message: row.get(11)?,
        intervention_reason: row.get(12)?,
        usage: serde_json::from_str::<GraphRunUsage>(&usage_str).unwrap_or_default(),
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}
