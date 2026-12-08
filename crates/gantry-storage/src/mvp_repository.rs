use gantry_app::{
    AppError, AppResult, AsyncJobPatch, AsyncJobRecord, GitCommitRecord, NewAsyncJobRow,
    NewGitCommitRow, NewProcessExecutionRow, NewSequentialTaskRunRow, NewSourceApprovalRow,
    ProcessExecutionPatch, ProcessExecutionRecord, ProjectExecutionConfig, SequentialTaskRunPatch,
    SequentialTaskRunRecord, SourceApprovalRecord, UpsertProjectExecutionConfigRow,
};
use gantry_domain::{
    ApprovalRequestStatus, AsyncJobId, AsyncJobStatus, GitCommitRecordId, MissionId,
    ProcessExecutionId, ProcessExecutionKind, ProcessExecutionStatus, ProjectId, SequentialExecId,
    SequentialTaskRunStatus, SourceApprovalKind, TaskId, ValidationStatus,
};
use rusqlite::{params, OptionalExtension, Row};

use crate::sqlite::{map_sql_err, SqliteStorage};

impl SqliteStorage {
    pub(crate) fn has_v5_mvp_schema_impl(&self) -> bool {
        let Ok(conn) = self.open_connection() else {
            return false;
        };
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='project_execution_configs')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    }

    pub(crate) fn upsert_project_execution_config_impl(
        &self,
        cfg: &UpsertProjectExecutionConfigRow,
    ) -> AppResult<ProjectExecutionConfig> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "upsert_project_execution_config")?;

        let existing_active: i64 = tx
            .query_row(
                "SELECT is_active_selected FROM project_execution_configs WHERE project_id = ?1",
                params![cfg.project_id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| map_sql_err("query_existing_project_exec_config", e))?
            .unwrap_or(0);

        let next_active = match cfg.is_active_selected {
            Some(true) => {
                tx.execute(
                    "UPDATE project_execution_configs SET is_active_selected = 0 WHERE is_active_selected = 1",
                    [],
                )
                .map_err(|e| map_sql_err("clear_active_project_flag", e))?;
                1
            }
            Some(false) => 0,
            None => existing_active,
        };

        tx.execute(
            "INSERT INTO project_execution_configs (
                project_id, is_active_selected, is_git_repo, git_default_branch,
                agent_executable, agent_args_json, agent_timeout_secs,
                test_executable, test_args_json, test_timeout_secs,
                allow_self_approval, push_enabled, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, ?12)
             ON CONFLICT(project_id) DO UPDATE SET
                is_active_selected = excluded.is_active_selected,
                is_git_repo = excluded.is_git_repo,
                git_default_branch = excluded.git_default_branch,
                agent_executable = excluded.agent_executable,
                agent_args_json = excluded.agent_args_json,
                agent_timeout_secs = excluded.agent_timeout_secs,
                test_executable = excluded.test_executable,
                test_args_json = excluded.test_args_json,
                test_timeout_secs = excluded.test_timeout_secs,
                allow_self_approval = excluded.allow_self_approval,
                push_enabled = 0,
                updated_at = excluded.updated_at",
            params![
                cfg.project_id.as_str(),
                next_active,
                i64::from(cfg.is_git_repo),
                cfg.git_default_branch,
                cfg.agent_executable,
                cfg.agent_args_json,
                cfg.agent_timeout_secs as i64,
                cfg.test_executable,
                cfg.test_args_json,
                cfg.test_timeout_secs as i64,
                i64::from(cfg.allow_self_approval),
                cfg.updated_at,
            ],
        )
        .map_err(|e| map_sql_err("upsert_project_execution_config_row", e))?;

        let rec = tx
            .query_row(
                "SELECT project_id, is_active_selected, is_git_repo, git_default_branch,
                        agent_executable, agent_args_json, agent_timeout_secs,
                        test_executable, test_args_json, test_timeout_secs,
                        allow_self_approval, push_enabled, updated_at
                 FROM project_execution_configs WHERE project_id = ?1",
                params![cfg.project_id.as_str()],
                map_project_exec_config_row,
            )
            .map_err(|e| map_sql_err("select_project_exec_config", e))?;

        tx.commit()
            .map_err(|e| map_sql_err("commit_project_exec_config", e))?;
        Ok(rec)
    }

    pub(crate) fn get_project_execution_config_impl(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Option<ProjectExecutionConfig>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT project_id, is_active_selected, is_git_repo, git_default_branch,
                    agent_executable, agent_args_json, agent_timeout_secs,
                    test_executable, test_args_json, test_timeout_secs,
                    allow_self_approval, push_enabled, updated_at
             FROM project_execution_configs WHERE project_id = ?1",
            params![project_id.as_str()],
            map_project_exec_config_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_project_execution_config", e))
    }

    pub(crate) fn set_active_selected_project_impl(
        &self,
        project_id: &ProjectId,
        now_utc: &str,
    ) -> AppResult<ProjectExecutionConfig> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "set_active_selected_project")?;
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE project_id = ?1)",
                params![project_id.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| map_sql_err("check_project_exists_for_select", e))?;
        if !exists {
            return Err(AppError::NotFound {
                entity: "Project".to_string(),
                id: project_id.to_string(),
            });
        }
        tx.execute(
            "UPDATE project_execution_configs SET is_active_selected = 0 WHERE is_active_selected = 1",
            [],
        )
        .map_err(|e| map_sql_err("clear_previous_active_project", e))?;
        tx.execute(
            "INSERT INTO project_execution_configs (
                project_id, is_active_selected, is_git_repo, git_default_branch,
                agent_executable, agent_args_json, agent_timeout_secs,
                test_executable, test_args_json, test_timeout_secs,
                allow_self_approval, push_enabled, updated_at
             ) VALUES (?1, 1, 0, NULL, NULL, '[]', 300, NULL, '[]', 300, 0, 0, ?2)
             ON CONFLICT(project_id) DO UPDATE SET
                is_active_selected = 1,
                updated_at = excluded.updated_at",
            params![project_id.as_str(), now_utc],
        )
        .map_err(|e| map_sql_err("set_active_selected_project_row", e))?;

        let rec = tx
            .query_row(
                "SELECT project_id, is_active_selected, is_git_repo, git_default_branch,
                        agent_executable, agent_args_json, agent_timeout_secs,
                        test_executable, test_args_json, test_timeout_secs,
                        allow_self_approval, push_enabled, updated_at
                 FROM project_execution_configs WHERE project_id = ?1",
                params![project_id.as_str()],
                map_project_exec_config_row,
            )
            .map_err(|e| map_sql_err("select_active_selected_project", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_active_selected_project", e))?;
        Ok(rec)
    }

    pub(crate) fn get_active_selected_project_id_impl(&self) -> AppResult<Option<ProjectId>> {
        let conn = self.open_connection()?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT project_id FROM project_execution_configs WHERE is_active_selected = 1 LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| map_sql_err("get_active_selected_project_id", e))?;
        raw.map(ProjectId::parse).transpose().map_err(Into::into)
    }

    pub(crate) fn insert_source_approval_impl(
        &self,
        row: &NewSourceApprovalRow,
    ) -> AppResult<SourceApprovalRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "insert_source_approval")?;
        tx.execute(
            "INSERT INTO source_approvals (
                approval_id, project_id, mission_id, task_id, exec_id,
                approval_kind, status, canonical_project_root, base_git_head,
                selected_files_json, diff_or_op_digest, summary, requested_by,
                decided_by, decision_rationale, expires_at, created_at, decided_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'Pending', ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13, ?14, NULL)",
            params![
                row.approval_id,
                row.project_id.as_str(),
                row.mission_id.as_ref().map(ToString::to_string),
                row.task_id.as_ref().map(ToString::to_string),
                row.exec_id.as_ref().map(ToString::to_string),
                row.approval_kind.as_str(),
                row.canonical_project_root,
                row.base_git_head,
                row.selected_files_json,
                row.diff_or_op_digest,
                row.summary,
                row.requested_by,
                row.expires_at,
                row.created_at,
            ],
        )
        .map_err(|e| map_sql_err("insert_source_approval", e))?;

        let rec = tx
            .query_row(
                "SELECT approval_id, project_id, mission_id, task_id, exec_id, approval_kind,
                        status, canonical_project_root, base_git_head, selected_files_json,
                        diff_or_op_digest, summary, requested_by, decided_by, decision_rationale,
                        expires_at, created_at, decided_at
                 FROM source_approvals WHERE approval_id = ?1",
                params![row.approval_id],
                map_source_approval_row,
            )
            .map_err(|e| map_sql_err("select_source_approval", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_source_approval", e))?;
        Ok(rec)
    }

    pub(crate) fn get_source_approval_impl(
        &self,
        approval_id: &str,
    ) -> AppResult<Option<SourceApprovalRecord>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT approval_id, project_id, mission_id, task_id, exec_id, approval_kind,
                    status, canonical_project_root, base_git_head, selected_files_json,
                    diff_or_op_digest, summary, requested_by, decided_by, decision_rationale,
                    expires_at, created_at, decided_at
             FROM source_approvals WHERE approval_id = ?1",
            params![approval_id],
            map_source_approval_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_source_approval", e))
    }

    pub(crate) fn list_source_approvals_impl(
        &self,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<SourceApprovalRecord>> {
        let conn = self.open_connection()?;
        let mut sql = String::from(
            "SELECT approval_id, project_id, mission_id, task_id, exec_id, approval_kind,
                    status, canonical_project_root, base_git_head, selected_files_json,
                    diff_or_op_digest, summary, requested_by, decided_by, decision_rationale,
                    expires_at, created_at, decided_at
             FROM source_approvals WHERE 1=1",
        );
        if project_id.is_some() {
            sql.push_str(" AND project_id = ?1");
        }
        if mission_id.is_some() {
            if project_id.is_some() {
                sql.push_str(" AND mission_id = ?2");
            } else {
                sql.push_str(" AND mission_id = ?1");
            }
        }
        sql.push_str(" ORDER BY created_at DESC, rowid DESC");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| map_sql_err("prepare_list_source_approvals", e))?;
        let rows = match (project_id, mission_id) {
            (Some(pid), Some(mid)) => stmt
                .query_map(params![pid.as_str(), mid.as_str()], map_source_approval_row)
                .map_err(|e| map_sql_err("query_source_approvals", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_source_approvals", e))?,
            (Some(pid), None) => stmt
                .query_map(params![pid.as_str()], map_source_approval_row)
                .map_err(|e| map_sql_err("query_source_approvals", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_source_approvals", e))?,
            (None, Some(mid)) => stmt
                .query_map(params![mid.as_str()], map_source_approval_row)
                .map_err(|e| map_sql_err("query_source_approvals", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_source_approvals", e))?,
            (None, None) => stmt
                .query_map([], map_source_approval_row)
                .map_err(|e| map_sql_err("query_source_approvals", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_source_approvals", e))?,
        };
        Ok(rows)
    }

    pub(crate) fn decide_source_approval_impl(
        &self,
        approval_id: &str,
        status: ApprovalRequestStatus,
        decided_by: &str,
        rationale: &str,
        decided_at: &str,
    ) -> AppResult<SourceApprovalRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "decide_source_approval")?;
        let updated = tx
            .execute(
                "UPDATE source_approvals
                 SET status = ?1, decided_by = ?2, decision_rationale = ?3, decided_at = ?4
                 WHERE approval_id = ?5 AND status = 'Pending'",
                params![
                    format!("{status:?}"),
                    decided_by,
                    rationale,
                    decided_at,
                    approval_id
                ],
            )
            .map_err(|e| map_sql_err("update_source_approval", e))?;
        if updated == 0 {
            return Err(AppError::Conflict {
                kind: "SOURCE_APPROVAL_NOT_PENDING".to_string(),
                message: format!("source approval '{approval_id}' is not pending"),
            });
        }
        let rec = tx
            .query_row(
                "SELECT approval_id, project_id, mission_id, task_id, exec_id, approval_kind,
                        status, canonical_project_root, base_git_head, selected_files_json,
                        diff_or_op_digest, summary, requested_by, decided_by, decision_rationale,
                        expires_at, created_at, decided_at
                 FROM source_approvals WHERE approval_id = ?1",
                params![approval_id],
                map_source_approval_row,
            )
            .map_err(|e| map_sql_err("select_decided_source_approval", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_decide_source_approval", e))?;
        Ok(rec)
    }

    pub(crate) fn insert_sequential_task_run_impl(
        &self,
        row: &NewSequentialTaskRunRow,
    ) -> AppResult<SequentialTaskRunRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "insert_sequential_task_run")?;
        let active_flag = i64::from(!row.status.is_terminal());
        tx.execute(
            "INSERT INTO sequential_task_runs (
                exec_id, mission_id, task_id, project_id, attempt_no, status, is_active,
                base_git_head, approval_id, commit_approval_id, agent_exec_id, test_exec_id,
                post_agent_validation_status, post_agent_validation_digest, commit_sha,
                error_code, error_message, started_at, finished_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, ?10, NULL, ?10)",
            params![
                row.exec_id.as_str(),
                row.mission_id.as_str(),
                row.task_id.as_str(),
                row.project_id.as_str(),
                i64::from(row.attempt_no),
                row.status.as_str(),
                active_flag,
                row.base_git_head,
                row.approval_id,
                row.started_at,
            ],
        )
        .map_err(|e| map_sql_err("insert_sequential_task_run", e))?;

        let rec = tx
            .query_row(
                "SELECT exec_id, mission_id, task_id, project_id, attempt_no, status, is_active,
                        base_git_head, approval_id, commit_approval_id, agent_exec_id, test_exec_id,
                        post_agent_validation_status, post_agent_validation_digest, commit_sha,
                        error_code, error_message, started_at, finished_at, updated_at
                 FROM sequential_task_runs WHERE exec_id = ?1",
                params![row.exec_id.as_str()],
                map_sequential_task_run_row,
            )
            .map_err(|e| map_sql_err("select_sequential_task_run", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_sequential_task_run", e))?;
        Ok(rec)
    }

    pub(crate) fn update_sequential_task_run_impl(
        &self,
        patch: &SequentialTaskRunPatch,
    ) -> AppResult<SequentialTaskRunRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "update_sequential_task_run")?;
        let mut cur = tx
            .query_row(
                "SELECT exec_id, mission_id, task_id, project_id, attempt_no, status, is_active,
                        base_git_head, approval_id, commit_approval_id, agent_exec_id, test_exec_id,
                        post_agent_validation_status, post_agent_validation_digest, commit_sha,
                        error_code, error_message, started_at, finished_at, updated_at
                 FROM sequential_task_runs WHERE exec_id = ?1",
                params![patch.exec_id.as_str()],
                map_sequential_task_run_row,
            )
            .optional()
            .map_err(|e| map_sql_err("select_seq_run_for_update", e))?
            .ok_or_else(|| AppError::NotFound {
                entity: "SequentialTaskRun".to_string(),
                id: patch.exec_id.to_string(),
            })?;

        cur.status = patch.status;
        if let Some(a) = patch.is_active {
            cur.is_active = a;
        } else if patch.status.is_terminal() {
            cur.is_active = false;
        }
        if let Some(ref v) = patch.approval_id {
            cur.approval_id = v.clone();
        }
        if let Some(ref v) = patch.commit_approval_id {
            cur.commit_approval_id = v.clone();
        }
        if let Some(ref v) = patch.agent_exec_id {
            cur.agent_exec_id = v.clone();
        }
        if let Some(ref v) = patch.test_exec_id {
            cur.test_exec_id = v.clone();
        }
        if let Some(v) = patch.post_agent_validation_status {
            cur.post_agent_validation_status = v;
        }
        if let Some(ref v) = patch.post_agent_validation_digest {
            cur.post_agent_validation_digest = v.clone();
        }
        if let Some(ref v) = patch.commit_sha {
            cur.commit_sha = v.clone();
        }
        if let Some(ref v) = patch.error_code {
            cur.error_code = v.clone();
        }
        if let Some(ref v) = patch.error_message {
            cur.error_message = v.clone();
        }
        if let Some(ref v) = patch.finished_at {
            cur.finished_at = v.clone();
        }

        tx.execute(
            "UPDATE sequential_task_runs
             SET status = ?1, is_active = ?2, approval_id = ?3, commit_approval_id = ?4,
                 agent_exec_id = ?5, test_exec_id = ?6,
                 post_agent_validation_status = ?7, post_agent_validation_digest = ?8,
                 commit_sha = ?9, error_code = ?10, error_message = ?11,
                 finished_at = ?12, updated_at = ?13
             WHERE exec_id = ?14",
            params![
                cur.status.as_str(),
                i64::from(cur.is_active),
                cur.approval_id,
                cur.commit_approval_id,
                cur.agent_exec_id.as_ref().map(ToString::to_string),
                cur.test_exec_id.as_ref().map(ToString::to_string),
                cur.post_agent_validation_status
                    .map(|s| s.as_str().to_string()),
                cur.post_agent_validation_digest,
                cur.commit_sha,
                cur.error_code,
                cur.error_message,
                cur.finished_at,
                patch.now_utc,
                cur.exec_id.as_str(),
            ],
        )
        .map_err(|e| map_sql_err("update_sequential_task_run_row", e))?;

        cur.updated_at = patch.now_utc.clone();
        tx.commit()
            .map_err(|e| map_sql_err("commit_sequential_task_run_update", e))?;
        Ok(cur)
    }

    pub(crate) fn get_sequential_task_run_impl(
        &self,
        exec_id: &SequentialExecId,
    ) -> AppResult<Option<SequentialTaskRunRecord>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT exec_id, mission_id, task_id, project_id, attempt_no, status, is_active,
                    base_git_head, approval_id, commit_approval_id, agent_exec_id, test_exec_id,
                    post_agent_validation_status, post_agent_validation_digest, commit_sha,
                    error_code, error_message, started_at, finished_at, updated_at
             FROM sequential_task_runs WHERE exec_id = ?1",
            params![exec_id.as_str()],
            map_sequential_task_run_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_sequential_task_run", e))
    }

    pub(crate) fn list_sequential_task_runs_impl(
        &self,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<SequentialTaskRunRecord>> {
        let conn = self.open_connection()?;
        let mut sql = String::from(
            "SELECT exec_id, mission_id, task_id, project_id, attempt_no, status, is_active,
                    base_git_head, approval_id, commit_approval_id, agent_exec_id, test_exec_id,
                    post_agent_validation_status, post_agent_validation_digest, commit_sha,
                    error_code, error_message, started_at, finished_at, updated_at
             FROM sequential_task_runs WHERE 1=1",
        );
        if mission_id.is_some() {
            sql.push_str(" AND mission_id = ?1");
        }
        if task_id.is_some() {
            if mission_id.is_some() {
                sql.push_str(" AND task_id = ?2");
            } else {
                sql.push_str(" AND task_id = ?1");
            }
        }
        sql.push_str(" ORDER BY started_at DESC, attempt_no DESC, rowid DESC");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| map_sql_err("prepare_list_seq_runs", e))?;
        let rows = match (mission_id, task_id) {
            (Some(mid), Some(tid)) => stmt
                .query_map(
                    params![mid.as_str(), tid.as_str()],
                    map_sequential_task_run_row,
                )
                .map_err(|e| map_sql_err("query_seq_runs", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_seq_runs", e))?,
            (Some(mid), None) => stmt
                .query_map(params![mid.as_str()], map_sequential_task_run_row)
                .map_err(|e| map_sql_err("query_seq_runs", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_seq_runs", e))?,
            (None, Some(tid)) => stmt
                .query_map(params![tid.as_str()], map_sequential_task_run_row)
                .map_err(|e| map_sql_err("query_seq_runs", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_seq_runs", e))?,
            (None, None) => stmt
                .query_map([], map_sequential_task_run_row)
                .map_err(|e| map_sql_err("query_seq_runs", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| map_sql_err("collect_seq_runs", e))?,
        };
        Ok(rows)
    }

    pub(crate) fn insert_process_execution_impl(
        &self,
        row: &NewProcessExecutionRow,
    ) -> AppResult<ProcessExecutionRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "insert_process_execution")?;
        tx.execute(
            "INSERT INTO process_executions (
                proc_id, project_id, mission_id, task_id, exec_id, job_id, kind,
                executable, args_json, working_dir, status, exit_code,
                stdout_redacted, stderr_redacted, output_truncated, failure_reason,
                started_at, finished_at, duration_ms, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'Running', NULL, '', '', 0, NULL, ?11, NULL, NULL, ?11)",
            params![
                row.proc_id.as_str(),
                row.project_id.as_str(),
                row.mission_id.as_ref().map(ToString::to_string),
                row.task_id.as_ref().map(ToString::to_string),
                row.exec_id.as_ref().map(ToString::to_string),
                row.job_id.as_ref().map(ToString::to_string),
                row.kind.as_str(),
                row.executable,
                row.args_json,
                row.working_dir,
                row.started_at,
            ],
        )
        .map_err(|e| map_sql_err("insert_process_execution", e))?;

        let rec = tx
            .query_row(
                "SELECT proc_id, project_id, mission_id, task_id, exec_id, job_id, kind,
                        executable, args_json, working_dir, status, exit_code,
                        stdout_redacted, stderr_redacted, output_truncated, failure_reason,
                        started_at, finished_at, duration_ms, updated_at
                 FROM process_executions WHERE proc_id = ?1",
                params![row.proc_id.as_str()],
                map_process_execution_row,
            )
            .map_err(|e| map_sql_err("select_process_execution", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_process_execution", e))?;
        Ok(rec)
    }

    pub(crate) fn update_process_execution_impl(
        &self,
        patch: &ProcessExecutionPatch,
    ) -> AppResult<ProcessExecutionRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "update_process_execution")?;
        let updated = tx
            .execute(
                "UPDATE process_executions
                 SET status = ?1, exit_code = ?2, stdout_redacted = ?3, stderr_redacted = ?4,
                     output_truncated = ?5, failure_reason = ?6, finished_at = ?7,
                     duration_ms = ?8, updated_at = ?9
                 WHERE proc_id = ?10",
                params![
                    patch.status.as_str(),
                    patch.exit_code.flatten(),
                    patch.stdout_redacted,
                    patch.stderr_redacted,
                    i64::from(patch.output_truncated),
                    patch.failure_reason.as_ref().and_then(|x| x.clone()),
                    patch.finished_at,
                    patch.duration_ms,
                    patch.now_utc,
                    patch.proc_id.as_str(),
                ],
            )
            .map_err(|e| map_sql_err("update_process_execution_row", e))?;
        if updated == 0 {
            return Err(AppError::NotFound {
                entity: "ProcessExecution".to_string(),
                id: patch.proc_id.to_string(),
            });
        }
        let rec = tx
            .query_row(
                "SELECT proc_id, project_id, mission_id, task_id, exec_id, job_id, kind,
                        executable, args_json, working_dir, status, exit_code,
                        stdout_redacted, stderr_redacted, output_truncated, failure_reason,
                        started_at, finished_at, duration_ms, updated_at
                 FROM process_executions WHERE proc_id = ?1",
                params![patch.proc_id.as_str()],
                map_process_execution_row,
            )
            .map_err(|e| map_sql_err("select_updated_process_execution", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_process_execution_update", e))?;
        Ok(rec)
    }

    pub(crate) fn get_process_execution_impl(
        &self,
        proc_id: &ProcessExecutionId,
    ) -> AppResult<Option<ProcessExecutionRecord>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT proc_id, project_id, mission_id, task_id, exec_id, job_id, kind,
                    executable, args_json, working_dir, status, exit_code,
                    stdout_redacted, stderr_redacted, output_truncated, failure_reason,
                    started_at, finished_at, duration_ms, updated_at
             FROM process_executions WHERE proc_id = ?1",
            params![proc_id.as_str()],
            map_process_execution_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_process_execution", e))
    }

    pub(crate) fn list_process_executions_impl(
        &self,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        task_id: Option<&TaskId>,
    ) -> AppResult<Vec<ProcessExecutionRecord>> {
        let conn = self.open_connection()?;
        let mut sql = String::from(
            "SELECT proc_id, project_id, mission_id, task_id, exec_id, job_id, kind,
                    executable, args_json, working_dir, status, exit_code,
                    stdout_redacted, stderr_redacted, output_truncated, failure_reason,
                    started_at, finished_at, duration_ms, updated_at
             FROM process_executions WHERE 1=1",
        );
        let mut binds: Vec<String> = Vec::new();
        if let Some(p) = project_id {
            binds.push(p.as_str().to_string());
            sql.push_str(&format!(" AND project_id = ?{}", binds.len()));
        }
        if let Some(m) = mission_id {
            binds.push(m.as_str().to_string());
            sql.push_str(&format!(" AND mission_id = ?{}", binds.len()));
        }
        if let Some(t) = task_id {
            binds.push(t.as_str().to_string());
            sql.push_str(&format!(" AND task_id = ?{}", binds.len()));
        }
        sql.push_str(" ORDER BY started_at DESC, rowid DESC");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| map_sql_err("prepare_list_process_executions", e))?;
        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(binds.iter()),
                map_process_execution_row,
            )
            .map_err(|e| map_sql_err("query_process_executions", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_process_executions", e))?;
        Ok(rows)
    }

    pub(crate) fn insert_git_commit_record_impl(
        &self,
        row: &NewGitCommitRow,
    ) -> AppResult<GitCommitRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "insert_git_commit_record")?;
        tx.execute(
            "INSERT INTO git_commit_records (
                commit_record_id, project_id, mission_id, task_id, exec_id,
                approval_id, branch_name, base_head_sha, commit_sha, commit_message,
                staged_files_json, staged_diff_digest, created_by, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                row.commit_record_id.as_str(),
                row.project_id.as_str(),
                row.mission_id.as_ref().map(ToString::to_string),
                row.task_id.as_ref().map(ToString::to_string),
                row.exec_id.as_ref().map(ToString::to_string),
                row.approval_id,
                row.branch_name,
                row.base_head_sha,
                row.commit_sha,
                row.commit_message,
                row.staged_files_json,
                row.staged_diff_digest,
                row.created_by,
                row.created_at,
            ],
        )
        .map_err(|e| map_sql_err("insert_git_commit_record", e))?;

        let rec = tx
            .query_row(
                "SELECT commit_record_id, project_id, mission_id, task_id, exec_id,
                        approval_id, branch_name, base_head_sha, commit_sha, commit_message,
                        staged_files_json, staged_diff_digest, created_by, created_at
                 FROM git_commit_records WHERE commit_record_id = ?1",
                params![row.commit_record_id.as_str()],
                map_git_commit_row,
            )
            .map_err(|e| map_sql_err("select_git_commit_record", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_git_commit_record", e))?;
        Ok(rec)
    }

    pub(crate) fn list_git_commit_records_impl(
        &self,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GitCommitRecord>> {
        let conn = self.open_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT commit_record_id, project_id, mission_id, task_id, exec_id,
                        approval_id, branch_name, base_head_sha, commit_sha, commit_message,
                        staged_files_json, staged_diff_digest, created_by, created_at
                 FROM git_commit_records WHERE project_id = ?1 ORDER BY created_at DESC, rowid DESC",
            )
            .map_err(|e| map_sql_err("prepare_list_git_commits", e))?;
        let rows = stmt
            .query_map(params![project_id.as_str()], map_git_commit_row)
            .map_err(|e| map_sql_err("query_git_commits", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_sql_err("collect_git_commits", e))?;
        Ok(rows)
    }

    pub(crate) fn insert_async_job_impl(&self, row: &NewAsyncJobRow) -> AppResult<AsyncJobRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "insert_async_job")?;
        tx.execute(
            "INSERT INTO async_jobs (
                job_id, project_id, mission_id, task_id, operation, status, actor,
                correlation_id, idempotency_key, payload_json, result_json, output_tail,
                error_code, error_message, created_at, started_at, finished_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'Queued', ?6, ?7, ?8, ?9, NULL, '', NULL, NULL, ?10, NULL, NULL, ?10)",
            params![
                row.job_id.as_str(),
                row.project_id.as_ref().map(ToString::to_string),
                row.mission_id.as_ref().map(ToString::to_string),
                row.task_id.as_ref().map(ToString::to_string),
                row.operation,
                row.actor,
                row.correlation_id,
                row.idempotency_key,
                row.payload_json,
                row.created_at,
            ],
        )
        .map_err(|e| map_sql_err("insert_async_job", e))?;
        let rec = tx
            .query_row(
                "SELECT job_id, project_id, mission_id, task_id, operation, status, actor,
                        correlation_id, idempotency_key, payload_json, result_json, output_tail,
                        error_code, error_message, created_at, started_at, finished_at, updated_at
                 FROM async_jobs WHERE job_id = ?1",
                params![row.job_id.as_str()],
                map_async_job_row,
            )
            .map_err(|e| map_sql_err("select_async_job", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit_async_job", e))?;
        Ok(rec)
    }

    pub(crate) fn update_async_job_impl(&self, patch: &AsyncJobPatch) -> AppResult<AsyncJobRecord> {
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "update_async_job")?;
        let mut cur = tx
            .query_row(
                "SELECT job_id, project_id, mission_id, task_id, operation, status, actor,
                        correlation_id, idempotency_key, payload_json, result_json, output_tail,
                        error_code, error_message, created_at, started_at, finished_at, updated_at
                 FROM async_jobs WHERE job_id = ?1",
                params![patch.job_id.as_str()],
                map_async_job_row,
            )
            .optional()
            .map_err(|e| map_sql_err("select_async_job_for_update", e))?
            .ok_or_else(|| AppError::NotFound {
                entity: "AsyncJob".to_string(),
                id: patch.job_id.to_string(),
            })?;

        cur.status = patch.status;
        if let Some(ref v) = patch.result_json {
            cur.result_json = v.clone();
        }
        if let Some(ref v) = patch.output_tail {
            cur.output_tail = v.clone();
        }
        if let Some(ref v) = patch.error_code {
            cur.error_code = v.clone();
        }
        if let Some(ref v) = patch.error_message {
            cur.error_message = v.clone();
        }
        if let Some(ref v) = patch.started_at {
            cur.started_at = v.clone();
        }
        if let Some(ref v) = patch.finished_at {
            cur.finished_at = v.clone();
        }

        tx.execute(
            "UPDATE async_jobs
             SET status = ?1, result_json = ?2, output_tail = ?3,
                 error_code = ?4, error_message = ?5, started_at = ?6,
                 finished_at = ?7, updated_at = ?8
             WHERE job_id = ?9",
            params![
                cur.status.as_str(),
                cur.result_json,
                cur.output_tail,
                cur.error_code,
                cur.error_message,
                cur.started_at,
                cur.finished_at,
                patch.now_utc,
                cur.job_id.as_str(),
            ],
        )
        .map_err(|e| map_sql_err("update_async_job_row", e))?;
        cur.updated_at = patch.now_utc.clone();
        tx.commit()
            .map_err(|e| map_sql_err("commit_async_job_update", e))?;
        Ok(cur)
    }

    pub(crate) fn get_async_job_impl(
        &self,
        job_id: &AsyncJobId,
    ) -> AppResult<Option<AsyncJobRecord>> {
        let conn = self.open_connection()?;
        conn.query_row(
            "SELECT job_id, project_id, mission_id, task_id, operation, status, actor,
                    correlation_id, idempotency_key, payload_json, result_json, output_tail,
                    error_code, error_message, created_at, started_at, finished_at, updated_at
             FROM async_jobs WHERE job_id = ?1",
            params![job_id.as_str()],
            map_async_job_row,
        )
        .optional()
        .map_err(|e| map_sql_err("get_async_job", e))
    }

    pub(crate) fn list_async_jobs_impl(
        &self,
        mission_id: Option<&MissionId>,
    ) -> AppResult<Vec<AsyncJobRecord>> {
        let conn = self.open_connection()?;
        match mission_id {
            Some(mid) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT job_id, project_id, mission_id, task_id, operation, status, actor,
                                correlation_id, idempotency_key, payload_json, result_json, output_tail,
                                error_code, error_message, created_at, started_at, finished_at, updated_at
                         FROM async_jobs WHERE mission_id = ?1 ORDER BY created_at DESC, rowid DESC",
                    )
                    .map_err(|e| map_sql_err("prepare_list_async_jobs_by_mission", e))?;
                let rows = stmt
                    .query_map(params![mid.as_str()], map_async_job_row)
                    .map_err(|e| map_sql_err("query_async_jobs_by_mission", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_async_jobs_by_mission", e))?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn
                    .prepare(
                        "SELECT job_id, project_id, mission_id, task_id, operation, status, actor,
                                correlation_id, idempotency_key, payload_json, result_json, output_tail,
                                error_code, error_message, created_at, started_at, finished_at, updated_at
                         FROM async_jobs ORDER BY created_at DESC, rowid DESC",
                    )
                    .map_err(|e| map_sql_err("prepare_list_async_jobs", e))?;
                let rows = stmt
                    .query_map([], map_async_job_row)
                    .map_err(|e| map_sql_err("query_async_jobs", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| map_sql_err("collect_async_jobs", e))?;
                Ok(rows)
            }
        }
    }

    pub(crate) fn mark_inflight_mvp_rows_interrupted_impl(&self, now_utc: &str) -> AppResult<u64> {
        if !self.has_v5_mvp_schema_impl() {
            return Ok(0);
        }
        let mut conn = self.open_connection()?;
        let tx = self.begin_fenced_immediate_tx(&mut conn, "mark_inflight_mvp_rows_interrupted")?;
        let jobs = tx
            .execute(
                "UPDATE async_jobs
                 SET status = 'Interrupted',
                     error_code = COALESCE(error_code, 'DAEMON_RESTART_INTERRUPTED'),
                     error_message = COALESCE(error_message, 'daemon restarted while job was in-flight'),
                     finished_at = COALESCE(finished_at, ?1),
                     updated_at = ?1
                 WHERE status IN ('Queued', 'Running')",
                params![now_utc],
            )
            .map_err(|e| map_sql_err("interrupt_inflight_async_jobs", e))?;

        let procs = tx
            .execute(
                "UPDATE process_executions
                 SET status = 'Cancelled',
                     failure_reason = COALESCE(failure_reason, 'daemon restarted while process was running'),
                     finished_at = COALESCE(finished_at, ?1),
                     updated_at = ?1
                 WHERE status = 'Running'",
                params![now_utc],
            )
            .map_err(|e| map_sql_err("interrupt_inflight_processes", e))?;

        let seq_runs = tx
            .execute(
                "UPDATE sequential_task_runs
                 SET status = 'NeedsIntervention',
                     is_active = 0,
                     error_code = COALESCE(error_code, 'DAEMON_RESTART_INTERRUPTED'),
                     error_message = COALESCE(error_message, 'daemon restarted while sequential step was active'),
                     finished_at = COALESCE(finished_at, ?1),
                     updated_at = ?1
                 WHERE status IN ('RunningAgent', 'ValidatingHarness', 'RunningTest', 'Committing')",
                params![now_utc],
            )
            .map_err(|e| map_sql_err("interrupt_inflight_seq_runs", e))?;

        tx.commit()
            .map_err(|e| map_sql_err("commit_interrupt_inflight_mvp", e))?;
        Ok((jobs + procs + seq_runs) as u64)
    }
}

fn map_project_exec_config_row(row: &Row<'_>) -> rusqlite::Result<ProjectExecutionConfig> {
    let raw_pid: String = row.get(0)?;
    let project_id = ProjectId::parse(raw_pid)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let agent_args_json: String = row.get(5)?;
    let test_args_json: String = row.get(8)?;
    let agent_args: Vec<String> = serde_json::from_str(&agent_args_json).unwrap_or_default();
    let test_args: Vec<String> = serde_json::from_str(&test_args_json).unwrap_or_default();
    Ok(ProjectExecutionConfig {
        project_id,
        is_active_selected: row.get::<_, i64>(1)? != 0,
        is_git_repo: row.get::<_, i64>(2)? != 0,
        git_default_branch: row.get(3)?,
        agent_executable: row.get(4)?,
        agent_args,
        agent_timeout_secs: u64::try_from(row.get::<_, i64>(6)?).unwrap_or(300),
        test_executable: row.get(7)?,
        test_args,
        test_timeout_secs: u64::try_from(row.get::<_, i64>(9)?).unwrap_or(300),
        allow_self_approval: row.get::<_, i64>(10)? != 0,
        push_enabled: row.get::<_, i64>(11)? != 0,
        updated_at: row.get(12)?,
    })
}

fn map_source_approval_row(row: &Row<'_>) -> rusqlite::Result<SourceApprovalRecord> {
    let raw_pid: String = row.get(1)?;
    let project_id = ProjectId::parse(raw_pid)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mission_id = row
        .get::<_, Option<String>>(2)?
        .map(MissionId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let task_id = row
        .get::<_, Option<String>>(3)?
        .map(TaskId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let exec_id = row
        .get::<_, Option<String>>(4)?
        .map(SequentialExecId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let kind_raw: String = row.get(5)?;
    let approval_kind =
        SourceApprovalKind::parse_str(&kind_raw).unwrap_or(SourceApprovalKind::TaskExecution);
    let status_raw: String = row.get(6)?;
    let status = match status_raw.as_str() {
        "Approved" => ApprovalRequestStatus::Approved,
        "Rejected" => ApprovalRequestStatus::Rejected,
        "Expired" => ApprovalRequestStatus::Expired,
        "Cancelled" => ApprovalRequestStatus::Cancelled,
        _ => ApprovalRequestStatus::Pending,
    };
    let files_json: String = row.get(9)?;
    let selected_files: Vec<String> = serde_json::from_str(&files_json).unwrap_or_default();
    Ok(SourceApprovalRecord {
        approval_id: row.get(0)?,
        project_id,
        mission_id,
        task_id,
        exec_id,
        approval_kind,
        status,
        canonical_project_root: row.get(7)?,
        base_git_head: row.get(8)?,
        selected_files,
        diff_or_op_digest: row.get(10)?,
        summary: row.get(11)?,
        requested_by: row.get(12)?,
        decided_by: row.get(13)?,
        decision_rationale: row.get(14)?,
        expires_at: row.get(15)?,
        created_at: row.get(16)?,
        decided_at: row.get(17)?,
    })
}

fn map_sequential_task_run_row(row: &Row<'_>) -> rusqlite::Result<SequentialTaskRunRecord> {
    let exec_id = SequentialExecId::parse(row.get::<_, String>(0)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mission_id = MissionId::parse(row.get::<_, String>(1)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let task_id = TaskId::parse(row.get::<_, String>(2)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let project_id = ProjectId::parse(row.get::<_, String>(3)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let attempt_no = u32::try_from(row.get::<_, i64>(4)?).unwrap_or(1);
    let status = SequentialTaskRunStatus::parse_str(&row.get::<_, String>(5)?)
        .unwrap_or(SequentialTaskRunStatus::NeedsIntervention);
    let agent_exec_id = row
        .get::<_, Option<String>>(10)?
        .map(ProcessExecutionId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let test_exec_id = row
        .get::<_, Option<String>>(11)?
        .map(ProcessExecutionId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let post_agent_validation_status =
        row.get::<_, Option<String>>(12)?.map(|s| match s.as_str() {
            "Pass" => ValidationStatus::Pass,
            "Warn" => ValidationStatus::Warn,
            _ => ValidationStatus::Fail,
        });
    Ok(SequentialTaskRunRecord {
        exec_id,
        mission_id,
        task_id,
        project_id,
        attempt_no,
        status,
        is_active: row.get::<_, i64>(6)? != 0,
        base_git_head: row.get(7)?,
        approval_id: row.get(8)?,
        commit_approval_id: row.get(9)?,
        agent_exec_id,
        test_exec_id,
        post_agent_validation_status,
        post_agent_validation_digest: row.get(13)?,
        commit_sha: row.get(14)?,
        error_code: row.get(15)?,
        error_message: row.get(16)?,
        started_at: row.get(17)?,
        finished_at: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

fn map_process_execution_row(row: &Row<'_>) -> rusqlite::Result<ProcessExecutionRecord> {
    let proc_id = ProcessExecutionId::parse(row.get::<_, String>(0)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let project_id = ProjectId::parse(row.get::<_, String>(1)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mission_id = row
        .get::<_, Option<String>>(2)?
        .map(MissionId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let task_id = row
        .get::<_, Option<String>>(3)?
        .map(TaskId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let exec_id = row
        .get::<_, Option<String>>(4)?
        .map(SequentialExecId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let job_id = row
        .get::<_, Option<String>>(5)?
        .map(AsyncJobId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let kind = ProcessExecutionKind::parse_str(&row.get::<_, String>(6)?)
        .unwrap_or(ProcessExecutionKind::Agent);
    let args: Vec<String> = serde_json::from_str(&row.get::<_, String>(8)?).unwrap_or_default();
    let status = ProcessExecutionStatus::parse_str(&row.get::<_, String>(10)?)
        .unwrap_or(ProcessExecutionStatus::Failed);
    Ok(ProcessExecutionRecord {
        proc_id,
        project_id,
        mission_id,
        task_id,
        exec_id,
        job_id,
        kind,
        executable: row.get(7)?,
        args,
        working_dir: row.get(9)?,
        status,
        exit_code: row.get(11)?,
        stdout_redacted: row.get(12)?,
        stderr_redacted: row.get(13)?,
        output_truncated: row.get::<_, i64>(14)? != 0,
        failure_reason: row.get(15)?,
        started_at: row.get(16)?,
        finished_at: row.get(17)?,
        duration_ms: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

fn map_git_commit_row(row: &Row<'_>) -> rusqlite::Result<GitCommitRecord> {
    let commit_record_id = GitCommitRecordId::parse(row.get::<_, String>(0)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let project_id = ProjectId::parse(row.get::<_, String>(1)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mission_id = row
        .get::<_, Option<String>>(2)?
        .map(MissionId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let task_id = row
        .get::<_, Option<String>>(3)?
        .map(TaskId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let exec_id = row
        .get::<_, Option<String>>(4)?
        .map(SequentialExecId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let staged_files: Vec<String> =
        serde_json::from_str(&row.get::<_, String>(10)?).unwrap_or_default();
    Ok(GitCommitRecord {
        commit_record_id,
        project_id,
        mission_id,
        task_id,
        exec_id,
        approval_id: row.get(5)?,
        branch_name: row.get(6)?,
        base_head_sha: row.get(7)?,
        commit_sha: row.get(8)?,
        commit_message: row.get(9)?,
        staged_files,
        staged_diff_digest: row.get(11)?,
        created_by: row.get(12)?,
        created_at: row.get(13)?,
    })
}

fn map_async_job_row(row: &Row<'_>) -> rusqlite::Result<AsyncJobRecord> {
    let job_id = AsyncJobId::parse(row.get::<_, String>(0)?)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let project_id = row
        .get::<_, Option<String>>(1)?
        .map(ProjectId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mission_id = row
        .get::<_, Option<String>>(2)?
        .map(MissionId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let task_id = row
        .get::<_, Option<String>>(3)?
        .map(TaskId::parse)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let status =
        AsyncJobStatus::parse_str(&row.get::<_, String>(5)?).unwrap_or(AsyncJobStatus::Interrupted);
    Ok(AsyncJobRecord {
        job_id,
        project_id,
        mission_id,
        task_id,
        operation: row.get(4)?,
        status,
        actor: row.get(6)?,
        correlation_id: row.get(7)?,
        idempotency_key: row.get(8)?,
        payload_json: row.get(9)?,
        result_json: row.get(10)?,
        output_tail: row.get(11)?,
        error_code: row.get(12)?,
        error_message: row.get(13)?,
        created_at: row.get(14)?,
        started_at: row.get(15)?,
        finished_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}
