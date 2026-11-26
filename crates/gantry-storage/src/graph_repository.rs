use gantry_app::{
    AppError, AppResult, ApprovalRequestRecord, CheckpointRecord, EventEnvelope, ExecutionLockInfo,
    GraphNodeExecutionRecord, GraphRunSnapshotRow, GraphRunSummary, IdempotencyCheckOutcome,
    JournalEntryRecord, NewCheckpointRow, NewGraphRunRow, NewNodeApprovalRequestRow,
    NewNodeExecutionRow, NewRunValidationReportRow, NewToolInvocationRow, ToolInvocationRecord,
};
use gantry_domain::{
    ApprovalMode, ApprovalRequestId, ApprovalRequestStatus, CheckpointId, GraphRunId,
    GraphRunStatus, NodeExecutionId, NodeExecutionStatus, ProjectId, SideEffectClass, TaskId,
    ToolInvocationId, UtcTimestamp,
};
use gantry_graph::{
    AgentProviderProfile, AgentUsage, GraphNodeType, GraphRunUsage, ProviderAvailability,
    ProviderCapabilities, ProviderKind, SimpleSchema, ToolAvailability, ToolDefinition,
};
use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};

use crate::migrations::sha256_hex;
use crate::sqlite::{map_sql_err, SqliteStorage};

const GRAPH_RUN_SELECT_SQL: &str = "
SELECT r.run_id, r.project_id, r.task_id, r.graph_id, r.graph_version,
       r.definition_digest, s.compiled_plan_hash, s.compiler_version,
       r.status, r.current_seq, s.error_code, s.error_message,
       s.intervention_reason, s.usage_json, r.created_at, r.updated_at
FROM graph_runs r
INNER JOIN graph_run_snapshots s ON s.run_id = r.run_id
";

impl SqliteStorage {
    pub(crate) fn poll_event_stream_impl(
        &self,
        project_id: Option<&ProjectId>,
        after_seq: i64,
        limit: usize,
    ) -> AppResult<(Vec<EventEnvelope>, i64)> {
        let conn = self.open_connection()?;
        let capped = limit.clamp(1, 500) as i64;
        let latest_seq: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(event_seq), 0) FROM event_stream",
                [],
                |r| r.get(0),
            )
            .map_err(|e| map_sql_err("query_latest_event_seq", e))?;

        let events = match project_id {
            Some(pid) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT event_seq, project_id, category, event_type, correlation_id,
                                entity_ref, payload_json, emitted_at
                         FROM event_stream
                         WHERE event_seq > ?1 AND (project_id = ?2 OR project_id IS NULL)
                         ORDER BY event_seq ASC
                         LIMIT ?3",
                    )
                    .map_err(|e| map_sql_err("prepare_poll_events_project", e))?;
                let rows = stmt
                    .query_map(params![after_seq, pid.as_str(), capped], map_event_row)
                    .map_err(|e| map_sql_err("poll_events_project", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_events_project", e))?;
                rows
            }
            None => {
                let mut stmt = conn
                    .prepare(
                        "SELECT event_seq, project_id, category, event_type, correlation_id,
                                entity_ref, payload_json, emitted_at
                         FROM event_stream
                         WHERE event_seq > ?1
                         ORDER BY event_seq ASC
                         LIMIT ?2",
                    )
                    .map_err(|e| map_sql_err("prepare_poll_events_all", e))?;
                let rows = stmt
                    .query_map(params![after_seq, capped], map_event_row)
                    .map_err(|e| map_sql_err("poll_events_all", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_events_all", e))?;
                rows
            }
        };

        Ok((events, latest_seq))
    }

    pub(crate) fn check_or_begin_idempotency_impl(
        &self,
        idempotency_key: &str,
        command_name: &str,
        request_hash: &str,
        now_utc: &str,
        expires_at: &str,
    ) -> AppResult<IdempotencyCheckOutcome> {
        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_idempotency_check", e))?;

        let existing: Option<(String, String, String, Option<String>, String)> = tx
            .query_row(
                "SELECT command_name, request_hash, status, response_json, expires_at
                 FROM idempotency_keys
                 WHERE idempotency_key = ?1",
                params![idempotency_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(|e| map_sql_err("query_idempotency_key", e))?;

        if let Some((existing_cmd, existing_hash, status, response_json, existing_exp)) = existing {
            let expired = UtcTimestamp::parse_rfc3339(&existing_exp)
                .and_then(|exp| UtcTimestamp::parse_rfc3339(now_utc).map(|now| exp < now))
                .unwrap_or(false);

            if !expired {
                if existing_cmd != command_name || existing_hash != request_hash {
                    return Err(AppError::Conflict {
                        kind: "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST".to_string(),
                        message: format!(
                            "idempotency_key '{idempotency_key}' was already used for a different request"
                        ),
                    });
                }
                if status == "Completed" {
                    return Ok(IdempotencyCheckOutcome::AlreadyCompleted { response_json });
                }
                if status == "InProgress" {
                    return Ok(IdempotencyCheckOutcome::InProgress);
                }
            }

            tx.execute(
                "UPDATE idempotency_keys
                 SET command_name = ?1, request_hash = ?2, status = 'InProgress',
                     response_json = NULL, created_at = ?3, expires_at = ?4
                 WHERE idempotency_key = ?5",
                params![
                    command_name,
                    request_hash,
                    now_utc,
                    expires_at,
                    idempotency_key
                ],
            )
            .map_err(|e| map_sql_err("reset_idempotency_key", e))?;
        } else {
            tx.execute(
                "INSERT INTO idempotency_keys (
                    idempotency_key, command_name, request_hash, status,
                    response_json, created_at, expires_at
                 ) VALUES (?1, ?2, ?3, 'InProgress', NULL, ?4, ?5)",
                params![
                    idempotency_key,
                    command_name,
                    request_hash,
                    now_utc,
                    expires_at
                ],
            )
            .map_err(|e| map_sql_err("insert_idempotency_key", e))?;
        }

        tx.commit()
            .map_err(|e| map_sql_err("commit_idempotency_key", e))?;
        Ok(IdempotencyCheckOutcome::Acquired)
    }

    pub(crate) fn complete_idempotency_impl(
        &self,
        idempotency_key: &str,
        status: &str,
        response_json: Option<&str>,
    ) -> AppResult<()> {
        self.in_immediate_transaction("complete_idempotency", |tx| {
            tx.execute(
                "UPDATE idempotency_keys
                 SET status = ?1, response_json = ?2
                 WHERE idempotency_key = ?3",
                params![status, response_json, idempotency_key],
            )?;
            Ok(())
        })
    }

    pub(crate) fn verify_execution_lock_fencing_impl(
        &self,
        resource_key: &str,
        owner_id: &str,
        expected_fencing_token: i64,
    ) -> AppResult<()> {
        let conn = self.open_connection()?;
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT owner_id, fencing_token FROM execution_locks WHERE resource_key = ?1",
                params![resource_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| map_sql_err("verify_fencing_token", e))?;

        match row {
            Some((cur_owner, cur_token))
                if cur_owner == owner_id && cur_token == expected_fencing_token =>
            {
                Ok(())
            }
            Some((cur_owner, cur_token)) => Err(AppError::Conflict {
                kind: "STALE_FENCING_TOKEN".to_string(),
                message: format!(
                    "stale worker rejected for '{resource_key}': expected owner '{owner_id}' token {expected_fencing_token}, found owner '{cur_owner}' token {cur_token}"
                ),
            }),
            None => Err(AppError::Conflict {
                kind: "LOCK_LOST".to_string(),
                message: format!(
                    "execution lock '{resource_key}' was lost before fencing check (token {expected_fencing_token})"
                ),
            }),
        }
    }

    pub(crate) fn get_execution_lock_info_impl(
        &self,
        resource_key: &str,
    ) -> AppResult<Option<ExecutionLockInfo>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT resource_key, owner_id, fencing_token, heartbeat_at, expires_at
             FROM execution_locks WHERE resource_key = ?1",
            params![resource_key],
            |r| {
                Ok(ExecutionLockInfo {
                    resource_key: r.get(0)?,
                    owner_id: r.get(1)?,
                    fencing_token: r.get(2)?,
                    heartbeat_at: r.get(3)?,
                    expires_at: r.get(4)?,
                })
            },
        )
        .optional()
        .map_err(|e| map_sql_err("get_execution_lock_info", e))
    }

    pub(crate) fn insert_graph_run_impl(&self, row: &NewGraphRunRow) -> AppResult<GraphRunSummary> {
        let usage_json =
            serde_json::to_string(&GraphRunUsage::default()).unwrap_or_else(|_| "{}".to_string());
        self.in_immediate_transaction("insert_graph_run", |tx| {
            tx.execute(
                "INSERT INTO graph_runs (
                    run_id, project_id, task_id, graph_id, graph_version,
                    definition_digest, status, current_seq, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'Created', 0, ?7, ?7)",
                params![
                    row.run_id.as_str(),
                    row.project_id.as_str(),
                    row.task_id.as_ref().map(|t| t.as_str()),
                    row.graph_id,
                    row.graph_version,
                    row.definition_digest,
                    row.now_utc,
                ],
            )?;
            tx.execute(
                "INSERT INTO graph_run_snapshots (
                    run_id, source_path, compiler_version, compiled_plan_hash,
                    definition_json, pinned_tools_json, pinned_providers_json,
                    inputs_json, inputs_digest, budget_json, usage_json,
                    correlation_id, fencing_token, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0, ?13, ?13)",
                params![
                    row.run_id.as_str(),
                    row.source_path,
                    row.compiler_version,
                    row.compiled_plan_hash,
                    row.definition_json,
                    row.pinned_tools_json,
                    row.pinned_providers_json,
                    row.inputs_json,
                    row.inputs_digest,
                    row.budget_json,
                    usage_json,
                    row.correlation_id,
                    row.now_utc,
                ],
            )?;
            Ok(())
        })?;

        self.get_graph_run_snapshot_impl(&row.run_id)?
            .map(|s| s.summary)
            .ok_or_else(|| AppError::NotFound {
                entity: "GraphRun".to_string(),
                id: row.run_id.to_string(),
            })
    }

    pub(crate) fn get_graph_run_snapshot_impl(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Option<GraphRunSnapshotRow>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT r.run_id, r.project_id, r.task_id, r.graph_id, r.graph_version,
                    r.definition_digest, s.compiled_plan_hash, s.compiler_version,
                    r.status, r.current_seq, s.error_code, s.error_message,
                    s.intervention_reason, s.usage_json, r.created_at, r.updated_at,
                    s.source_path, s.definition_json, s.pinned_tools_json,
                    s.pinned_providers_json, s.inputs_json, s.inputs_digest,
                    s.budget_json, s.correlation_id, s.fencing_token
             FROM graph_runs r
             INNER JOIN graph_run_snapshots s ON s.run_id = r.run_id
             WHERE r.run_id = ?1",
            params![run_id.as_str()],
            |row| {
                let summary = map_graph_run_summary_row(row)?;
                Ok(GraphRunSnapshotRow {
                    summary,
                    source_path: row.get(16)?,
                    definition_json: row.get(17)?,
                    pinned_tools_json: row.get(18)?,
                    pinned_providers_json: row.get(19)?,
                    inputs_json: row.get(20)?,
                    inputs_digest: row.get(21)?,
                    budget_json: row.get(22)?,
                    correlation_id: row.get(23)?,
                    fencing_token: row.get(24)?,
                })
            },
        )
        .optional()
        .map_err(|e| map_sql_err("get_graph_run_snapshot", e))
    }

    pub(crate) fn list_graph_runs_impl(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>> {
        let conn = self.open_connection()?;
        match project_id {
            Some(pid) => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{GRAPH_RUN_SELECT_SQL} WHERE r.project_id = ?1 ORDER BY r.created_at DESC, r.rowid DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_graph_runs_project", e))?;
                let rows = stmt
                    .query_map(params![pid.as_str()], map_graph_run_summary_row)
                    .map_err(|e| map_sql_err("list_graph_runs_project", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_graph_runs_project", e))?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{GRAPH_RUN_SELECT_SQL} ORDER BY r.created_at DESC, r.rowid DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_graph_runs_all", e))?;
                let rows = stmt
                    .query_map([], map_graph_run_summary_row)
                    .map_err(|e| map_sql_err("list_graph_runs_all", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_graph_runs_all", e))?;
                Ok(rows)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_graph_run_state_impl(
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
        let usage_json = serde_json::to_string(usage).unwrap_or_else(|_| "{}".to_string());
        self.in_immediate_transaction("update_graph_run_state", |tx| {
            tx.execute(
                "UPDATE graph_runs
                 SET status = ?1, current_seq = ?2, updated_at = ?3
                 WHERE run_id = ?4",
                params![status.as_str(), current_seq, now_utc, run_id.as_str()],
            )?;
            if let Some(ft) = fencing_token {
                tx.execute(
                    "UPDATE graph_run_snapshots
                     SET usage_json = ?1, error_code = ?2, error_message = ?3,
                         intervention_reason = ?4, fencing_token = ?5, updated_at = ?6
                     WHERE run_id = ?7",
                    params![
                        usage_json,
                        error_code,
                        error_message,
                        intervention_reason,
                        ft,
                        now_utc,
                        run_id.as_str(),
                    ],
                )?;
            } else {
                tx.execute(
                    "UPDATE graph_run_snapshots
                     SET usage_json = ?1, error_code = ?2, error_message = ?3,
                         intervention_reason = ?4, updated_at = ?5
                     WHERE run_id = ?6",
                    params![
                        usage_json,
                        error_code,
                        error_message,
                        intervention_reason,
                        now_utc,
                        run_id.as_str(),
                    ],
                )?;
            }
            Ok(())
        })
    }

    pub(crate) fn insert_node_execution_impl(
        &self,
        row: &NewNodeExecutionRow,
    ) -> AppResult<GraphNodeExecutionRecord> {
        self.in_immediate_transaction("insert_node_execution", |tx| {
            tx.execute(
                "INSERT INTO graph_node_executions (
                    node_exec_id, run_id, node_id, node_type, loop_path,
                    attempt, status, output_digest, started_at, finished_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, NULL)",
                params![
                    row.node_exec_id.as_str(),
                    row.run_id.as_str(),
                    row.node_id,
                    row.node_type.as_str(),
                    row.loop_path,
                    i64::from(row.attempt),
                    node_status_str(row.status),
                    row.started_at,
                ],
            )?;
            tx.execute(
                "INSERT INTO graph_node_execution_details (
                    node_exec_id, run_id, input_json, output_json, duration_ms,
                    error_code, error_message, side_effect_class, is_idempotent,
                    provider_usage_json, updated_at
                 ) VALUES (?1, ?2, ?3, NULL, NULL, NULL, NULL, ?4, ?5, NULL, ?6)",
                params![
                    row.node_exec_id.as_str(),
                    row.run_id.as_str(),
                    row.input_json,
                    row.side_effect_class.map(|s| s.as_str()),
                    if row.is_idempotent { 1 } else { 0 },
                    row.now_utc,
                ],
            )?;
            Ok(())
        })?;

        Ok(GraphNodeExecutionRecord {
            node_exec_id: row.node_exec_id.clone(),
            run_id: row.run_id.clone(),
            node_id: row.node_id.clone(),
            node_type: row.node_type,
            loop_path: row.loop_path.clone(),
            attempt: row.attempt,
            status: row.status,
            output_digest: None,
            input_json: row
                .input_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok()),
            output_json: None,
            duration_ms: None,
            error_code: None,
            error_message: None,
            side_effect_class: row.side_effect_class,
            is_idempotent: row.is_idempotent,
            provider_usage: None,
            started_at: row.started_at.clone(),
            finished_at: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_node_execution_impl(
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
        self.in_immediate_transaction("update_node_execution", |tx| {
            tx.execute(
                "UPDATE graph_node_executions
                 SET status = ?1, output_digest = ?2, finished_at = ?3
                 WHERE node_exec_id = ?4",
                params![
                    node_status_str(status),
                    output_digest,
                    finished_at,
                    node_exec_id.as_str(),
                ],
            )?;
            tx.execute(
                "UPDATE graph_node_execution_details
                 SET output_json = ?1, duration_ms = ?2, error_code = ?3,
                     error_message = ?4, provider_usage_json = ?5, updated_at = ?6
                 WHERE node_exec_id = ?7",
                params![
                    output_json,
                    duration_ms.map(|v| v as i64),
                    error_code,
                    error_message,
                    provider_usage_json,
                    now_utc,
                    node_exec_id.as_str(),
                ],
            )?;
            Ok(())
        })
    }

    pub(crate) fn list_node_executions_impl(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<GraphNodeExecutionRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT n.node_exec_id, n.run_id, n.node_id, n.node_type, n.loop_path,
                        n.attempt, n.status, n.output_digest, d.input_json, d.output_json,
                        d.duration_ms, d.error_code, d.error_message, d.side_effect_class,
                        d.is_idempotent, d.provider_usage_json, n.started_at, n.finished_at
                 FROM graph_node_executions n
                 LEFT JOIN graph_node_execution_details d ON d.node_exec_id = n.node_exec_id
                 WHERE n.run_id = ?1
                 ORDER BY n.rowid ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_node_executions", e))?;
        let rows = stmt
            .query_map(params![run_id.as_str()], |row| {
                let input_raw: Option<String> = row.get(8)?;
                let output_raw: Option<String> = row.get(9)?;
                let usage_raw: Option<String> = row.get(15)?;
                Ok(GraphNodeExecutionRecord {
                    node_exec_id: NodeExecutionId::parse(row.get::<_, String>(0)?)
                        .expect("valid node_exec_id"),
                    run_id: GraphRunId::parse(row.get::<_, String>(1)?).expect("valid run_id"),
                    node_id: row.get(2)?,
                    node_type: GraphNodeType::parse_str(&row.get::<_, String>(3)?)
                        .unwrap_or(GraphNodeType::ToolNode),
                    loop_path: row.get(4)?,
                    attempt: row.get::<_, i64>(5)? as u32,
                    status: parse_node_status(&row.get::<_, String>(6)?),
                    output_digest: row.get(7)?,
                    input_json: input_raw.and_then(|s| serde_json::from_str(&s).ok()),
                    output_json: output_raw.and_then(|s| serde_json::from_str(&s).ok()),
                    duration_ms: row.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                    error_code: row.get(11)?,
                    error_message: row.get(12)?,
                    side_effect_class: row
                        .get::<_, Option<String>>(13)?
                        .as_deref()
                        .and_then(SideEffectClass::parse_str),
                    is_idempotent: row.get::<_, Option<i64>>(14)?.unwrap_or(1) != 0,
                    provider_usage: usage_raw
                        .and_then(|s| serde_json::from_str::<AgentUsage>(&s).ok()),
                    started_at: row.get(16)?,
                    finished_at: row.get(17)?,
                })
            })
            .map_err(|e| map_sql_err("list_node_executions", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_node_executions", e))?;
        Ok(rows)
    }

    pub(crate) fn insert_tool_invocation_impl(
        &self,
        row: &NewToolInvocationRow,
    ) -> AppResult<ToolInvocationRecord> {
        self.in_immediate_transaction("insert_tool_invocation", |tx| {
            tx.execute(
                "INSERT INTO tool_invocations (
                    invocation_id, run_id, node_exec_id, tool_id, tool_version,
                    side_effect_class, is_idempotent, args_summary_redacted,
                    exit_code, duration_ms, output_digest, invoked_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    row.invocation_id.as_str(),
                    row.run_id.as_str(),
                    row.node_exec_id.as_str(),
                    row.tool_id,
                    row.tool_version,
                    row.side_effect_class.as_str(),
                    if row.is_idempotent { 1 } else { 0 },
                    row.args_summary_redacted,
                    row.exit_code,
                    row.duration_ms.map(|v| v as i64),
                    row.output_digest,
                    row.invoked_at,
                ],
            )?;
            Ok(())
        })?;

        Ok(ToolInvocationRecord {
            invocation_id: row.invocation_id.clone(),
            run_id: row.run_id.clone(),
            node_exec_id: row.node_exec_id.clone(),
            tool_id: row.tool_id.clone(),
            tool_version: row.tool_version.clone(),
            side_effect_class: row.side_effect_class,
            is_idempotent: row.is_idempotent,
            args_summary_redacted: row.args_summary_redacted.clone(),
            exit_code: row.exit_code,
            duration_ms: row.duration_ms,
            output_digest: row.output_digest.clone(),
            invoked_at: row.invoked_at.clone(),
        })
    }

    pub(crate) fn list_tool_invocations_impl(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<ToolInvocationRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT invocation_id, run_id, node_exec_id, tool_id, tool_version,
                        side_effect_class, is_idempotent, args_summary_redacted,
                        exit_code, duration_ms, output_digest, invoked_at
                 FROM tool_invocations
                 WHERE run_id = ?1
                 ORDER BY invoked_at ASC, rowid ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_tool_invocations", e))?;
        let rows = stmt
            .query_map(params![run_id.as_str()], |row| {
                Ok(ToolInvocationRecord {
                    invocation_id: ToolInvocationId::parse(row.get::<_, String>(0)?)
                        .expect("valid invocation_id"),
                    run_id: GraphRunId::parse(row.get::<_, String>(1)?).expect("valid run_id"),
                    node_exec_id: NodeExecutionId::parse(row.get::<_, String>(2)?)
                        .expect("valid node_exec_id"),
                    tool_id: row.get(3)?,
                    tool_version: row.get(4)?,
                    side_effect_class: SideEffectClass::parse_str(&row.get::<_, String>(5)?)
                        .unwrap_or(SideEffectClass::ReadOnly),
                    is_idempotent: row.get::<_, i64>(6)? != 0,
                    args_summary_redacted: row.get(7)?,
                    exit_code: row.get(8)?,
                    duration_ms: row.get::<_, Option<i64>>(9)?.map(|v| v as u64),
                    output_digest: row.get(10)?,
                    invoked_at: row.get(11)?,
                })
            })
            .map_err(|e| map_sql_err("list_tool_invocations", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_tool_invocations", e))?;
        Ok(rows)
    }

    pub(crate) fn insert_run_validation_report_impl(
        &self,
        row: &NewRunValidationReportRow,
    ) -> AppResult<()> {
        self.in_immediate_transaction("insert_run_validation_report", |tx| {
            tx.execute(
                "INSERT INTO validation_reports (
                    report_id, project_id, change_id, run_id, validator_id,
                    status, violations_json, report_digest, created_at
                 ) VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    row.report_id.as_str(),
                    row.project_id.as_str(),
                    row.run_id.as_str(),
                    row.validator_id,
                    row.status.as_str(),
                    row.violations_json,
                    row.report_digest,
                    row.created_at,
                ],
            )?;
            Ok(())
        })
    }

    pub(crate) fn insert_checkpoint_impl(
        &self,
        row: &NewCheckpointRow,
    ) -> AppResult<CheckpointRecord> {
        self.in_immediate_transaction("insert_checkpoint", |tx| {
            tx.execute(
                "INSERT INTO checkpoints (
                    checkpoint_id, run_id, journal_seq, state_json, state_digest, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    row.checkpoint_id.as_str(),
                    row.run_id.as_str(),
                    row.journal_seq,
                    row.state_json,
                    row.state_digest,
                    row.created_at,
                ],
            )?;
            Ok(())
        })?;

        Ok(CheckpointRecord {
            checkpoint_id: row.checkpoint_id.clone(),
            run_id: row.run_id.clone(),
            journal_seq: row.journal_seq,
            state_json: row.state_json.clone(),
            state_digest: row.state_digest.clone(),
            created_at: row.created_at.clone(),
        })
    }

    pub(crate) fn list_checkpoints_impl(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<CheckpointRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT checkpoint_id, run_id, journal_seq, state_json, state_digest, created_at
                 FROM checkpoints
                 WHERE run_id = ?1
                 ORDER BY journal_seq DESC, rowid DESC",
            )
            .map_err(|e| map_sql_err("prepare_list_checkpoints", e))?;
        let rows = stmt
            .query_map(params![run_id.as_str()], |row| {
                Ok(CheckpointRecord {
                    checkpoint_id: CheckpointId::parse(row.get::<_, String>(0)?)
                        .expect("valid checkpoint_id"),
                    run_id: GraphRunId::parse(row.get::<_, String>(1)?).expect("valid run_id"),
                    journal_seq: row.get(2)?,
                    state_json: row.get(3)?,
                    state_digest: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })
            .map_err(|e| map_sql_err("list_checkpoints", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_checkpoints", e))?;
        Ok(rows)
    }

    pub(crate) fn append_graph_journal_impl(
        &self,
        run_id: &GraphRunId,
        entry_type: &str,
        payload_json: &str,
        recorded_at: &str,
    ) -> AppResult<JournalEntryRecord> {
        self.in_immediate_transaction("append_graph_journal", |tx| {
            let prev_hash: String = tx
                .query_row(
                    "SELECT entry_hash FROM execution_journal
                     WHERE journal_scope = 'GraphRun' AND run_id = ?1
                     ORDER BY journal_seq DESC LIMIT 1",
                    params![run_id.as_str()],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_else(|| "genesis".to_string());

            let entry_hash = sha256_hex(&format!(
                "{prev_hash}|GraphRun|{}|{entry_type}|{payload_json}|{recorded_at}",
                run_id.as_str()
            ));

            tx.execute(
                "INSERT INTO execution_journal (
                    journal_scope, run_id, change_id, entry_type, payload_json,
                    prev_hash, entry_hash, recorded_at
                 ) VALUES ('GraphRun', ?1, NULL, ?2, ?3, ?4, ?5, ?6)",
                params![
                    run_id.as_str(),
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
                journal_scope: "GraphRun".to_string(),
                change_id: None,
                entry_type: entry_type.to_string(),
                payload_json: payload_json.to_string(),
                prev_hash,
                entry_hash,
                recorded_at: recorded_at.to_string(),
            })
        })
    }

    pub(crate) fn list_graph_journal_impl(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<JournalEntryRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT journal_seq, journal_scope, change_id, entry_type,
                        payload_json, prev_hash, entry_hash, recorded_at
                 FROM execution_journal
                 WHERE journal_scope = 'GraphRun' AND run_id = ?1
                 ORDER BY journal_seq ASC",
            )
            .map_err(|e| map_sql_err("prepare_list_graph_journal", e))?;
        let rows = stmt
            .query_map(params![run_id.as_str()], |row| {
                Ok(JournalEntryRecord {
                    journal_seq: row.get(0)?,
                    journal_scope: row.get(1)?,
                    change_id: row
                        .get::<_, Option<String>>(2)?
                        .and_then(|s| gantry_domain::ChangeRequestId::parse(s).ok()),
                    entry_type: row.get(3)?,
                    payload_json: row.get(4)?,
                    prev_hash: row.get(5)?,
                    entry_hash: row.get(6)?,
                    recorded_at: row.get(7)?,
                })
            })
            .map_err(|e| map_sql_err("list_graph_journal", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_graph_journal", e))?;
        Ok(rows)
    }

    pub(crate) fn create_node_approval_request_impl(
        &self,
        row: &NewNodeApprovalRequestRow,
    ) -> AppResult<ApprovalRequestRecord> {
        self.in_immediate_transaction("create_node_approval_request", |tx| {
            tx.execute(
                "INSERT INTO approval_requests (
                    approval_id, project_id, change_id, run_id, node_exec_id,
                    approval_mode, bound_hash, pre_image_hashes_json,
                    scope_summary, status, expires_at, created_at, updated_at
                 ) VALUES (?1, ?2, NULL, NULL, ?3, ?4, ?5, ?6, ?7, 'Pending', ?8, ?9, ?9)",
                params![
                    row.approval_id.as_str(),
                    row.project_id.as_str(),
                    row.node_exec_id.as_str(),
                    match row.approval_mode {
                        ApprovalMode::DirectUserCommit => "DirectUserCommit",
                        ApprovalMode::ExplicitGate => "ExplicitGate",
                    },
                    row.bound_hash,
                    row.pre_image_hashes_json,
                    row.scope_summary,
                    row.expires_at,
                    row.now_utc,
                ],
            )?;
            Ok(())
        })?;

        Ok(ApprovalRequestRecord {
            approval_id: row.approval_id.clone(),
            project_id: row.project_id.clone(),
            change_id: None,
            run_id: None,
            node_exec_id: Some(row.node_exec_id.clone()),
            approval_mode: row.approval_mode,
            bound_hash: row.bound_hash.clone(),
            pre_image_hashes_json: row.pre_image_hashes_json.clone(),
            scope_summary: row.scope_summary.clone(),
            status: ApprovalRequestStatus::Pending,
            expires_at: row.expires_at.clone(),
            created_at: row.now_utc.clone(),
            updated_at: row.now_utc.clone(),
            decisions: Vec::new(),
        })
    }

    pub(crate) fn list_approvals_for_run_impl(
        &self,
        run_id: &GraphRunId,
    ) -> AppResult<Vec<ApprovalRequestRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT a.approval_id, a.project_id, a.change_id, a.run_id, a.node_exec_id,
                        a.approval_mode, a.bound_hash, a.pre_image_hashes_json,
                        a.scope_summary, a.status, a.expires_at, a.created_at, a.updated_at
                 FROM approval_requests a
                 LEFT JOIN graph_node_executions n ON n.node_exec_id = a.node_exec_id
                 WHERE a.run_id = ?1 OR n.run_id = ?1
                 ORDER BY a.created_at DESC, a.rowid DESC",
            )
            .map_err(|e| map_sql_err("prepare_list_run_approvals", e))?;
        let mut list = stmt
            .query_map(params![run_id.as_str()], |row| {
                Ok(ApprovalRequestRecord {
                    approval_id: ApprovalRequestId::parse(row.get::<_, String>(0)?)
                        .expect("valid approval_id"),
                    project_id: ProjectId::parse(row.get::<_, String>(1)?)
                        .expect("valid project_id"),
                    change_id: row
                        .get::<_, Option<String>>(2)?
                        .and_then(|s| gantry_domain::ChangeRequestId::parse(s).ok()),
                    run_id: row
                        .get::<_, Option<String>>(3)?
                        .and_then(|s| GraphRunId::parse(s).ok()),
                    node_exec_id: row
                        .get::<_, Option<String>>(4)?
                        .and_then(|s| NodeExecutionId::parse(s).ok()),
                    approval_mode: match row.get::<_, String>(5)?.as_str() {
                        "DirectUserCommit" => ApprovalMode::DirectUserCommit,
                        _ => ApprovalMode::ExplicitGate,
                    },
                    bound_hash: row.get(6)?,
                    pre_image_hashes_json: row.get(7)?,
                    scope_summary: row.get(8)?,
                    status: match row.get::<_, String>(9)?.as_str() {
                        "Pending" => ApprovalRequestStatus::Pending,
                        "Approved" => ApprovalRequestStatus::Approved,
                        "Rejected" => ApprovalRequestStatus::Rejected,
                        "Expired" => ApprovalRequestStatus::Expired,
                        _ => ApprovalRequestStatus::Cancelled,
                    },
                    expires_at: row.get(10)?,
                    created_at: row.get(11)?,
                    updated_at: row.get(12)?,
                    decisions: Vec::new(),
                })
            })
            .map_err(|e| map_sql_err("list_run_approvals", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_run_approvals", e))?;

        for apr in &mut list {
            let mut dstmt = conn
                .prepare(
                    "SELECT decision_id, approval_id, decision, approval_mode, bound_hash,
                            actor, rationale, decided_at
                     FROM approval_decisions
                     WHERE approval_id = ?1
                     ORDER BY decided_at ASC, rowid ASC",
                )
                .map_err(|e| map_sql_err("prepare_run_decisions", e))?;
            apr.decisions = dstmt
                .query_map(params![apr.approval_id.as_str()], |r| {
                    Ok(gantry_app::ApprovalDecisionRecord {
                        decision_id: gantry_domain::ApprovalDecisionId::parse(
                            r.get::<_, String>(0)?,
                        )
                        .expect("valid decision_id"),
                        approval_id: ApprovalRequestId::parse(r.get::<_, String>(1)?)
                            .expect("valid approval_id"),
                        decision: r.get(2)?,
                        approval_mode: match r.get::<_, String>(3)?.as_str() {
                            "DirectUserCommit" => ApprovalMode::DirectUserCommit,
                            _ => ApprovalMode::ExplicitGate,
                        },
                        bound_hash: r.get(4)?,
                        actor: r.get(5)?,
                        rationale: r.get(6)?,
                        decided_at: r.get(7)?,
                    })
                })
                .map_err(|e| map_sql_err("query_run_decisions", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_run_decisions", e))?;
        }
        Ok(list)
    }

    pub(crate) fn list_recovery_graph_runs_impl(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>> {
        let conn = self.open_connection()?;
        let filter = "r.status IN ('Running', 'Cancelling', 'Interrupted', 'Recovering', 'NeedsIntervention')";
        match project_id {
            Some(pid) => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{GRAPH_RUN_SELECT_SQL} WHERE r.project_id = ?1 AND {filter} ORDER BY r.updated_at DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_recovery_runs_project", e))?;
                let rows = stmt
                    .query_map(params![pid.as_str()], map_graph_run_summary_row)
                    .map_err(|e| map_sql_err("list_recovery_runs_project", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_recovery_runs_project", e))?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn
                    .prepare(&format!(
                        "{GRAPH_RUN_SELECT_SQL} WHERE {filter} ORDER BY r.updated_at DESC"
                    ))
                    .map_err(|e| map_sql_err("prepare_list_recovery_runs_all", e))?;
                let rows = stmt
                    .query_map([], map_graph_run_summary_row)
                    .map_err(|e| map_sql_err("list_recovery_runs_all", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_recovery_runs_all", e))?;
                Ok(rows)
            }
        }
    }

    // ========================================================================
    // Tool Registry Persistence
    // ========================================================================

    pub(crate) fn upsert_tool_definition_impl(
        &self,
        tool: &ToolDefinition,
        allow_overwrite: bool,
        now_utc: &str,
    ) -> AppResult<(ToolDefinition, String, String)> {
        let scope_key = tool
            .project_id
            .as_ref()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "global".to_string());
        let input_schema_json =
            serde_json::to_string(&tool.input_schema).map_err(|e| AppError::Storage {
                operation: "serialize_tool_input_schema".to_string(),
                message: e.to_string(),
            })?;
        let output_schema_json =
            serde_json::to_string(&tool.output_schema).map_err(|e| AppError::Storage {
                operation: "serialize_tool_output_schema".to_string(),
                message: e.to_string(),
            })?;
        let capabilities_json =
            serde_json::to_string(&tool.capabilities).unwrap_or_else(|_| "[]".to_string());
        let permissions_json =
            serde_json::to_string(&tool.required_permissions).unwrap_or_else(|_| "[]".to_string());

        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_upsert_tool", e))?;

        let existing_created: Option<String> = tx
            .query_row(
                "SELECT created_at FROM tool_registry
                 WHERE scope_key = ?1 AND tool_id = ?2 AND version = ?3",
                params![scope_key, tool.tool_id, tool.version],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| map_sql_err("check_existing_tool", e))?;

        if let Some(created_at) = existing_created {
            if !allow_overwrite {
                return Err(AppError::Conflict {
                    kind: "DUPLICATE_TOOL_VERSION".to_string(),
                    message: format!(
                        "tool '{}@{}' is already registered in scope '{}'",
                        tool.tool_id, tool.version, scope_key
                    ),
                });
            }
            tx.execute(
                "UPDATE tool_registry
                 SET display_name = ?1, description = ?2, input_schema_json = ?3,
                     output_schema_json = ?4, capabilities_json = ?5,
                     required_permissions_json = ?6, side_effect_class = ?7,
                     is_idempotent = ?8, timeout_ms = ?9, max_output_bytes = ?10,
                     availability = ?11, updated_at = ?12
                 WHERE scope_key = ?13 AND tool_id = ?14 AND version = ?15",
                params![
                    tool.display_name,
                    tool.description,
                    input_schema_json,
                    output_schema_json,
                    capabilities_json,
                    permissions_json,
                    tool.side_effect_class.as_str(),
                    if tool.is_idempotent { 1 } else { 0 },
                    tool.timeout_ms as i64,
                    tool.max_output_bytes as i64,
                    tool.availability.as_str(),
                    now_utc,
                    scope_key,
                    tool.tool_id,
                    tool.version,
                ],
            )
            .map_err(|e| map_sql_err("update_tool_registry", e))?;
            tx.commit()
                .map_err(|e| map_sql_err("commit_update_tool", e))?;
            return Ok((tool.clone(), created_at, now_utc.to_string()));
        }

        tx.execute(
            "INSERT INTO tool_registry (
                scope_key, tool_id, version, project_id, display_name, description,
                input_schema_json, output_schema_json, capabilities_json,
                required_permissions_json, side_effect_class, is_idempotent,
                timeout_ms, max_output_bytes, availability, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)",
            params![
                scope_key,
                tool.tool_id,
                tool.version,
                tool.project_id.as_ref().map(|p| p.as_str()),
                tool.display_name,
                tool.description,
                input_schema_json,
                output_schema_json,
                capabilities_json,
                permissions_json,
                tool.side_effect_class.as_str(),
                if tool.is_idempotent { 1 } else { 0 },
                tool.timeout_ms as i64,
                tool.max_output_bytes as i64,
                tool.availability.as_str(),
                now_utc,
            ],
        )
        .map_err(|e| map_sql_err("insert_tool_registry", e))?;

        tx.commit()
            .map_err(|e| map_sql_err("commit_insert_tool", e))?;
        Ok((tool.clone(), now_utc.to_string(), now_utc.to_string()))
    }

    pub(crate) fn list_tool_definitions_impl(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<(ToolDefinition, String, String)>> {
        let conn = self.open_connection()?;
        let sql = match project_id {
            Some(_) => {
                "SELECT tool_id, version, project_id, display_name, description,
                        input_schema_json, output_schema_json, capabilities_json,
                        required_permissions_json, side_effect_class, is_idempotent,
                        timeout_ms, max_output_bytes, availability, created_at, updated_at
                 FROM tool_registry
                 WHERE scope_key = 'global' OR scope_key = ?1
                 ORDER BY tool_id ASC, version ASC, scope_key ASC"
            }
            None => {
                "SELECT tool_id, version, project_id, display_name, description,
                        input_schema_json, output_schema_json, capabilities_json,
                        required_permissions_json, side_effect_class, is_idempotent,
                        timeout_ms, max_output_bytes, availability, created_at, updated_at
                 FROM tool_registry
                 ORDER BY tool_id ASC, version ASC, scope_key ASC"
            }
        };
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| map_sql_err("prepare_list_tools", e))?;
        let rows = match project_id {
            Some(pid) => stmt
                .query_map(params![pid.as_str()], map_tool_row)
                .map_err(|e| map_sql_err("list_tools_project", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_tools_project", e))?,
            None => stmt
                .query_map([], map_tool_row)
                .map_err(|e| map_sql_err("list_tools_all", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_tools_all", e))?,
        };
        Ok(rows)
    }

    pub(crate) fn get_tool_definition_impl(
        &self,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Option<(ToolDefinition, String, String)>> {
        let conn = self.open_connection()?;
        // Project-scoped definition overrides global when project_id is provided.
        if let Some(pid) = project_id {
            if let Some(found) = conn
                .query_row(
                    "SELECT tool_id, version, project_id, display_name, description,
                            input_schema_json, output_schema_json, capabilities_json,
                            required_permissions_json, side_effect_class, is_idempotent,
                            timeout_ms, max_output_bytes, availability, created_at, updated_at
                     FROM tool_registry
                     WHERE scope_key = ?1 AND tool_id = ?2 AND version = ?3",
                    params![pid.as_str(), tool_id, version],
                    map_tool_row,
                )
                .optional()
                .map_err(|e| map_sql_err("get_project_tool", e))?
            {
                return Ok(Some(found));
            }
        }
        conn.query_row(
            "SELECT tool_id, version, project_id, display_name, description,
                    input_schema_json, output_schema_json, capabilities_json,
                    required_permissions_json, side_effect_class, is_idempotent,
                    timeout_ms, max_output_bytes, availability, created_at, updated_at
             FROM tool_registry
             WHERE scope_key = 'global' AND tool_id = ?1 AND version = ?2",
            params![tool_id, version],
            map_tool_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_global_tool", e))
    }

    pub(crate) fn set_tool_availability_impl(
        &self,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
        availability: ToolAvailability,
        now_utc: &str,
    ) -> AppResult<(ToolDefinition, String, String)> {
        let scope_key = project_id
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "global".to_string());
        let updated = self.in_immediate_transaction("set_tool_availability", |tx| {
            tx.execute(
                "UPDATE tool_registry
                 SET availability = ?1, updated_at = ?2
                 WHERE scope_key = ?3 AND tool_id = ?4 AND version = ?5",
                params![availability.as_str(), now_utc, scope_key, tool_id, version],
            )
        })?;
        if updated == 0 {
            return Err(AppError::NotFound {
                entity: "Tool".to_string(),
                id: format!("{tool_id}@{version}"),
            });
        }
        self.get_tool_definition_impl(tool_id, version, project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Tool".to_string(),
                id: format!("{tool_id}@{version}"),
            })
    }

    // ========================================================================
    // Agent Provider / Model Profile Persistence (ZERO raw secrets!)
    // ========================================================================

    pub(crate) fn upsert_provider_profile_impl(
        &self,
        profile: &AgentProviderProfile,
        allow_overwrite: bool,
        now_utc: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)> {
        let scope_key = profile
            .project_id
            .as_ref()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "global".to_string());
        let capabilities_json =
            serde_json::to_string(&profile.capabilities).map_err(|e| AppError::Storage {
                operation: "serialize_provider_capabilities".to_string(),
                message: e.to_string(),
            })?;

        let mut conn = self.open_connection()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin_upsert_provider", e))?;

        let existing_created: Option<String> = tx
            .query_row(
                "SELECT created_at FROM agent_provider_profiles
                 WHERE scope_key = ?1 AND profile_id = ?2",
                params![scope_key, profile.profile_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| map_sql_err("check_existing_provider", e))?;

        if let Some(created_at) = existing_created {
            if !allow_overwrite {
                return Err(AppError::Conflict {
                    kind: "DUPLICATE_PROVIDER_PROFILE".to_string(),
                    message: format!(
                        "provider profile '{}' already exists in scope '{}'",
                        profile.profile_id, scope_key
                    ),
                });
            }
            tx.execute(
                "UPDATE agent_provider_profiles
                 SET provider_id = ?1, provider_kind = ?2, provider_version = ?3,
                     model_id = ?4, display_name = ?5, secret_ref = ?6,
                     capabilities_json = ?7, availability = ?8, updated_at = ?9
                 WHERE scope_key = ?10 AND profile_id = ?11",
                params![
                    profile.provider_id,
                    profile.provider_kind.as_str(),
                    profile.provider_version,
                    profile.model_id,
                    profile.display_name,
                    profile.secret_ref,
                    capabilities_json,
                    profile.availability.as_str(),
                    now_utc,
                    scope_key,
                    profile.profile_id,
                ],
            )
            .map_err(|e| map_sql_err("update_provider_profile", e))?;
            tx.commit()
                .map_err(|e| map_sql_err("commit_update_provider", e))?;
            return Ok((profile.clone(), created_at, now_utc.to_string()));
        }

        tx.execute(
            "INSERT INTO agent_provider_profiles (
                scope_key, profile_id, project_id, provider_id, provider_kind,
                provider_version, model_id, display_name, secret_ref,
                capabilities_json, availability, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
            params![
                scope_key,
                profile.profile_id,
                profile.project_id.as_ref().map(|p| p.as_str()),
                profile.provider_id,
                profile.provider_kind.as_str(),
                profile.provider_version,
                profile.model_id,
                profile.display_name,
                profile.secret_ref,
                capabilities_json,
                profile.availability.as_str(),
                now_utc,
            ],
        )
        .map_err(|e| map_sql_err("insert_provider_profile", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_insert_provider", e))?;
        Ok((profile.clone(), now_utc.to_string(), now_utc.to_string()))
    }

    pub(crate) fn list_provider_profiles_impl(
        &self,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<(AgentProviderProfile, String, String)>> {
        let conn = self.open_connection()?;
        let sql = match project_id {
            Some(_) => {
                "SELECT profile_id, project_id, provider_id, provider_kind, provider_version,
                        model_id, display_name, secret_ref, capabilities_json, availability,
                        created_at, updated_at
                 FROM agent_provider_profiles
                 WHERE scope_key = 'global' OR scope_key = ?1
                 ORDER BY profile_id ASC, scope_key ASC"
            }
            None => {
                "SELECT profile_id, project_id, provider_id, provider_kind, provider_version,
                        model_id, display_name, secret_ref, capabilities_json, availability,
                        created_at, updated_at
                 FROM agent_provider_profiles
                 WHERE scope_key = 'global'
                 ORDER BY profile_id ASC"
            }
        };
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| map_sql_err("prepare_list_providers", e))?;
        let rows = match project_id {
            Some(pid) => stmt
                .query_map(params![pid.as_str()], map_provider_row)
                .map_err(|e| map_sql_err("list_providers_project", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_providers_project", e))?,
            None => stmt
                .query_map([], map_provider_row)
                .map_err(|e| map_sql_err("list_providers_global", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_providers_global", e))?,
        };
        Ok(rows)
    }

    pub(crate) fn get_provider_profile_impl(
        &self,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Option<(AgentProviderProfile, String, String)>> {
        let conn = self.open_connection()?;
        // Never leak another project's profile: only look up exact project scope then global scope.
        if let Some(pid) = project_id {
            if let Some(found) = conn
                .query_row(
                    "SELECT profile_id, project_id, provider_id, provider_kind, provider_version,
                            model_id, display_name, secret_ref, capabilities_json, availability,
                            created_at, updated_at
                     FROM agent_provider_profiles
                     WHERE scope_key = ?1 AND profile_id = ?2",
                    params![pid.as_str(), profile_id],
                    map_provider_row,
                )
                .optional()
                .map_err(|e| map_sql_err("get_project_provider", e))?
            {
                return Ok(Some(found));
            }
        }
        conn.query_row(
            "SELECT profile_id, project_id, provider_id, provider_kind, provider_version,
                    model_id, display_name, secret_ref, capabilities_json, availability,
                    created_at, updated_at
             FROM agent_provider_profiles
             WHERE scope_key = 'global' AND profile_id = ?1",
            params![profile_id],
            map_provider_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_global_provider", e))
    }

    pub(crate) fn set_provider_availability_impl(
        &self,
        profile_id: &str,
        project_id: Option<&ProjectId>,
        availability: ProviderAvailability,
        now_utc: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)> {
        let scope_key = project_id
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "global".to_string());
        let updated = self.in_immediate_transaction("set_provider_availability", |tx| {
            tx.execute(
                "UPDATE agent_provider_profiles
                 SET availability = ?1, updated_at = ?2
                 WHERE scope_key = ?3 AND profile_id = ?4",
                params![availability.as_str(), now_utc, scope_key, profile_id],
            )
        })?;
        if updated == 0 {
            return Err(AppError::NotFound {
                entity: "ProviderProfile".to_string(),
                id: profile_id.to_string(),
            });
        }
        self.get_provider_profile_impl(profile_id, project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ProviderProfile".to_string(),
                id: profile_id.to_string(),
            })
    }
}

fn map_event_row(row: &Row<'_>) -> rusqlite::Result<EventEnvelope> {
    Ok(EventEnvelope {
        event_seq: row.get(0)?,
        project_id: row
            .get::<_, Option<String>>(1)?
            .and_then(|s| ProjectId::parse(s).ok()),
        category: row.get(2)?,
        event_type: row.get(3)?,
        correlation_id: row.get(4)?,
        entity_ref: row.get(5)?,
        payload_json: row.get(6)?,
        emitted_at: row.get(7)?,
    })
}

fn map_graph_run_summary_row(row: &Row<'_>) -> rusqlite::Result<GraphRunSummary> {
    let usage_raw: String = row.get(13)?;
    let usage = serde_json::from_str::<GraphRunUsage>(&usage_raw).unwrap_or_default();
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
        usage,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

fn map_tool_row(row: &Row<'_>) -> rusqlite::Result<(ToolDefinition, String, String)> {
    let input_raw: String = row.get(5)?;
    let output_raw: String = row.get(6)?;
    let caps_raw: String = row.get(7)?;
    let perms_raw: String = row.get(8)?;
    Ok((
        ToolDefinition {
            tool_id: row.get(0)?,
            version: row.get(1)?,
            project_id: row
                .get::<_, Option<String>>(2)?
                .and_then(|s| ProjectId::parse(s).ok()),
            display_name: row.get(3)?,
            description: row.get(4)?,
            input_schema: serde_json::from_str::<SimpleSchema>(&input_raw).unwrap_or_default(),
            output_schema: serde_json::from_str::<SimpleSchema>(&output_raw).unwrap_or_default(),
            capabilities: serde_json::from_str::<Vec<String>>(&caps_raw).unwrap_or_default(),
            required_permissions: serde_json::from_str::<Vec<String>>(&perms_raw)
                .unwrap_or_default(),
            side_effect_class: SideEffectClass::parse_str(&row.get::<_, String>(9)?)
                .unwrap_or(SideEffectClass::ReadOnly),
            is_idempotent: row.get::<_, i64>(10)? != 0,
            timeout_ms: row.get::<_, i64>(11)? as u64,
            max_output_bytes: row.get::<_, i64>(12)? as usize,
            availability: ToolAvailability::parse_str(&row.get::<_, String>(13)?)
                .unwrap_or(ToolAvailability::Disabled),
        },
        row.get(14)?,
        row.get(15)?,
    ))
}

fn map_provider_row(row: &Row<'_>) -> rusqlite::Result<(AgentProviderProfile, String, String)> {
    let caps_raw: String = row.get(8)?;
    Ok((
        AgentProviderProfile {
            profile_id: row.get(0)?,
            project_id: row
                .get::<_, Option<String>>(1)?
                .and_then(|s| ProjectId::parse(s).ok()),
            provider_id: row.get(2)?,
            provider_kind: ProviderKind::parse_str(&row.get::<_, String>(3)?)
                .unwrap_or(ProviderKind::Mock),
            provider_version: row.get(4)?,
            model_id: row.get(5)?,
            display_name: row.get(6)?,
            secret_ref: row.get(7)?,
            capabilities: serde_json::from_str::<ProviderCapabilities>(&caps_raw)
                .unwrap_or_default(),
            availability: ProviderAvailability::parse_str(&row.get::<_, String>(9)?)
                .unwrap_or(ProviderAvailability::Disabled),
        },
        row.get(10)?,
        row.get(11)?,
    ))
}

fn node_status_str(s: NodeExecutionStatus) -> &'static str {
    match s {
        NodeExecutionStatus::Queued => "Queued",
        NodeExecutionStatus::Running => "Running",
        NodeExecutionStatus::WaitingApproval => "WaitingApproval",
        NodeExecutionStatus::Succeeded => "Succeeded",
        NodeExecutionStatus::Failed => "Failed",
        NodeExecutionStatus::Cancelled => "Cancelled",
        NodeExecutionStatus::Skipped => "Skipped",
    }
}

fn parse_node_status(s: &str) -> NodeExecutionStatus {
    match s {
        "Queued" => NodeExecutionStatus::Queued,
        "Running" => NodeExecutionStatus::Running,
        "WaitingApproval" => NodeExecutionStatus::WaitingApproval,
        "Succeeded" => NodeExecutionStatus::Succeeded,
        "Failed" => NodeExecutionStatus::Failed,
        "Cancelled" => NodeExecutionStatus::Cancelled,
        _ => NodeExecutionStatus::Skipped,
    }
}
