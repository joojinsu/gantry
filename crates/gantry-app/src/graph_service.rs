use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::thread;
use std::time::Instant;

use chrono::Duration;
use gantry_domain::{
    ApprovalRequestId, ApprovalRequestStatus, CheckpointId, DiagnosticSeverity, GraphRunId,
    GraphRunStatus, HarnessDiagnostic, NodeExecutionId, NodeExecutionStatus, ProjectId,
    ProjectStatus, SideEffectClass, ToolInvocationId, UtcTimestamp, ValidationFileInput,
    ValidationReportId, ValidationScope, ValidationStatus, ValidatorRequest,
};
use gantry_graph::{
    check_budget_exceeded, compile_graph_json, compute_scope_schedule, eval_condition_str,
    mask_secret_ref, redact_inline_secret_patterns, redact_sensitive_json, sha256_prefixed,
    validate_secret_ref, validate_value_against_schema, AgentMessage, AgentProviderProfile,
    AgentRequest, CheckpointPayload, CompileCatalog, EvalContext, GraphBudget, GraphDefinition,
    GraphEdgeSpec, GraphNodeSpec, GraphNodeType, GraphRunUsage, NodeConfig, ProviderAvailability,
    ToolAvailability, ToolDefinition, ToolInvocationRequest, GRAPH_COMPILER_VERSION,
    MAX_IO_PAYLOAD_BYTES, MAX_NODE_TIMEOUT_MS_CEILING, MAX_TOOL_RESPONSE_BYTES,
};
use gantry_harness::normalize_project_relative_path;
use serde_json::{json, Value};

use crate::commands::RequestContext;
use crate::error::{AppError, AppResult};
use crate::graph_dto::{
    EventPollResult, GraphDefinitionDetail, GraphDefinitionSummary, GraphRecoveryCandidate,
    GraphRecoveryInspection, GraphRunDetail, GraphRunSummary, GraphValidationResult,
    ProviderProfileRecord, ProviderValidationResult, RegisterProviderProfileInput,
    RegisterToolInput, ResumeGraphRunInput, SetToolAvailabilityInput, StartGraphRunInput,
    ToolRecord, ToolValidationResult, ValidateGraphInput,
};
use crate::ports::{
    GraphFaultHook, GraphFaultPoint, IdempotencyCheckOutcome, NewCheckpointRow, NewGraphRunRow,
    NewNodeApprovalRequestRow, NewNodeExecutionRow, NewRunValidationReportRow,
    NewToolInvocationRow, NoopGraphFaultHook,
};
use crate::service::PlatformApp;

const GRAPH_LOCK_TTL_SECONDS: i64 = 120;
const IDEMPOTENCY_TTL_HOURS: i64 = 24;

impl PlatformApp {
    /// Seeds built-in safe Tool definitions and offline Mock Provider profiles idempotently.
    /// Does not overwrite existing user modifications or availability toggles.
    pub fn seed_builtin_catalog(
        &self,
        tools: &[ToolDefinition],
        providers: &[AgentProviderProfile],
    ) -> AppResult<()> {
        let now = UtcTimestamp::now().to_rfc3339_utc();
        for tool in tools {
            match self.storage.upsert_tool_definition(tool, false, &now) {
                Ok(_) => {}
                Err(AppError::Conflict { ref kind, .. }) if kind == "DUPLICATE_TOOL_VERSION" => {}
                Err(err) => return Err(err),
            }
        }
        for provider in providers {
            match self.storage.upsert_provider_profile(provider, false, &now) {
                Ok(_) => {}
                Err(AppError::Conflict { ref kind, .. })
                    if kind == "DUPLICATE_PROVIDER_PROFILE" => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    // ========================================================================
    // Graph Definition Discovery, Inspection & Static Compilation
    // ========================================================================

    pub(crate) fn list_graph_definitions_impl(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
    ) -> AppResult<Vec<GraphDefinitionSummary>> {
        let project = self.require_project(project_id)?;
        let catalog = self.build_compile_catalog(Some(project_id), true)?;
        let files = self.fs.scan_harness_files(&project.root_path)?;

        let mut summaries = Vec::new();
        for f in files {
            let norm = match normalize_project_relative_path(&f.relative_path) {
                Ok(n) => n,
                Err(_) => continue,
            };
            if !norm.starts_with(".gantry/graphs/") || !norm.ends_with(".json") {
                continue;
            }
            let compiled = compile_graph_json(&f.bytes, Some(&norm), &catalog);
            summaries.push(GraphDefinitionSummary {
                project_id: project_id.clone(),
                relative_path: norm,
                graph_id: compiled.definition.as_ref().map(|d| d.graph_id.clone()),
                name: compiled.definition.as_ref().map(|d| d.name.clone()),
                version: compiled.definition.as_ref().map(|d| d.version.clone()),
                definition_digest: compiled.plan.as_ref().map(|p| p.definition_digest.clone()),
                status: compiled.status,
                node_count: compiled
                    .plan
                    .as_ref()
                    .map(|p| p.total_node_count)
                    .or_else(|| compiled.definition.as_ref().map(|d| d.nodes.len()))
                    .unwrap_or(0),
                edge_count: compiled
                    .plan
                    .as_ref()
                    .map(|p| p.total_edge_count)
                    .or_else(|| compiled.definition.as_ref().map(|d| d.edges.len()))
                    .unwrap_or(0),
                diagnostics_count: compiled.diagnostics.len(),
            });
        }
        summaries.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(summaries)
    }

    pub(crate) fn get_graph_definition_impl(
        &self,
        _ctx: &RequestContext,
        project_id: &ProjectId,
        relative_path: &str,
    ) -> AppResult<GraphDefinitionDetail> {
        let project = self.require_project(project_id)?;
        let norm = validate_graph_relative_path(relative_path)?;
        let bytes = self
            .fs
            .read_project_file(&project.root_path, &norm)?
            .ok_or_else(|| AppError::NotFound {
                entity: "GraphDefinition".to_string(),
                id: norm.clone(),
            })?;
        let raw_json =
            String::from_utf8(bytes.clone()).map_err(|e| AppError::ValidationFailed {
                message: format!("graph file '{norm}' is not valid UTF-8: {e}"),
                diagnostics: vec![],
            })?;
        let catalog = self.build_compile_catalog(Some(project_id), true)?;
        let compiled = compile_graph_json(&bytes, Some(&norm), &catalog);

        Ok(GraphDefinitionDetail {
            project_id: project_id.clone(),
            relative_path: norm,
            raw_json,
            status: compiled.status,
            diagnostics: compiled.diagnostics,
            definition: compiled.definition,
            plan: compiled.plan,
        })
    }

    pub(crate) fn validate_graph_definition_impl(
        &self,
        ctx: &RequestContext,
        req: ValidateGraphInput,
    ) -> AppResult<GraphValidationResult> {
        let project = self.require_project(&req.project_id)?;
        let (raw_bytes, source_path) = match (&req.raw_json, &req.relative_path) {
            (Some(raw), path_opt) => {
                let norm = match path_opt {
                    Some(p) => Some(validate_graph_relative_path(p)?),
                    None => None,
                };
                (raw.as_bytes().to_vec(), norm)
            }
            (None, Some(rel)) => {
                let norm = validate_graph_relative_path(rel)?;
                let bytes = self
                    .fs
                    .read_project_file(&project.root_path, &norm)?
                    .ok_or_else(|| AppError::NotFound {
                        entity: "GraphDefinition".to_string(),
                        id: norm.clone(),
                    })?;
                (bytes, Some(norm))
            }
            (None, None) => {
                return Err(AppError::ValidationFailed {
                    message: "either relative_path or raw_json must be provided".to_string(),
                    diagnostics: vec![],
                });
            }
        };

        let catalog = self.build_compile_catalog(Some(&req.project_id), req.enforce_catalog)?;
        let compiled = compile_graph_json(&raw_bytes, source_path.as_deref(), &catalog);

        self.record_audit(
            ctx,
            Some(&req.project_id),
            "graph.validate",
            source_path.as_deref().unwrap_or("inline_graph"),
            if compiled.status == ValidationStatus::Fail {
                "DENY"
            } else {
                "ALLOW"
            },
            compiled.status.as_str(),
            compiled
                .plan
                .as_ref()
                .map(|p| p.definition_digest.as_str())
                .unwrap_or("compile_failed"),
        );

        Ok(GraphValidationResult {
            project_id: req.project_id,
            source_path,
            status: compiled.status,
            diagnostics: compiled.diagnostics,
            plan: compiled.plan,
        })
    }

    // ========================================================================
    // Graph Execution Runtime: Start, Cancel, Resume, Inspect & Recover
    // ========================================================================

    pub(crate) fn start_graph_run_impl(
        &self,
        ctx: &RequestContext,
        req: StartGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        self.start_graph_run_with_fault_hook(ctx, req, &NoopGraphFaultHook)
    }

    /// Executes `start_graph_run` with an injectable fault hook for deterministic
    /// crash/recovery testing across durable boundaries (§7.3).
    pub fn start_graph_run_with_fault_hook(
        &self,
        ctx: &RequestContext,
        req: StartGraphRunInput,
        fault_hook: &dyn GraphFaultHook,
    ) -> AppResult<GraphRunDetail> {
        let project = self.require_project(&req.project_id)?;
        if project.status != ProjectStatus::Active {
            return Err(AppError::PolicyViolation {
                rule: "PROJECT_ARCHIVED".to_string(),
                message: format!(
                    "cannot run graph on archived project {}",
                    project.project_id
                ),
            });
        }

        // Idempotency key enforcement for duplicate start_graph_run requests.
        let idemp_key = ctx.idempotency_key.clone();
        if let Some(ref key) = idemp_key {
            let now = UtcTimestamp::now();
            let now_str = now.to_rfc3339_utc();
            let exp_str = UtcTimestamp::from_datetime(
                now.as_datetime() + Duration::hours(IDEMPOTENCY_TTL_HOURS),
            )
            .to_rfc3339_utc();
            let req_hash =
                sha256_prefixed(serde_json::to_string(&req).unwrap_or_default().as_bytes());
            match self.storage.check_or_begin_idempotency(
                key,
                "start_graph_run",
                &req_hash,
                &now_str,
                &exp_str,
            )? {
                IdempotencyCheckOutcome::Acquired => {}
                IdempotencyCheckOutcome::AlreadyCompleted { response_json } => {
                    if let Some(json_str) = response_json {
                        if let Ok(run_id_val) = serde_json::from_str::<String>(&json_str) {
                            let existing_id = GraphRunId::parse(run_id_val)?;
                            return self.get_graph_run_impl(ctx, &existing_id);
                        }
                    }
                    return Err(AppError::Conflict {
                        kind: "IDEMPOTENCY_REPLAY_UNAVAILABLE".to_string(),
                        message: format!("idempotency key '{key}' completed without stored run_id"),
                    });
                }
                IdempotencyCheckOutcome::InProgress => {
                    return Err(AppError::Conflict {
                        kind: "IDEMPOTENCY_IN_PROGRESS".to_string(),
                        message: format!(
                            "request with idempotency_key '{key}' is already in progress"
                        ),
                    });
                }
            }
        }

        let result = self.start_graph_run_inner(ctx, &project.root_path, req, fault_hook);

        if let Some(ref key) = idemp_key {
            match &result {
                Ok(detail) => {
                    let stored = serde_json::to_string(&detail.run.run_id.as_str()).ok();
                    let _ = self
                        .storage
                        .complete_idempotency(key, "Completed", stored.as_deref());
                }
                Err(_) => {
                    let _ = self.storage.complete_idempotency(key, "Failed", None);
                }
            }
        }

        result
    }

    fn start_graph_run_inner(
        &self,
        ctx: &RequestContext,
        project_root: &str,
        req: StartGraphRunInput,
        fault_hook: &dyn GraphFaultHook,
    ) -> AppResult<GraphRunDetail> {
        let (raw_bytes, source_path) = match (&req.raw_json, &req.relative_path) {
            (Some(raw), path_opt) => {
                let norm = match path_opt {
                    Some(p) => Some(validate_graph_relative_path(p)?),
                    None => None,
                };
                (raw.as_bytes().to_vec(), norm)
            }
            (None, Some(rel)) => {
                let norm = validate_graph_relative_path(rel)?;
                let bytes = self
                    .fs
                    .read_project_file(project_root, &norm)?
                    .ok_or_else(|| AppError::NotFound {
                        entity: "GraphDefinition".to_string(),
                        id: norm.clone(),
                    })?;
                (bytes, Some(norm))
            }
            (None, None) => {
                return Err(AppError::ValidationFailed {
                    message: "either relative_path or raw_json must be provided".to_string(),
                    diagnostics: vec![],
                });
            }
        };

        let catalog = self.build_compile_catalog(Some(&req.project_id), true)?;
        let compiled = compile_graph_json(&raw_bytes, source_path.as_deref(), &catalog);
        if compiled.status == ValidationStatus::Fail {
            return Err(AppError::ValidationFailed {
                message: "graph definition failed static compilation".to_string(),
                diagnostics: compiled.diagnostics,
            });
        }
        let definition = compiled
            .definition
            .ok_or_else(|| AppError::ValidationFailed {
                message: "compiled graph missing definition".to_string(),
                diagnostics: vec![],
            })?;
        let plan = compiled.plan.ok_or_else(|| AppError::ValidationFailed {
            message: "compiled graph missing compiled plan".to_string(),
            diagnostics: vec![],
        })?;

        // Validate run inputs against declared input ports and byte ceiling.
        let inputs_val = if req.inputs.is_null() {
            json!({})
        } else {
            req.inputs
        };
        validate_run_inputs(&definition, &inputs_val)?;
        let inputs_json = serde_json::to_string(&inputs_val).unwrap_or_else(|_| "{}".to_string());
        let inputs_digest = sha256_prefixed(inputs_json.as_bytes());
        let budget_json =
            serde_json::to_string(&definition.budget).unwrap_or_else(|_| "{}".to_string());
        let pinned_tools_json =
            serde_json::to_string(&plan.pinned_tool_refs).unwrap_or_else(|_| "[]".to_string());
        let pinned_providers_json =
            serde_json::to_string(&plan.pinned_provider_refs).unwrap_or_else(|_| "[]".to_string());

        let run_id = GraphRunId::new();
        let now_str = UtcTimestamp::now().to_rfc3339_utc();

        self.storage.insert_graph_run(&NewGraphRunRow {
            run_id: run_id.clone(),
            project_id: req.project_id.clone(),
            task_id: req.task_id.clone(),
            graph_id: plan.graph_id.clone(),
            graph_version: plan.graph_version.clone(),
            definition_digest: plan.definition_digest.clone(),
            source_path: source_path.clone(),
            compiler_version: plan.compiler_version.clone(),
            compiled_plan_hash: plan.compiled_plan_hash.clone(),
            definition_json: plan.canonical_json.clone(),
            pinned_tools_json,
            pinned_providers_json,
            inputs_json,
            inputs_digest: inputs_digest.clone(),
            budget_json,
            correlation_id: ctx.correlation_id.to_string(),
            now_utc: now_str.clone(),
        })?;

        let j_created = self.storage.append_graph_journal(
            &run_id,
            "RunCreated",
            &json!({
                "graph_id": plan.graph_id,
                "graph_version": plan.graph_version,
                "definition_digest": plan.definition_digest,
                "compiled_plan_hash": plan.compiled_plan_hash,
                "inputs_digest": inputs_digest,
            })
            .to_string(),
            &now_str,
        )?;

        self.storage.update_graph_run_state(
            &run_id,
            GraphRunStatus::Queued,
            j_created.journal_seq,
            &GraphRunUsage::default(),
            None,
            None,
            None,
            None,
            &now_str,
        )?;

        self.record_audit(
            ctx,
            Some(&req.project_id),
            "graph.run.start",
            run_id.as_str(),
            "ALLOW",
            "Queued",
            &plan.definition_digest,
        );
        self.emit_event(
            ctx,
            Some(&req.project_id),
            "Graph",
            "GraphRunStarted",
            run_id.as_str(),
            &json!({
                "run_id": run_id,
                "graph_id": plan.graph_id,
                "graph_version": plan.graph_version,
                "definition_digest": plan.definition_digest,
            }),
        );

        let initial_cp = CheckpointPayload::new(run_id.as_str());
        self.drive_graph_run(
            ctx,
            &run_id,
            &req.project_id,
            &definition,
            &inputs_val,
            &req.granted_permissions,
            initial_cp,
            fault_hook,
        )?;

        self.get_graph_run_impl(ctx, &run_id)
    }

    pub(crate) fn get_graph_run_impl(
        &self,
        _ctx: &RequestContext,
        run_id: &GraphRunId,
    ) -> AppResult<GraphRunDetail> {
        let snap = self
            .storage
            .get_graph_run_snapshot(run_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "GraphRun".to_string(),
                id: run_id.to_string(),
            })?;
        let definition: GraphDefinition =
            serde_json::from_str(&snap.definition_json).map_err(|e| AppError::Storage {
                operation: "decode_pinned_graph_definition".to_string(),
                message: e.to_string(),
            })?;
        let pinned_tools: Vec<String> =
            serde_json::from_str(&snap.pinned_tools_json).unwrap_or_default();
        let pinned_providers: Vec<String> =
            serde_json::from_str(&snap.pinned_providers_json).unwrap_or_default();
        let inputs: Value = serde_json::from_str(&snap.inputs_json).unwrap_or_else(|_| json!({}));
        let budget: GraphBudget = serde_json::from_str(&snap.budget_json).unwrap_or_default();
        let node_executions = self.storage.list_node_executions(run_id)?;
        let tool_invocations = self.storage.list_tool_invocations(run_id)?;
        let checkpoints = self.storage.list_checkpoints(run_id)?;
        let approvals = self.storage.list_approvals_for_run(run_id)?;
        let journal = self.storage.list_graph_journal(run_id)?;

        Ok(GraphRunDetail {
            run: snap.summary,
            source_path: snap.source_path,
            pinned_tools,
            pinned_providers,
            inputs,
            inputs_digest: snap.inputs_digest,
            budget,
            definition,
            node_executions,
            tool_invocations,
            checkpoints,
            approvals,
            journal,
        })
    }

    pub(crate) fn list_graph_runs_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<GraphRunSummary>> {
        self.storage.list_graph_runs(project_id)
    }

    pub(crate) fn cancel_graph_run_impl(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
    ) -> AppResult<GraphRunDetail> {
        let snap = self
            .storage
            .get_graph_run_snapshot(run_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "GraphRun".to_string(),
                id: run_id.to_string(),
            })?;

        // Idempotent cancellation when already cancelled.
        if snap.summary.status == GraphRunStatus::Cancelled {
            return self.get_graph_run_impl(ctx, run_id);
        }
        if snap.summary.status.is_terminal() {
            return Err(AppError::Conflict {
                kind: "RUN_ALREADY_TERMINAL".to_string(),
                message: format!(
                    "graph run {run_id} is already in terminal state {:?}",
                    snap.summary.status
                ),
            });
        }

        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let next = if snap.summary.status == GraphRunStatus::Running {
            let _ = snap
                .summary
                .status
                .transition_to(GraphRunStatus::Cancelling)?;
            self.storage.update_graph_run_state(
                run_id,
                GraphRunStatus::Cancelling,
                snap.summary.current_seq,
                &snap.summary.usage,
                None,
                None,
                snap.summary.intervention_reason.as_deref(),
                None,
                &now_str,
            )?;
            GraphRunStatus::Cancelling.transition_to(GraphRunStatus::Cancelled)?
        } else {
            snap.summary
                .status
                .transition_to(GraphRunStatus::Cancelled)?
        };

        let j = self.storage.append_graph_journal(
            run_id,
            "RunCancelled",
            &json!({ "actor": Self::actor_label(&ctx.actor) }).to_string(),
            &now_str,
        )?;
        self.storage.update_graph_run_state(
            run_id,
            next,
            j.journal_seq,
            &snap.summary.usage,
            Some("Cancelled"),
            Some("Run cancelled cooperatively by operator"),
            snap.summary.intervention_reason.as_deref(),
            None,
            &now_str,
        )?;

        self.record_audit(
            ctx,
            Some(&snap.summary.project_id),
            "graph.run.cancel",
            run_id.as_str(),
            "ALLOW",
            "Cancelled",
            &snap.summary.definition_digest,
        );
        self.emit_event(
            ctx,
            Some(&snap.summary.project_id),
            "Graph",
            "GraphRunFinished",
            run_id.as_str(),
            &json!({ "run_id": run_id, "status": "Cancelled" }),
        );

        self.get_graph_run_impl(ctx, run_id)
    }

    pub(crate) fn resume_graph_run_impl(
        &self,
        ctx: &RequestContext,
        req: ResumeGraphRunInput,
    ) -> AppResult<GraphRunDetail> {
        let snap = self
            .storage
            .get_graph_run_snapshot(&req.run_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "GraphRun".to_string(),
                id: req.run_id.to_string(),
            })?;

        if snap.summary.status.is_terminal() {
            return self.get_graph_run_impl(ctx, &req.run_id);
        }

        let definition: GraphDefinition =
            serde_json::from_str(&snap.definition_json).map_err(|e| AppError::Storage {
                operation: "decode_pinned_graph_definition".to_string(),
                message: e.to_string(),
            })?;
        let inputs: Value = serde_json::from_str(&snap.inputs_json).unwrap_or_else(|_| json!({}));

        let mut cp = self.load_latest_verified_checkpoint(&req.run_id)?;
        let now_str = UtcTimestamp::now().to_rfc3339_utc();

        match snap.summary.status {
            GraphRunStatus::WaitingApproval => {
                let approvals = self.storage.list_approvals_for_run(&req.run_id)?;
                let pending_node_id =
                    cp.pending_approval_node
                        .clone()
                        .ok_or_else(|| AppError::Conflict {
                            kind: "MISSING_APPROVAL_CHECKPOINT".to_string(),
                            message: format!(
                                "run {} has no pending approval node in checkpoint",
                                req.run_id
                            ),
                        })?;
                let latest = approvals.first().ok_or_else(|| AppError::ApprovalError {
                    message: format!("no approval request found for run {}", req.run_id),
                })?;
                if latest.status != ApprovalRequestStatus::Approved {
                    return Err(AppError::ApprovalError {
                        message: format!(
                            "approval {} is in state {:?}; explicit GrantApproval is required before resuming",
                            latest.approval_id, latest.status
                        ),
                    });
                }

                // Mark approval gate node as Succeeded now that GrantApproval is verified.
                if let Some(ref node_exec_id) = latest.node_exec_id {
                    let out_val = json!({
                        "approved": true,
                        "approval_id": latest.approval_id,
                        "bound_hash": latest.bound_hash,
                    });
                    let out_str = out_val.to_string();
                    let out_digest = sha256_prefixed(out_str.as_bytes());
                    self.storage.update_node_execution(
                        node_exec_id,
                        NodeExecutionStatus::Succeeded,
                        Some(&out_digest),
                        Some(&out_str),
                        Some(0),
                        None,
                        None,
                        None,
                        Some(&now_str),
                        &now_str,
                    )?;
                    cp.node_statuses
                        .insert(pending_node_id.clone(), NodeExecutionStatus::Succeeded);
                    cp.node_outputs.insert(pending_node_id, out_val);
                    cp.pending_approval_node = None;
                }
            }
            GraphRunStatus::NeedsIntervention => {
                let resolution = req
                    .intervention_resolution
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("");
                if resolution.is_empty() {
                    return Err(AppError::ApprovalError {
                        message: format!(
                            "run {} is in NeedsIntervention; explicit intervention_resolution is required to resume",
                            req.run_id
                        ),
                    });
                }
                self.storage.append_graph_journal(
                    &req.run_id,
                    "InterventionResolved",
                    &json!({ "resolution": resolution, "actor": Self::actor_label(&ctx.actor) })
                        .to_string(),
                    &now_str,
                )?;
                self.record_audit(
                    ctx,
                    Some(&snap.summary.project_id),
                    "graph.run.intervention_resolved",
                    req.run_id.as_str(),
                    "ALLOW",
                    "Resuming",
                    resolution,
                );
            }
            GraphRunStatus::Recovering | GraphRunStatus::Queued => {}
            other => {
                return Err(AppError::Conflict {
                    kind: "RUN_NOT_RESUMABLE".to_string(),
                    message: format!("run {} in state {:?} cannot be resumed directly; run recovery first if stale", req.run_id, other),
                });
            }
        }

        self.drive_graph_run(
            ctx,
            &req.run_id,
            &snap.summary.project_id,
            &definition,
            &inputs,
            &req.granted_permissions,
            cp,
            &NoopGraphFaultHook,
        )?;

        self.get_graph_run_impl(ctx, &req.run_id)
    }

    pub(crate) fn inspect_graph_recovery_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<GraphRecoveryInspection> {
        let runs = self.storage.list_recovery_graph_runs(project_id)?;
        let now = UtcTimestamp::now();
        let mut candidates = Vec::new();

        for run in runs {
            let lock_key = format!("run:{}", run.run_id);
            let lock_active = self
                .storage
                .get_execution_lock_info(&lock_key)?
                .map(|info| {
                    UtcTimestamp::parse_rfc3339(&info.expires_at)
                        .map(|exp| exp > now)
                        .unwrap_or(false)
                })
                .unwrap_or(false);

            let (classification, reason) = if run.status == GraphRunStatus::NeedsIntervention {
                (
                    "NeedsIntervention".to_string(),
                    run.intervention_reason
                        .clone()
                        .unwrap_or_else(|| "operator intervention required".to_string()),
                )
            } else if lock_active && run.status == GraphRunStatus::Running {
                (
                    "ActiveLockHealthy".to_string(),
                    "run has a non-expired execution lease".to_string(),
                )
            } else {
                let journal = self.storage.list_graph_journal(&run.run_id)?;
                classify_in_flight_journal(&journal)
            };

            candidates.push(GraphRecoveryCandidate {
                run_id: run.run_id,
                project_id: run.project_id,
                graph_id: run.graph_id,
                status: run.status,
                classification,
                reason,
                last_journal_seq: run.current_seq,
            });
        }

        Ok(GraphRecoveryInspection { candidates })
    }

    pub(crate) fn recover_graph_run_impl(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        granted_permissions: &[String],
    ) -> AppResult<GraphRunDetail> {
        let snap = self
            .storage
            .get_graph_run_snapshot(run_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "GraphRun".to_string(),
                id: run_id.to_string(),
            })?;

        if snap.summary.status.is_terminal() {
            return self.get_graph_run_impl(ctx, run_id);
        }
        if snap.summary.status == GraphRunStatus::NeedsIntervention {
            return self.get_graph_run_impl(ctx, run_id);
        }

        let lock_key = format!("run:{run_id}");
        let recovery_owner = format!("recovery:{}:{}", ctx.client_id, ctx.correlation_id);
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let fencing_token = self.storage.acquire_execution_lock(
            &lock_key,
            Some(&snap.summary.project_id),
            &recovery_owner,
            GRAPH_LOCK_TTL_SECONDS,
            &now_str,
        )?;

        let guard_release = || {
            let _ = self
                .storage
                .release_execution_lock(&lock_key, &recovery_owner);
        };

        // Transition Running/Interrupted -> Recovering explicitly.
        if snap.summary.status == GraphRunStatus::Running {
            let _ = snap
                .summary
                .status
                .transition_to(GraphRunStatus::Interrupted)?;
            self.storage.update_graph_run_state(
                run_id,
                GraphRunStatus::Interrupted,
                snap.summary.current_seq,
                &snap.summary.usage,
                None,
                None,
                None,
                Some(fencing_token),
                &now_str,
            )?;
        }

        let j_rec = self.storage.append_graph_journal(
            run_id,
            "RecoveryStarted",
            &json!({ "fencing_token": fencing_token }).to_string(),
            &now_str,
        )?;
        self.storage.update_graph_run_state(
            run_id,
            GraphRunStatus::Recovering,
            j_rec.journal_seq,
            &snap.summary.usage,
            None,
            None,
            None,
            Some(fencing_token),
            &now_str,
        )?;

        let journal = self.storage.list_graph_journal(run_id)?;
        let (classification, reason) = classify_in_flight_journal(&journal);

        if classification == "NeedsIntervention" {
            let j_int = self.storage.append_graph_journal(
                run_id,
                "NeedsIntervention",
                &json!({ "reason": reason, "fencing_token": fencing_token }).to_string(),
                &now_str,
            )?;
            self.storage.update_graph_run_state(
                run_id,
                GraphRunStatus::NeedsIntervention,
                j_int.journal_seq,
                &snap.summary.usage,
                Some("NEEDS_INTERVENTION"),
                Some(&reason),
                Some(&reason),
                Some(fencing_token),
                &now_str,
            )?;
            self.record_audit(
                ctx,
                Some(&snap.summary.project_id),
                "graph.recovery.needs_intervention",
                run_id.as_str(),
                "ESCALATED",
                "NeedsIntervention",
                &reason,
            );
            self.emit_event(
                ctx,
                Some(&snap.summary.project_id),
                "Graph",
                "RecoveryRequiredDetected",
                run_id.as_str(),
                &json!({ "run_id": run_id, "reason": reason }),
            );
            guard_release();
            return self.get_graph_run_impl(ctx, run_id);
        }

        // Safe-to-resume or safe-to-replay idempotent step: load last verified checkpoint.
        let cp = self.load_latest_verified_checkpoint(run_id)?;
        guard_release();

        self.record_audit(
            ctx,
            Some(&snap.summary.project_id),
            "graph.recovery.resume",
            run_id.as_str(),
            "ALLOW",
            &classification,
            &reason,
        );

        let definition: GraphDefinition =
            serde_json::from_str(&snap.definition_json).map_err(|e| AppError::Storage {
                operation: "decode_pinned_graph_definition".to_string(),
                message: e.to_string(),
            })?;
        let inputs: Value = serde_json::from_str(&snap.inputs_json).unwrap_or_else(|_| json!({}));

        self.drive_graph_run(
            ctx,
            run_id,
            &snap.summary.project_id,
            &definition,
            &inputs,
            granted_permissions,
            cp,
            &NoopGraphFaultHook,
        )?;

        self.get_graph_run_impl(ctx, run_id)
    }

    // ========================================================================
    // Core Graph Scheduler & Node Execution Driver
    // ========================================================================

    #[allow(clippy::too_many_arguments)]
    fn drive_graph_run(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        project_id: &ProjectId,
        definition: &GraphDefinition,
        inputs: &Value,
        granted_permissions: &[String],
        mut cp: CheckpointPayload,
        fault_hook: &dyn GraphFaultHook,
    ) -> AppResult<()> {
        let lock_key = format!("run:{run_id}");
        let owner_id = format!("worker:{}:{}", ctx.client_id, ctx.correlation_id);
        let start_ts = UtcTimestamp::now().to_rfc3339_utc();
        let fencing_token = self.storage.acquire_execution_lock(
            &lock_key,
            Some(project_id),
            &owner_id,
            GRAPH_LOCK_TTL_SECONDS,
            &start_ts,
        )?;

        let run_timer = Instant::now();
        let run_result = (|| -> AppResult<()> {
            self.storage.update_graph_run_state(
                run_id,
                GraphRunStatus::Running,
                cp.journal_seq,
                &cp.usage,
                None,
                None,
                None,
                Some(fencing_token),
                &start_ts,
            )?;

            let outcome = self.execute_scope(
                ctx,
                run_id,
                project_id,
                definition,
                &definition.nodes,
                &definition.edges,
                "",
                inputs,
                granted_permissions,
                &mut cp,
                &lock_key,
                &owner_id,
                fencing_token,
                &run_timer,
                fault_hook,
            )?;

            let finish_ts = UtcTimestamp::now().to_rfc3339_utc();
            cp.usage.elapsed_ms = cp
                .usage
                .elapsed_ms
                .saturating_add(run_timer.elapsed().as_millis() as u64);

            self.storage
                .verify_execution_lock_fencing(&lock_key, &owner_id, fencing_token)?;

            match outcome {
                ScopeOutcome::Succeeded => {
                    let j = self.storage.append_graph_journal(
                        run_id,
                        "RunSucceeded",
                        &json!({ "usage": &cp.usage }).to_string(),
                        &finish_ts,
                    )?;
                    cp.journal_seq = j.journal_seq;
                    self.save_checkpoint(ctx, project_id, run_id, &cp)?;
                    self.storage.update_graph_run_state(
                        run_id,
                        GraphRunStatus::Succeeded,
                        j.journal_seq,
                        &cp.usage,
                        None,
                        None,
                        None,
                        Some(fencing_token),
                        &finish_ts,
                    )?;
                    self.emit_event(
                        ctx,
                        Some(project_id),
                        "Graph",
                        "GraphRunFinished",
                        run_id.as_str(),
                        &json!({ "run_id": run_id, "status": "Succeeded" }),
                    );
                }
                ScopeOutcome::WaitingApproval => {
                    self.save_checkpoint(ctx, project_id, run_id, &cp)?;
                    self.storage.update_graph_run_state(
                        run_id,
                        GraphRunStatus::WaitingApproval,
                        cp.journal_seq,
                        &cp.usage,
                        None,
                        None,
                        None,
                        Some(fencing_token),
                        &finish_ts,
                    )?;
                }
                ScopeOutcome::Failed { code, message } => {
                    let j = self.storage.append_graph_journal(
                        run_id,
                        "RunFailed",
                        &json!({ "error_code": &code, "message": &message }).to_string(),
                        &finish_ts,
                    )?;
                    cp.journal_seq = j.journal_seq;
                    self.save_checkpoint(ctx, project_id, run_id, &cp)?;
                    self.storage.update_graph_run_state(
                        run_id,
                        GraphRunStatus::Failed,
                        j.journal_seq,
                        &cp.usage,
                        Some(&code),
                        Some(&message),
                        None,
                        Some(fencing_token),
                        &finish_ts,
                    )?;
                    self.emit_event(
                        ctx,
                        Some(project_id),
                        "Graph",
                        "GraphRunFinished",
                        run_id.as_str(),
                        &json!({ "run_id": run_id, "status": "Failed", "error_code": code }),
                    );
                }
            }
            Ok(())
        })();

        // Only release lock on normal exit; if a simulated fault hook injected a crash error,
        // keep or release according to test realism (we release only when NOT simulated crash so
        // stale/crashed state stays observable — actually releasing lock or using expired lease
        // both work cleanly; releasing lock ensures recovery can immediately acquire a higher fencing token!).
        let _ = self.storage.release_execution_lock(&lock_key, &owner_id);
        run_result
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_scope(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        project_id: &ProjectId,
        definition: &GraphDefinition,
        nodes: &[GraphNodeSpec],
        edges: &[GraphEdgeSpec],
        loop_path: &str,
        inputs: &Value,
        granted_permissions: &[String],
        cp: &mut CheckpointPayload,
        lock_key: &str,
        owner_id: &str,
        fencing_token: i64,
        run_timer: &Instant,
        fault_hook: &dyn GraphFaultHook,
    ) -> AppResult<ScopeOutcome> {
        let node_by_id: BTreeMap<&str, &GraphNodeSpec> =
            nodes.iter().map(|n| (n.node_id.as_str(), n)).collect();

        loop {
            // Check cooperative cancellation persisted in DB.
            if let Some(snap) = self.storage.get_graph_run_snapshot(run_id)? {
                if matches!(
                    snap.summary.status,
                    GraphRunStatus::Cancelling | GraphRunStatus::Cancelled
                ) {
                    return Ok(ScopeOutcome::Failed {
                        code: "Cancelled".to_string(),
                        message: "run was cancelled".to_string(),
                    });
                }
            }

            // Build scope-local status map from checkpoint.
            let mut scope_statuses: BTreeMap<String, NodeExecutionStatus> = BTreeMap::new();
            for node in nodes {
                let key = scoped_key(loop_path, &node.node_id);
                if let Some(st) = cp.node_statuses.get(&key) {
                    scope_statuses.insert(node.node_id.clone(), *st);
                }
            }

            let decision =
                compute_scope_schedule(nodes, edges, &scope_statuses, &cp.decision_branches);

            // Mark newly skipped nodes cleanly.
            for skip_id in &decision.newly_skipped_nodes {
                let key = scoped_key(loop_path, skip_id);
                cp.node_statuses.insert(key, NodeExecutionStatus::Skipped);
                let node_spec = node_by_id[skip_id.as_str()];
                let now_str = UtcTimestamp::now().to_rfc3339_utc();
                let exec_id = NodeExecutionId::new();
                self.storage.insert_node_execution(&NewNodeExecutionRow {
                    node_exec_id: exec_id,
                    run_id: run_id.clone(),
                    node_id: skip_id.clone(),
                    node_type: node_spec.node_type,
                    loop_path: loop_path.to_string(),
                    attempt: 1,
                    status: NodeExecutionStatus::Skipped,
                    input_json: None,
                    side_effect_class: None,
                    is_idempotent: true,
                    started_at: Some(now_str.clone()),
                    now_utc: now_str,
                })?;
            }

            if let Some((join_id, reason)) = decision.join_failures.first() {
                let key = scoped_key(loop_path, join_id);
                cp.node_statuses.insert(key, NodeExecutionStatus::Failed);
                return Ok(ScopeOutcome::Failed {
                    code: "ParallelJoinFailed".to_string(),
                    message: reason.clone(),
                });
            }

            if decision.ready_nodes.is_empty() {
                // Check if any node in scope failed without an ErrorFallback recovery path.
                let mut unrecovered_failure: Option<String> = None;
                for node in nodes {
                    let key = scoped_key(loop_path, &node.node_id);
                    if cp.node_statuses.get(&key) == Some(&NodeExecutionStatus::Failed) {
                        let has_succeeded_fallback = edges.iter().any(|e| {
                            e.from_node == node.node_id
                                && matches!(e.kind, gantry_graph::EdgeKind::ErrorFallback)
                                && cp.node_statuses.get(&scoped_key(loop_path, &e.to_node))
                                    == Some(&NodeExecutionStatus::Succeeded)
                        });
                        if !has_succeeded_fallback {
                            unrecovered_failure = Some(node.node_id.clone());
                            break;
                        }
                    }
                }
                if let Some(failed_id) = unrecovered_failure {
                    return Ok(ScopeOutcome::Failed {
                        code: "NodeExecutionFailed".to_string(),
                        message: format!("node '{failed_id}' failed with no recovery fallback"),
                    });
                }
                return Ok(ScopeOutcome::Succeeded);
            }

            // Bounded parallel execution when multiple independent nodes are ready!
            let max_par = definition.budget.max_parallelism.max(1) as usize;
            let batch: Vec<String> = decision.ready_nodes.into_iter().take(max_par).collect();
            let batch_parallel = batch.len() as u32;
            cp.usage.peak_parallelism = cp.usage.peak_parallelism.max(batch_parallel);

            // Check budget before starting batch (REV-09: hard budget -> Failed BudgetExceeded).
            cp.usage.elapsed_ms = run_timer.elapsed().as_millis() as u64;
            if let Some(b_err) = check_budget_exceeded(&definition.budget, &cp.usage) {
                return Ok(ScopeOutcome::Failed {
                    code: b_err.code,
                    message: b_err.message,
                });
            }

            // Can we execute this batch concurrently?
            // Only execute concurrently when batch.len() > 1 and none of them are BoundedLoop/ApprovalGate
            // (so loop state & approval pausing stay strictly deterministic).
            let can_parallel = batch.len() > 1
                && batch.iter().all(|id| {
                    !matches!(
                        node_by_id[id.as_str()].node_type,
                        GraphNodeType::BoundedLoopNode | GraphNodeType::ApprovalGateNode
                    )
                });

            if can_parallel {
                let cp_snapshot = cp.clone();
                let results: Mutex<Vec<(String, AppResult<NodeRunResult>)>> =
                    Mutex::new(Vec::new());
                thread::scope(|s| {
                    for node_id in &batch {
                        let node_spec = node_by_id[node_id.as_str()];
                        let nid = node_id.clone();
                        let cp_ro = cp_snapshot.clone();
                        let results_ref = &results;
                        s.spawn(move || {
                            let res = self.execute_single_node(
                                ctx,
                                run_id,
                                project_id,
                                definition,
                                node_spec,
                                loop_path,
                                inputs,
                                granted_permissions,
                                &cp_ro,
                                lock_key,
                                owner_id,
                                fencing_token,
                                fault_hook,
                            );
                            if let Ok(mut guard) = results_ref.lock() {
                                guard.push((nid, res));
                            }
                        });
                    }
                });

                let mut collected = results.into_inner().unwrap_or_default();
                collected.sort_by(|a, b| a.0.cmp(&b.0));

                for (nid, res) in collected {
                    let node_res = res?;
                    apply_node_result(cp, loop_path, &nid, node_res);
                    cp.usage.elapsed_ms = run_timer.elapsed().as_millis() as u64;
                    if let Some(b_err) = check_budget_exceeded(&definition.budget, &cp.usage) {
                        return Ok(ScopeOutcome::Failed {
                            code: b_err.code,
                            message: b_err.message,
                        });
                    }
                }
                self.save_checkpoint(ctx, project_id, run_id, cp)?;
                fault_hook.check(GraphFaultPoint::AfterCheckpoint, &batch[0])?;
            } else {
                let nid = &batch[0];
                let node_spec = node_by_id[nid.as_str()];

                if node_spec.node_type == GraphNodeType::BoundedLoopNode {
                    let loop_out = self.execute_bounded_loop_node(
                        ctx,
                        run_id,
                        project_id,
                        definition,
                        node_spec,
                        loop_path,
                        inputs,
                        granted_permissions,
                        cp,
                        lock_key,
                        owner_id,
                        fencing_token,
                        run_timer,
                        fault_hook,
                    )?;
                    match loop_out {
                        ScopeOutcome::Succeeded => {}
                        other => return Ok(other),
                    }
                } else {
                    let node_res = self.execute_single_node(
                        ctx,
                        run_id,
                        project_id,
                        definition,
                        node_spec,
                        loop_path,
                        inputs,
                        granted_permissions,
                        cp,
                        lock_key,
                        owner_id,
                        fencing_token,
                        fault_hook,
                    )?;
                    let waiting = node_res.status == NodeExecutionStatus::WaitingApproval;
                    let immediate_fatal = node_res.fatal_error.clone();
                    apply_node_result(cp, loop_path, nid, node_res);

                    cp.usage.elapsed_ms = run_timer.elapsed().as_millis() as u64;
                    if let Some(b_err) = check_budget_exceeded(&definition.budget, &cp.usage) {
                        return Ok(ScopeOutcome::Failed {
                            code: b_err.code,
                            message: b_err.message,
                        });
                    }

                    self.save_checkpoint(ctx, project_id, run_id, cp)?;
                    fault_hook.check(GraphFaultPoint::AfterCheckpoint, nid)?;

                    if waiting {
                        return Ok(ScopeOutcome::WaitingApproval);
                    }
                    if let Some((code, msg)) = immediate_fatal {
                        // Only abort immediately if there is no ErrorFallback edge from this node.
                        let has_fallback = edges.iter().any(|e| {
                            e.from_node == *nid
                                && matches!(e.kind, gantry_graph::EdgeKind::ErrorFallback)
                        });
                        if !has_fallback {
                            return Ok(ScopeOutcome::Failed { code, message: msg });
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_bounded_loop_node(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        project_id: &ProjectId,
        definition: &GraphDefinition,
        node: &GraphNodeSpec,
        parent_loop_path: &str,
        inputs: &Value,
        granted_permissions: &[String],
        cp: &mut CheckpointPayload,
        lock_key: &str,
        owner_id: &str,
        fencing_token: i64,
        run_timer: &Instant,
        fault_hook: &dyn GraphFaultHook,
    ) -> AppResult<ScopeOutcome> {
        let NodeConfig::BoundedLoop {
            max_iterations,
            continue_expr,
            loop_timeout_ms,
            token_budget,
            body_nodes,
            body_edges,
        } = &node.config
        else {
            return Err(AppError::Configuration {
                message: format!("node '{}' is not a BoundedLoopNode", node.node_id),
            });
        };

        let loop_key = scoped_key(parent_loop_path, &node.node_id);
        let loop_start = Instant::now();
        let tokens_at_start = cp.usage.total_tokens;
        let already_completed = cp.loop_iterations.get(&loop_key).copied().unwrap_or(0);

        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let loop_exec_id = NodeExecutionId::new();
        let existing_attempts = self
            .storage
            .list_node_executions(run_id)?
            .iter()
            .filter(|e| e.node_id == node.node_id && e.loop_path == parent_loop_path)
            .count() as u32;
        self.storage.insert_node_execution(&NewNodeExecutionRow {
            node_exec_id: loop_exec_id.clone(),
            run_id: run_id.clone(),
            node_id: node.node_id.clone(),
            node_type: GraphNodeType::BoundedLoopNode,
            loop_path: parent_loop_path.to_string(),
            attempt: existing_attempts + 1,
            status: NodeExecutionStatus::Running,
            input_json: Some(json!({ "max_iterations": max_iterations }).to_string()),
            side_effect_class: Some(SideEffectClass::ReadOnly),
            is_idempotent: true,
            started_at: Some(now_str.clone()),
            now_utc: now_str,
        })?;

        let mut executed_iterations = already_completed;
        for iter_no in (already_completed + 1)..=*max_iterations {
            // Check loop timeout & token budget & global loop iteration budget BEFORE iteration.
            if loop_start.elapsed().as_millis() as u64 > *loop_timeout_ms {
                let err_msg = format!(
                    "BoundedLoopNode '{}' exceeded loop_timeout_ms ({}ms)",
                    node.node_id, loop_timeout_ms
                );
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                self.storage.update_node_execution(
                    &loop_exec_id,
                    NodeExecutionStatus::Failed,
                    None,
                    None,
                    Some(loop_start.elapsed().as_millis() as u64),
                    Some("BudgetExceeded"),
                    Some(&err_msg),
                    None,
                    Some(&ts),
                    &ts,
                )?;
                return Ok(ScopeOutcome::Failed {
                    code: "BudgetExceeded".to_string(),
                    message: err_msg,
                });
            }

            cp.usage.total_loop_iterations = cp.usage.total_loop_iterations.saturating_add(1);
            if let Some(b_err) = check_budget_exceeded(&definition.budget, &cp.usage) {
                let ts = UtcTimestamp::now().to_rfc3339_utc();
                self.storage.update_node_execution(
                    &loop_exec_id,
                    NodeExecutionStatus::Failed,
                    None,
                    None,
                    Some(loop_start.elapsed().as_millis() as u64),
                    Some(&b_err.code),
                    Some(&b_err.message),
                    None,
                    Some(&ts),
                    &ts,
                )?;
                return Ok(ScopeOutcome::Failed {
                    code: b_err.code,
                    message: b_err.message,
                });
            }

            let iter_path = if parent_loop_path.is_empty() {
                format!("{}#{}", node.node_id, iter_no)
            } else {
                format!("{parent_loop_path}/{}#{}", node.node_id, iter_no)
            };

            let body_outcome = self.execute_scope(
                ctx,
                run_id,
                project_id,
                definition,
                body_nodes,
                body_edges,
                &iter_path,
                inputs,
                granted_permissions,
                cp,
                lock_key,
                owner_id,
                fencing_token,
                run_timer,
                fault_hook,
            )?;

            match body_outcome {
                ScopeOutcome::Succeeded => {}
                ScopeOutcome::WaitingApproval => return Ok(ScopeOutcome::WaitingApproval),
                ScopeOutcome::Failed { code, message } => {
                    let ts = UtcTimestamp::now().to_rfc3339_utc();
                    self.storage.update_node_execution(
                        &loop_exec_id,
                        NodeExecutionStatus::Failed,
                        None,
                        None,
                        Some(loop_start.elapsed().as_millis() as u64),
                        Some(&code),
                        Some(&message),
                        None,
                        Some(&ts),
                        &ts,
                    )?;
                    return Ok(ScopeOutcome::Failed { code, message });
                }
            }

            executed_iterations = iter_no;
            cp.loop_iterations.insert(loop_key.clone(), iter_no);

            if let Some(tb) = token_budget {
                let loop_tokens = cp.usage.total_tokens.saturating_sub(tokens_at_start);
                if loop_tokens > *tb {
                    let err_msg = format!(
                        "BoundedLoopNode '{}' exceeded loop token_budget ({} > {})",
                        node.node_id, loop_tokens, tb
                    );
                    let ts = UtcTimestamp::now().to_rfc3339_utc();
                    self.storage.update_node_execution(
                        &loop_exec_id,
                        NodeExecutionStatus::Failed,
                        None,
                        None,
                        Some(loop_start.elapsed().as_millis() as u64),
                        Some("BudgetExceeded"),
                        Some(&err_msg),
                        None,
                        Some(&ts),
                        &ts,
                    )?;
                    return Ok(ScopeOutcome::Failed {
                        code: "BudgetExceeded".to_string(),
                        message: err_msg,
                    });
                }
            }

            self.save_checkpoint(ctx, project_id, run_id, cp)?;

            // Evaluate restricted continuation expression with current iteration count.
            let eval_ctx = build_eval_context(inputs, cp, definition, iter_no);
            let should_continue = eval_condition_str(continue_expr, &eval_ctx).map_err(|e| {
                AppError::ValidationFailed {
                    message: format!(
                        "BoundedLoopNode '{}' continue_expr evaluation failed: {e}",
                        node.node_id
                    ),
                    diagnostics: vec![],
                }
            })?;
            if !should_continue {
                break;
            }
        }

        let out_val = json!({
            "iterations_completed": executed_iterations,
            "max_iterations": max_iterations,
        });
        let out_str = out_val.to_string();
        let out_digest = sha256_prefixed(out_str.as_bytes());
        let ts = UtcTimestamp::now().to_rfc3339_utc();
        self.storage.update_node_execution(
            &loop_exec_id,
            NodeExecutionStatus::Succeeded,
            Some(&out_digest),
            Some(&out_str),
            Some(loop_start.elapsed().as_millis() as u64),
            None,
            None,
            None,
            Some(&ts),
            &ts,
        )?;
        cp.node_statuses
            .insert(loop_key, NodeExecutionStatus::Succeeded);
        cp.node_outputs.insert(node.node_id.clone(), out_val);
        cp.usage.total_steps = cp.usage.total_steps.saturating_add(1);
        self.save_checkpoint(ctx, project_id, run_id, cp)?;

        Ok(ScopeOutcome::Succeeded)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_single_node(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        project_id: &ProjectId,
        definition: &GraphDefinition,
        node: &GraphNodeSpec,
        loop_path: &str,
        inputs: &Value,
        granted_permissions: &[String],
        cp: &CheckpointPayload,
        lock_key: &str,
        owner_id: &str,
        fencing_token: i64,
        fault_hook: &dyn GraphFaultHook,
    ) -> AppResult<NodeRunResult> {
        let max_attempts = node.retry.max_attempts.max(1);
        let prior_attempts = self
            .storage
            .list_node_executions(run_id)?
            .iter()
            .filter(|e| e.node_id == node.node_id && e.loop_path == loop_path)
            .count() as u32;

        // Classify side-effect & idempotency BEFORE starting intent journal.
        let (side_effect_class, is_idempotent) =
            self.classify_node_side_effects(project_id, node)?;

        // M03-HARDEN-01 runtime defense-in-depth: fail closed on any non-idempotent ToolNode
        // configured with max_attempts > 1 BEFORE invoking the tool executor (even for stale or
        // pre-compiled persisted runs bypassing compiler validation).
        if matches!(node.config, NodeConfig::Tool { .. }) && !is_idempotent && max_attempts > 1 {
            self.storage
                .verify_execution_lock_fencing(lock_key, owner_id, fencing_token)?;
            let node_exec_id = NodeExecutionId::new();
            let now_str = UtcTimestamp::now().to_rfc3339_utc();
            let node_input = build_node_input(node, inputs, cp);
            let node_input_redacted = redact_sensitive_json(&node_input).to_string();
            let err_msg = format!(
                "ToolNode '{}' refuses non-idempotent execution with retry max_attempts={}; automatic retry of non-idempotent tools is disabled because end-to-end idempotency_key deduplication is not yet guaranteed",
                node.node_id, max_attempts
            );
            self.storage.insert_node_execution(&NewNodeExecutionRow {
                node_exec_id: node_exec_id.clone(),
                run_id: run_id.clone(),
                node_id: node.node_id.clone(),
                node_type: node.node_type,
                loop_path: loop_path.to_string(),
                attempt: prior_attempts + 1,
                status: NodeExecutionStatus::Running,
                input_json: Some(node_input_redacted),
                side_effect_class: Some(side_effect_class),
                is_idempotent,
                started_at: Some(now_str.clone()),
                now_utc: now_str.clone(),
            })?;
            let j_fail = self.persist_node_failure(
                ctx,
                project_id,
                run_id,
                &node_exec_id,
                &node.node_id,
                0,
                "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE",
                &err_msg,
                &now_str,
            )?;
            self.record_audit(
                ctx,
                Some(project_id),
                "tool.retry.denied",
                &node.node_id,
                "DENY",
                "ToolNonIdempotentRetryUnsafe",
                &err_msg,
            );
            return Ok(NodeRunResult::failed(
                j_fail,
                "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE".to_string(),
                err_msg,
            ));
        }

        let mut last_error: Option<(String, String)> = None;
        let mut last_seq = cp.journal_seq;

        for local_try in 1..=max_attempts {
            let attempt_no = prior_attempts + local_try;
            fault_hook.check(GraphFaultPoint::BeforeNodeIntent, &node.node_id)?;

            // Phase A (Short DB Tx): Verify fencing, insert NodeExecution(Running), write NodeIntent journal.
            self.storage
                .verify_execution_lock_fencing(lock_key, owner_id, fencing_token)?;

            let node_exec_id = NodeExecutionId::new();
            let started_str = UtcTimestamp::now().to_rfc3339_utc();
            let node_input = build_node_input(node, inputs, cp);
            let node_input_redacted = redact_sensitive_json(&node_input).to_string();

            self.storage.insert_node_execution(&NewNodeExecutionRow {
                node_exec_id: node_exec_id.clone(),
                run_id: run_id.clone(),
                node_id: node.node_id.clone(),
                node_type: node.node_type,
                loop_path: loop_path.to_string(),
                attempt: attempt_no,
                status: NodeExecutionStatus::Running,
                input_json: Some(node_input_redacted),
                side_effect_class: Some(side_effect_class),
                is_idempotent,
                started_at: Some(started_str.clone()),
                now_utc: started_str.clone(),
            })?;

            let j_intent = self.storage.append_graph_journal(
                run_id,
                "NodeIntent",
                &json!({
                    "node_exec_id": node_exec_id,
                    "node_id": node.node_id,
                    "node_type": node.node_type.as_str(),
                    "loop_path": loop_path,
                    "attempt": attempt_no,
                    "side_effect_class": side_effect_class.as_str(),
                    "is_idempotent": is_idempotent,
                })
                .to_string(),
                &started_str,
            )?;
            last_seq = j_intent.journal_seq;

            self.emit_event(
                ctx,
                Some(project_id),
                "Graph",
                "GraphNodeStateChanged",
                node_exec_id.as_str(),
                &json!({
                    "run_id": run_id,
                    "node_id": node.node_id,
                    "status": "Running",
                    "attempt": attempt_no,
                }),
            );

            fault_hook.check(GraphFaultPoint::AfterNodeIntentBeforeExec, &node.node_id)?;

            // Phase B (NO DB transaction held open!): Execute node logic / Tool / Provider / Validator.
            let timer = Instant::now();
            let exec_outcome = self.run_node_body(
                ctx,
                run_id,
                project_id,
                definition,
                node,
                &node_exec_id,
                &node_input,
                inputs,
                granted_permissions,
                cp,
            );
            let duration_ms = timer.elapsed().as_millis() as u64;

            fault_hook.check(GraphFaultPoint::AfterSideEffectBeforePersist, &node.node_id)?;

            // Phase C (Short DB Tx): Verify fencing & persist outcome + journal.
            self.storage
                .verify_execution_lock_fencing(lock_key, owner_id, fencing_token)?;
            let finished_str = UtcTimestamp::now().to_rfc3339_utc();

            match exec_outcome {
                Ok(NodeBodySuccess::Completed {
                    output,
                    tokens_used,
                    decision_branch,
                    provider_usage,
                }) => {
                    let out_str = output.to_string();
                    if out_str.len() > MAX_IO_PAYLOAD_BYTES {
                        let msg = format!(
                            "node '{}' output exceeds MAX_IO_PAYLOAD_BYTES ({} > {})",
                            node.node_id,
                            out_str.len(),
                            MAX_IO_PAYLOAD_BYTES
                        );
                        self.persist_node_failure(
                            ctx,
                            project_id,
                            run_id,
                            &node_exec_id,
                            &node.node_id,
                            duration_ms,
                            "OUTPUT_TOO_LARGE",
                            &msg,
                            &finished_str,
                        )?;
                        return Ok(NodeRunResult::failed(
                            last_seq,
                            "OUTPUT_TOO_LARGE".to_string(),
                            msg,
                        ));
                    }

                    let out_digest = sha256_prefixed(out_str.as_bytes());
                    let usage_json = provider_usage
                        .as_ref()
                        .and_then(|u| serde_json::to_string(u).ok());
                    self.storage.update_node_execution(
                        &node_exec_id,
                        NodeExecutionStatus::Succeeded,
                        Some(&out_digest),
                        Some(&out_str),
                        Some(duration_ms),
                        None,
                        None,
                        usage_json.as_deref(),
                        Some(&finished_str),
                        &finished_str,
                    )?;
                    let j_done = self.storage.append_graph_journal(
                        run_id,
                        "NodeCompleted",
                        &json!({
                            "node_exec_id": node_exec_id,
                            "node_id": node.node_id,
                            "output_digest": out_digest,
                            "tokens_used": tokens_used,
                        })
                        .to_string(),
                        &finished_str,
                    )?;
                    self.emit_event(
                        ctx,
                        Some(project_id),
                        "Graph",
                        "GraphNodeStateChanged",
                        node_exec_id.as_str(),
                        &json!({
                            "run_id": run_id,
                            "node_id": node.node_id,
                            "status": "Succeeded",
                        }),
                    );

                    fault_hook.check(
                        GraphFaultPoint::AfterResultPersistBeforeCheckpoint,
                        &node.node_id,
                    )?;

                    return Ok(NodeRunResult {
                        status: NodeExecutionStatus::Succeeded,
                        output: Some(output),
                        decision_branch,
                        tokens_used,
                        journal_seq: j_done.journal_seq,
                        waiting_approval: false,
                        fatal_error: None,
                    });
                }
                Ok(NodeBodySuccess::WaitingApproval {
                    approval_id,
                    bound_hash,
                }) => {
                    self.storage.update_node_execution(
                        &node_exec_id,
                        NodeExecutionStatus::WaitingApproval,
                        None,
                        None,
                        Some(duration_ms),
                        None,
                        None,
                        None,
                        None,
                        &finished_str,
                    )?;
                    let j_wait = self.storage.append_graph_journal(
                        run_id,
                        "NodeWaitingApproval",
                        &json!({
                            "node_exec_id": node_exec_id,
                            "node_id": node.node_id,
                            "approval_id": approval_id,
                            "bound_hash": bound_hash,
                        })
                        .to_string(),
                        &finished_str,
                    )?;
                    return Ok(NodeRunResult {
                        status: NodeExecutionStatus::WaitingApproval,
                        output: None,
                        decision_branch: None,
                        tokens_used: 0,
                        journal_seq: j_wait.journal_seq,
                        waiting_approval: true,
                        fatal_error: None,
                    });
                }
                Err(NodeBodyError {
                    code,
                    message,
                    transient,
                }) => {
                    let safe_msg = redact_inline_secret_patterns(&message);
                    let j_fail = self.persist_node_failure(
                        ctx,
                        project_id,
                        run_id,
                        &node_exec_id,
                        &node.node_id,
                        duration_ms,
                        &code,
                        &safe_msg,
                        &finished_str,
                    )?;
                    last_seq = j_fail;
                    last_error = Some((code, safe_msg));

                    let can_retry = local_try < max_attempts
                        && is_idempotent
                        && (!node.retry.retry_on_transient_only || transient);
                    if !can_retry {
                        break;
                    }
                }
            }
        }

        let (code, msg) = last_error.unwrap_or_else(|| {
            (
                "NODE_FAILED".to_string(),
                "node execution failed".to_string(),
            )
        });
        Ok(NodeRunResult::failed(last_seq, code, msg))
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_node_failure(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        run_id: &GraphRunId,
        node_exec_id: &NodeExecutionId,
        node_id: &str,
        duration_ms: u64,
        code: &str,
        message: &str,
        finished_str: &str,
    ) -> AppResult<i64> {
        self.storage.update_node_execution(
            node_exec_id,
            NodeExecutionStatus::Failed,
            None,
            None,
            Some(duration_ms),
            Some(code),
            Some(message),
            None,
            Some(finished_str),
            finished_str,
        )?;
        let j = self.storage.append_graph_journal(
            run_id,
            "NodeFailed",
            &json!({
                "node_exec_id": node_exec_id,
                "node_id": node_id,
                "error_code": code,
                "message": message,
            })
            .to_string(),
            finished_str,
        )?;
        self.emit_event(
            ctx,
            Some(project_id),
            "Graph",
            "GraphNodeStateChanged",
            node_exec_id.as_str(),
            &json!({
                "run_id": run_id,
                "node_id": node_id,
                "status": "Failed",
                "error_code": code,
            }),
        );
        Ok(j.journal_seq)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_node_body(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        project_id: &ProjectId,
        definition: &GraphDefinition,
        node: &GraphNodeSpec,
        node_exec_id: &NodeExecutionId,
        node_input: &Value,
        run_inputs: &Value,
        granted_permissions: &[String],
        cp: &CheckpointPayload,
    ) -> Result<NodeBodySuccess, NodeBodyError> {
        match &node.config {
            NodeConfig::Tool {
                tool_id,
                tool_version,
                idempotency_key_template,
                timeout_ms,
                ..
            } => self.execute_tool_call(
                ctx,
                run_id,
                project_id,
                node_exec_id,
                tool_id,
                tool_version,
                node_input,
                granted_permissions,
                idempotency_key_template.clone(),
                *timeout_ms,
                node.retry.max_attempts.max(1),
            ),
            NodeConfig::Agent {
                provider_profile_id,
                prompt_template,
                allowed_tools,
                output_schema,
                max_tokens,
                timeout_ms,
            } => {
                let provider_port = self.agent_provider.as_ref().ok_or_else(|| NodeBodyError {
                    code: "PROVIDER_NOT_CONFIGURED".to_string(),
                    message: "no AgentProviderPort configured in runtime".to_string(),
                    transient: false,
                })?;

                let (profile, _, _) = self
                    .storage
                    .get_provider_profile(provider_profile_id, Some(project_id))
                    .map_err(NodeBodyError::from_app)?
                    .ok_or_else(|| NodeBodyError {
                        code: "PROVIDER_NOT_FOUND".to_string(),
                        message: format!("provider profile '{provider_profile_id}' not found"),
                        transient: false,
                    })?;

                if profile.availability != ProviderAvailability::Enabled {
                    return Err(NodeBodyError {
                        code: "PROVIDER_DISABLED".to_string(),
                        message: format!("provider profile '{provider_profile_id}' is disabled"),
                        transient: false,
                    });
                }

                let req_tokens = max_tokens.unwrap_or(1024);
                if req_tokens > profile.capabilities.max_output_tokens {
                    return Err(NodeBodyError {
                        code: "PROVIDER_CAPABILITY_EXCEEDED".to_string(),
                        message: format!(
                            "requested max_tokens {req_tokens} exceeds profile max_output_tokens {}",
                            profile.capabilities.max_output_tokens
                        ),
                        transient: false,
                    });
                }

                let agent_req = AgentRequest {
                    profile_id: profile.profile_id.clone(),
                    provider_id: profile.provider_id.clone(),
                    model_id: profile.model_id.clone(),
                    project_id: project_id.clone(),
                    run_id: run_id.clone(),
                    node_exec_id: node_exec_id.clone(),
                    correlation_id: ctx.correlation_id.clone(),
                    messages: vec![AgentMessage {
                        role: "user".to_string(),
                        content: render_template(prompt_template, run_inputs, cp),
                    }],
                    available_tools: allowed_tools.clone(),
                    output_schema: output_schema.clone(),
                    max_tokens: req_tokens,
                    timeout_ms: timeout_ms.unwrap_or(30_000),
                };

                let response = provider_port
                    .invoke(&agent_req)
                    .map_err(|err| NodeBodyError {
                        code: format!("PROVIDER_{:?}", err)
                            .split('{')
                            .next()
                            .unwrap_or("PROVIDER_ERROR")
                            .trim()
                            .to_string(),
                        message: err.to_string(),
                        transient: err.is_transient(),
                    })?;

                // Validate structured output schema if declared on AgentNode.
                if let Some(schema) = output_schema {
                    if let Err(errs) = validate_value_against_schema(&response.content, schema) {
                        return Err(NodeBodyError {
                            code: "PROVIDER_OUTPUT_CONTRACT_VIOLATION".to_string(),
                            message: errs.join("; "),
                            transient: false,
                        });
                    }
                }

                // Untrusted Agent tool-call proposals MUST be independently authorized by Application layer!
                let mut tool_results = Vec::new();
                for proposal in &response.proposed_tool_calls {
                    let allowed = allowed_tools.iter().any(|t| {
                        t == &proposal.tool_id
                            || t == &format!("{}@{}", proposal.tool_id, proposal.tool_version)
                    });
                    if !allowed {
                        self.record_audit(
                            ctx,
                            Some(project_id),
                            "agent.tool_proposal.denied",
                            &format!("{}@{}", proposal.tool_id, proposal.tool_version),
                            "DENY",
                            "UnauthorizedToolProposal",
                            &proposal.call_id,
                        );
                        return Err(NodeBodyError {
                            code: "AGENT_TOOL_PROPOSAL_DENIED".to_string(),
                            message: format!(
                                "agent proposed tool '{}@{}' which is not in node allowed_tools",
                                proposal.tool_id, proposal.tool_version
                            ),
                            transient: false,
                        });
                    }

                    let tool_out = self.execute_tool_call(
                        ctx,
                        run_id,
                        project_id,
                        node_exec_id,
                        &proposal.tool_id,
                        &proposal.tool_version,
                        &proposal.arguments,
                        granted_permissions,
                        Some(proposal.call_id.clone()),
                        *timeout_ms,
                        1,
                    )?;
                    if let NodeBodySuccess::Completed { output, .. } = tool_out {
                        tool_results.push(json!({
                            "call_id": proposal.call_id,
                            "tool_id": proposal.tool_id,
                            "output": output,
                        }));
                    }
                }

                let mut final_output = response.content.clone();
                if !tool_results.is_empty() {
                    if let Some(obj) = final_output.as_object_mut() {
                        obj.insert("tool_results".to_string(), Value::Array(tool_results));
                    }
                }

                Ok(NodeBodySuccess::Completed {
                    output: final_output,
                    tokens_used: response.usage.total_tokens,
                    decision_branch: None,
                    provider_usage: Some(response.usage),
                })
            }
            NodeConfig::Validator {
                validator_id,
                include_harness_files,
                ..
            } => {
                // REV-01: Delegate directly to the single authoritative `ValidatorPort`!
                let project = self
                    .require_project(project_id)
                    .map_err(NodeBodyError::from_app)?;
                let target_files = if *include_harness_files {
                    self.fs
                        .scan_harness_files(&project.root_path)
                        .map_err(NodeBodyError::from_app)?
                        .into_iter()
                        .map(|f| ValidationFileInput {
                            relative_path: f.relative_path,
                            bytes: f.bytes,
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                let val_req = ValidatorRequest {
                    validator_id: validator_id.clone(),
                    scope: ValidationScope::GraphValidatorNode,
                    project_id: project_id.clone(),
                    correlation_id: ctx.correlation_id.clone(),
                    run_id: Some(run_id.clone()),
                    node_exec_id: Some(node_exec_id.clone()),
                    mission_id: None,
                    task_id: None,
                    adapter_profile: project.adapter_profile.clone(),
                    target_files,
                    subject_payload: node_input.clone(),
                };

                let val_res = self
                    .validator
                    .validate(&val_req)
                    .map_err(|e| NodeBodyError {
                        code: "VALIDATOR_INVOCATION_ERROR".to_string(),
                        message: e.to_string(),
                        transient: false,
                    })?;

                let report_id = ValidationReportId::new();
                let violations_json = serde_json::to_string(&val_res.diagnostics)
                    .unwrap_or_else(|_| "[]".to_string());
                self.storage
                    .insert_run_validation_report(&NewRunValidationReportRow {
                        report_id: report_id.clone(),
                        project_id: project_id.clone(),
                        run_id: run_id.clone(),
                        validator_id: val_res.validator_id.clone(),
                        status: val_res.status,
                        violations_json,
                        report_digest: val_res.report_digest.clone(),
                        created_at: UtcTimestamp::now().to_rfc3339_utc(),
                    })
                    .map_err(NodeBodyError::from_app)?;

                if val_res.status == ValidationStatus::Fail {
                    let msg = val_res
                        .diagnostics
                        .iter()
                        .map(|d| format!("[{}] {}", d.code, d.message))
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(NodeBodyError {
                        code: "VALIDATION_FAILED".to_string(),
                        message: msg,
                        transient: false,
                    });
                }

                Ok(NodeBodySuccess::Completed {
                    output: json!({
                        "report_id": report_id,
                        "validator_id": val_res.validator_id,
                        "validator_version": val_res.validator_version,
                        "status": val_res.status.as_str(),
                        "report_digest": val_res.report_digest,
                        "diagnostics": val_res.diagnostics,
                    }),
                    tokens_used: 0,
                    decision_branch: None,
                    provider_usage: None,
                })
            }
            NodeConfig::ApprovalGate {
                approval_mode,
                scope_summary,
                ttl_minutes,
            } => {
                let now = UtcTimestamp::now();
                let now_str = now.to_rfc3339_utc();
                let ttl = i64::from(ttl_minutes.unwrap_or(60));
                let expires_at =
                    UtcTimestamp::from_datetime(now.as_datetime() + Duration::minutes(ttl))
                        .to_rfc3339_utc();
                let bound_hash = sha256_prefixed(
                    format!(
                        "{}|{}|{}|{}",
                        run_id, node_exec_id, node.node_id, scope_summary
                    )
                    .as_bytes(),
                );
                let approval_id = ApprovalRequestId::new();
                self.storage
                    .create_node_approval_request(&NewNodeApprovalRequestRow {
                        approval_id: approval_id.clone(),
                        project_id: project_id.clone(),
                        node_exec_id: node_exec_id.clone(),
                        approval_mode: *approval_mode,
                        bound_hash: bound_hash.clone(),
                        pre_image_hashes_json: "{}".to_string(),
                        scope_summary: scope_summary.clone(),
                        expires_at,
                        now_utc: now_str,
                    })
                    .map_err(NodeBodyError::from_app)?;

                self.emit_event(
                    ctx,
                    Some(project_id),
                    "Approval",
                    "ApprovalRequested",
                    approval_id.as_str(),
                    &json!({
                        "approval_id": approval_id,
                        "run_id": run_id,
                        "node_exec_id": node_exec_id,
                        "node_id": node.node_id,
                        "bound_hash": bound_hash,
                    }),
                );

                Ok(NodeBodySuccess::WaitingApproval {
                    approval_id: approval_id.to_string(),
                    bound_hash,
                })
            }
            NodeConfig::Decision {
                condition_expr,
                true_branch,
                false_branch,
            } => {
                let eval_ctx = build_eval_context(run_inputs, cp, definition, 0);
                let matched =
                    eval_condition_str(condition_expr, &eval_ctx).map_err(|e| NodeBodyError {
                        code: "DECISION_EVAL_ERROR".to_string(),
                        message: e.to_string(),
                        transient: false,
                    })?;
                let chosen = if matched {
                    true_branch.clone()
                } else {
                    false_branch.clone()
                };
                Ok(NodeBodySuccess::Completed {
                    output: json!({
                        "matched": matched,
                        "branch": chosen,
                    }),
                    tokens_used: 0,
                    decision_branch: Some(chosen),
                    provider_usage: None,
                })
            }
            NodeConfig::ParallelJoin { policy } => Ok(NodeBodySuccess::Completed {
                output: json!({
                    "joined": true,
                    "policy": format!("{policy:?}"),
                }),
                tokens_used: 0,
                decision_branch: None,
                provider_usage: None,
            }),
            NodeConfig::BoundedLoop { .. } => Err(NodeBodyError {
                code: "INTERNAL_DISPATCH_ERROR".to_string(),
                message: "BoundedLoopNode must be handled by loop driver".to_string(),
                transient: false,
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_tool_call(
        &self,
        ctx: &RequestContext,
        run_id: &GraphRunId,
        project_id: &ProjectId,
        node_exec_id: &NodeExecutionId,
        tool_id: &str,
        tool_version: &str,
        input: &Value,
        granted_permissions: &[String],
        idempotency_key: Option<String>,
        timeout_override_ms: Option<u64>,
        max_attempts: u32,
    ) -> Result<NodeBodySuccess, NodeBodyError> {
        let executor = self.tool_executor.as_ref().ok_or_else(|| NodeBodyError {
            code: "TOOL_EXECUTOR_NOT_CONFIGURED".to_string(),
            message: "no ToolExecutorPort configured in runtime".to_string(),
            transient: false,
        })?;

        let (tool_def, _, _) = self
            .storage
            .get_tool_definition(tool_id, tool_version, Some(project_id))
            .map_err(NodeBodyError::from_app)?
            .ok_or_else(|| NodeBodyError {
                code: "TOOL_NOT_REGISTERED".to_string(),
                message: format!("tool '{tool_id}@{tool_version}' is not registered"),
                transient: false,
            })?;

        if !tool_def.is_idempotent && max_attempts > 1 {
            let err_msg = format!(
                "tool '{}' is non-idempotent and cannot be invoked with retry max_attempts={} because end-to-end idempotency_key deduplication is not yet guaranteed",
                tool_def.pinned_ref(),
                max_attempts
            );
            self.record_audit(
                ctx,
                Some(project_id),
                "tool.retry.denied",
                &tool_def.pinned_ref(),
                "DENY",
                "ToolNonIdempotentRetryUnsafe",
                &err_msg,
            );
            return Err(NodeBodyError {
                code: "TOOL_NON_IDEMPOTENT_RETRY_UNSAFE".to_string(),
                message: err_msg,
                transient: false,
            });
        }

        if tool_def.availability != ToolAvailability::Enabled {
            return Err(NodeBodyError {
                code: "TOOL_UNAVAILABLE".to_string(),
                message: format!(
                    "tool '{tool_id}@{tool_version}' is {} and cannot be invoked",
                    tool_def.availability.as_str()
                ),
                transient: false,
            });
        }

        // Execution-time least-privilege permission check (not only at registration time!).
        let granted_set: HashSet<&str> = granted_permissions.iter().map(String::as_str).collect();
        for perm in &tool_def.required_permissions {
            if !granted_set.contains(perm.as_str()) {
                self.record_audit(
                    ctx,
                    Some(project_id),
                    "tool.invoke.denied",
                    &tool_def.pinned_ref(),
                    "DENY",
                    "PermissionDenied",
                    perm,
                );
                return Err(NodeBodyError {
                    code: "TOOL_PERMISSION_DENIED".to_string(),
                    message: format!(
                        "tool '{}' requires permission '{perm}' which was not granted to run {run_id}",
                        tool_def.pinned_ref()
                    ),
                    transient: false,
                });
            }
        }

        // Input schema validation.
        if let Err(errs) = validate_value_against_schema(input, &tool_def.input_schema) {
            return Err(NodeBodyError {
                code: "TOOL_INPUT_SCHEMA_INVALID".to_string(),
                message: errs.join("; "),
                transient: false,
            });
        }

        let effective_timeout = timeout_override_ms
            .map(|t| t.min(tool_def.timeout_ms))
            .unwrap_or(tool_def.timeout_ms);

        let args_redacted = redact_sensitive_json(input).to_string();
        let req = ToolInvocationRequest {
            tool_id: tool_def.tool_id.clone(),
            tool_version: tool_def.version.clone(),
            project_id: project_id.clone(),
            run_id: run_id.clone(),
            node_exec_id: node_exec_id.clone(),
            correlation_id: ctx.correlation_id.clone(),
            idempotency_key,
            granted_permissions: granted_permissions.to_vec(),
            timeout_ms: effective_timeout,
            input: input.clone(),
        };

        let invoked_at = UtcTimestamp::now().to_rfc3339_utc();
        let invocation_id = ToolInvocationId::new();

        match executor.invoke(&req) {
            Ok(resp) => {
                // Output schema & size validation.
                let out_str = resp.output.to_string();
                if out_str.len() > tool_def.max_output_bytes {
                    let _ = self.storage.insert_tool_invocation(&NewToolInvocationRow {
                        invocation_id,
                        run_id: run_id.clone(),
                        node_exec_id: node_exec_id.clone(),
                        tool_id: tool_def.tool_id.clone(),
                        tool_version: tool_def.version.clone(),
                        side_effect_class: tool_def.side_effect_class,
                        is_idempotent: tool_def.is_idempotent,
                        args_summary_redacted: args_redacted,
                        exit_code: Some(1),
                        duration_ms: Some(resp.duration_ms),
                        output_digest: None,
                        invoked_at,
                    });
                    return Err(NodeBodyError {
                        code: "TOOL_OUTPUT_TOO_LARGE".to_string(),
                        message: format!(
                            "tool '{}' output size {} exceeds max_output_bytes {}",
                            tool_def.pinned_ref(),
                            out_str.len(),
                            tool_def.max_output_bytes
                        ),
                        transient: false,
                    });
                }
                if let Err(errs) =
                    validate_value_against_schema(&resp.output, &tool_def.output_schema)
                {
                    let _ = self.storage.insert_tool_invocation(&NewToolInvocationRow {
                        invocation_id,
                        run_id: run_id.clone(),
                        node_exec_id: node_exec_id.clone(),
                        tool_id: tool_def.tool_id.clone(),
                        tool_version: tool_def.version.clone(),
                        side_effect_class: tool_def.side_effect_class,
                        is_idempotent: tool_def.is_idempotent,
                        args_summary_redacted: args_redacted,
                        exit_code: Some(1),
                        duration_ms: Some(resp.duration_ms),
                        output_digest: None,
                        invoked_at,
                    });
                    return Err(NodeBodyError {
                        code: "TOOL_OUTPUT_SCHEMA_INVALID".to_string(),
                        message: errs.join("; "),
                        transient: false,
                    });
                }

                let output_digest = sha256_prefixed(out_str.as_bytes());
                self.storage
                    .insert_tool_invocation(&NewToolInvocationRow {
                        invocation_id: invocation_id.clone(),
                        run_id: run_id.clone(),
                        node_exec_id: node_exec_id.clone(),
                        tool_id: tool_def.tool_id.clone(),
                        tool_version: tool_def.version.clone(),
                        side_effect_class: tool_def.side_effect_class,
                        is_idempotent: tool_def.is_idempotent,
                        args_summary_redacted: args_redacted,
                        exit_code: Some(resp.exit_code),
                        duration_ms: Some(resp.duration_ms),
                        output_digest: Some(output_digest.clone()),
                        invoked_at,
                    })
                    .map_err(NodeBodyError::from_app)?;

                self.emit_event(
                    ctx,
                    Some(project_id),
                    "Graph",
                    "ToolExecutionLogged",
                    invocation_id.as_str(),
                    &json!({
                        "run_id": run_id,
                        "tool": tool_def.pinned_ref(),
                        "exit_code": resp.exit_code,
                        "duration_ms": resp.duration_ms,
                    }),
                );

                Ok(NodeBodySuccess::Completed {
                    output: resp.output,
                    tokens_used: 0,
                    decision_branch: None,
                    provider_usage: None,
                })
            }
            Err(err) => {
                let safe_msg = redact_inline_secret_patterns(&err.to_string());
                let _ = self.storage.insert_tool_invocation(&NewToolInvocationRow {
                    invocation_id,
                    run_id: run_id.clone(),
                    node_exec_id: node_exec_id.clone(),
                    tool_id: tool_def.tool_id.clone(),
                    tool_version: tool_def.version.clone(),
                    side_effect_class: tool_def.side_effect_class,
                    is_idempotent: tool_def.is_idempotent,
                    args_summary_redacted: args_redacted,
                    exit_code: Some(1),
                    duration_ms: None,
                    output_digest: None,
                    invoked_at,
                });
                Err(NodeBodyError {
                    code: if err.is_transient() {
                        "TOOL_TRANSIENT_FAILURE".to_string()
                    } else {
                        "TOOL_EXECUTION_FAILED".to_string()
                    },
                    message: safe_msg,
                    transient: err.is_transient(),
                })
            }
        }
    }

    fn classify_node_side_effects(
        &self,
        project_id: &ProjectId,
        node: &GraphNodeSpec,
    ) -> AppResult<(SideEffectClass, bool)> {
        match &node.config {
            NodeConfig::Tool {
                tool_id,
                tool_version,
                ..
            } => {
                if let Some((def, _, _)) =
                    self.storage
                        .get_tool_definition(tool_id, tool_version, Some(project_id))?
                {
                    Ok((def.side_effect_class, def.is_idempotent))
                } else {
                    Ok((SideEffectClass::ReadOnly, true))
                }
            }
            NodeConfig::Agent { .. } => Ok((SideEffectClass::ExternalNetwork, true)),
            NodeConfig::Validator { .. }
            | NodeConfig::Decision { .. }
            | NodeConfig::ParallelJoin { .. }
            | NodeConfig::ApprovalGate { .. }
            | NodeConfig::BoundedLoop { .. } => Ok((SideEffectClass::ReadOnly, true)),
        }
    }

    fn save_checkpoint(
        &self,
        ctx: &RequestContext,
        project_id: &ProjectId,
        run_id: &GraphRunId,
        cp: &CheckpointPayload,
    ) -> AppResult<()> {
        let (state_json, state_digest) = cp.encode_checked().map_err(|msg| AppError::Storage {
            operation: "encode_checkpoint".to_string(),
            message: msg,
        })?;
        let checkpoint_id = CheckpointId::new();
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        self.storage.insert_checkpoint(&NewCheckpointRow {
            checkpoint_id: checkpoint_id.clone(),
            run_id: run_id.clone(),
            journal_seq: cp.journal_seq,
            state_json,
            state_digest: state_digest.clone(),
            created_at: now_str,
        })?;
        self.emit_event(
            ctx,
            Some(project_id),
            "Graph",
            "CheckpointSaved",
            checkpoint_id.as_str(),
            &json!({
                "run_id": run_id,
                "checkpoint_id": checkpoint_id,
                "journal_seq": cp.journal_seq,
                "state_digest": state_digest,
            }),
        );
        Ok(())
    }

    fn load_latest_verified_checkpoint(&self, run_id: &GraphRunId) -> AppResult<CheckpointPayload> {
        let checkpoints = self.storage.list_checkpoints(run_id)?;
        if let Some(latest) = checkpoints.first() {
            CheckpointPayload::decode_verified(&latest.state_json, &latest.state_digest).map_err(
                |msg| AppError::Storage {
                    operation: "verify_checkpoint".to_string(),
                    message: msg,
                },
            )
        } else {
            Ok(CheckpointPayload::new(run_id.as_str()))
        }
    }

    // ========================================================================
    // Tool Registry Use Cases
    // ========================================================================

    pub(crate) fn validate_tool_definition_impl(
        &self,
        req: &RegisterToolInput,
    ) -> ToolValidationResult {
        let mut diagnostics = Vec::new();
        if req.tool_id.trim().is_empty() || req.tool_id.len() > 64 {
            diagnostics.push(HarnessDiagnostic {
                code: "TOOL_INVALID_ID".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: "tool_id must be 1..=64 characters".to_string(),
            });
        }
        let semver_ok = req.version.split('.').count() == 3
            && req
                .version
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        if !semver_ok {
            diagnostics.push(HarnessDiagnostic {
                code: "TOOL_INVALID_SEMVER".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: format!("tool version '{}' must be MAJOR.MINOR.PATCH", req.version),
            });
        }
        if req.timeout_ms == 0 || req.timeout_ms > MAX_NODE_TIMEOUT_MS_CEILING {
            diagnostics.push(HarnessDiagnostic {
                code: "TOOL_TIMEOUT_OUT_OF_BOUNDS".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: format!(
                    "timeout_ms {} must be within 1..={}",
                    req.timeout_ms, MAX_NODE_TIMEOUT_MS_CEILING
                ),
            });
        }
        if req.max_output_bytes == 0 || req.max_output_bytes > MAX_TOOL_RESPONSE_BYTES {
            diagnostics.push(HarnessDiagnostic {
                code: "TOOL_MAX_OUTPUT_OUT_OF_BOUNDS".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: format!(
                    "max_output_bytes {} must be within 1..={}",
                    req.max_output_bytes, MAX_TOOL_RESPONSE_BYTES
                ),
            });
        }
        if matches!(
            req.side_effect_class,
            SideEffectClass::WorkspaceWrite
                | SideEffectClass::ProcessExec
                | SideEffectClass::ExternalNetwork
        ) && req.required_permissions.is_empty()
        {
            diagnostics.push(HarnessDiagnostic {
                code: "TOOL_SIDE_EFFECT_REQUIRES_PERMISSION".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: format!(
                    "side-effecting tool ({}) must declare at least one required_permission",
                    req.side_effect_class
                ),
            });
        }

        ToolValidationResult {
            valid: diagnostics
                .iter()
                .all(|d| d.severity != DiagnosticSeverity::Error),
            diagnostics,
        }
    }

    pub(crate) fn register_tool_impl(
        &self,
        ctx: &RequestContext,
        req: RegisterToolInput,
    ) -> AppResult<ToolRecord> {
        if let Some(ref pid) = req.project_id {
            self.require_project(pid)?;
        }
        let check = self.validate_tool_definition_impl(&req);
        if !check.valid {
            return Err(AppError::ValidationFailed {
                message: "tool definition failed validation".to_string(),
                diagnostics: check.diagnostics,
            });
        }

        let def = ToolDefinition {
            tool_id: req.tool_id,
            version: req.version,
            project_id: req.project_id.clone(),
            display_name: req.display_name,
            description: req.description,
            input_schema: req.input_schema,
            output_schema: req.output_schema,
            capabilities: req.capabilities,
            required_permissions: req.required_permissions,
            side_effect_class: req.side_effect_class,
            is_idempotent: req.is_idempotent,
            timeout_ms: req.timeout_ms,
            max_output_bytes: req.max_output_bytes,
            availability: ToolAvailability::Enabled,
        };
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let (saved, created_at, updated_at) =
            self.storage.upsert_tool_definition(&def, false, &now_str)?;

        self.record_audit(
            ctx,
            saved.project_id.as_ref(),
            "tool.register",
            &saved.pinned_ref(),
            "ALLOW",
            "Registered",
            saved.side_effect_class.as_str(),
        );
        Ok(tool_to_record(saved, created_at, updated_at))
    }

    pub(crate) fn list_tools_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ToolRecord>> {
        let rows = self.storage.list_tool_definitions(project_id)?;
        Ok(rows
            .into_iter()
            .map(|(t, c, u)| tool_to_record(t, c, u))
            .collect())
    }

    pub(crate) fn get_tool_impl(
        &self,
        _ctx: &RequestContext,
        tool_id: &str,
        version: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ToolRecord> {
        let (t, c, u) = self
            .storage
            .get_tool_definition(tool_id, version, project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "Tool".to_string(),
                id: format!("{tool_id}@{version}"),
            })?;
        Ok(tool_to_record(t, c, u))
    }

    pub(crate) fn set_tool_availability_impl(
        &self,
        ctx: &RequestContext,
        req: SetToolAvailabilityInput,
    ) -> AppResult<ToolRecord> {
        if req.rationale.trim().is_empty() {
            return Err(AppError::ValidationFailed {
                message: "rationale is required when changing tool availability".to_string(),
                diagnostics: vec![],
            });
        }
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let (saved, c, u) = self.storage.set_tool_availability(
            &req.tool_id,
            &req.version,
            req.project_id.as_ref(),
            req.availability,
            &now_str,
        )?;
        self.record_audit(
            ctx,
            saved.project_id.as_ref(),
            "tool.availability.set",
            &saved.pinned_ref(),
            "ALLOW",
            saved.availability.as_str(),
            req.rationale.trim(),
        );
        Ok(tool_to_record(saved, c, u))
    }

    // ========================================================================
    // Agent Provider & Model Profile Use Cases (ZERO raw secrets ever exposed)
    // ========================================================================

    pub(crate) fn register_provider_profile_impl(
        &self,
        ctx: &RequestContext,
        req: RegisterProviderProfileInput,
    ) -> AppResult<ProviderProfileRecord> {
        if let Some(ref pid) = req.project_id {
            self.require_project(pid)?;
        }
        let diags = validate_provider_fields(
            &req.profile_id,
            &req.provider_id,
            &req.model_id,
            req.secret_ref.as_deref(),
            &req.capabilities,
        );
        if diags
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Error)
        {
            return Err(AppError::ValidationFailed {
                message: "provider profile failed validation".to_string(),
                diagnostics: diags,
            });
        }

        let profile = AgentProviderProfile {
            profile_id: req.profile_id,
            project_id: req.project_id,
            provider_id: req.provider_id,
            provider_kind: req.provider_kind,
            provider_version: req.provider_version,
            model_id: req.model_id,
            display_name: req.display_name,
            secret_ref: req.secret_ref,
            capabilities: req.capabilities,
            availability: ProviderAvailability::Enabled,
        };
        let now_str = UtcTimestamp::now().to_rfc3339_utc();
        let (saved, c, u) = self
            .storage
            .upsert_provider_profile(&profile, false, &now_str)?;

        self.record_audit(
            ctx,
            saved.project_id.as_ref(),
            "provider.register",
            &saved.profile_id,
            "ALLOW",
            "Registered",
            saved.provider_kind.as_str(),
        );
        Ok(provider_to_record(saved, c, u))
    }

    pub(crate) fn list_provider_profiles_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
    ) -> AppResult<Vec<ProviderProfileRecord>> {
        let rows = self.storage.list_provider_profiles(project_id)?;
        Ok(rows
            .into_iter()
            .map(|(p, c, u)| provider_to_record(p, c, u))
            .collect())
    }

    pub(crate) fn get_provider_profile_impl(
        &self,
        _ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderProfileRecord> {
        let (p, c, u) = self
            .storage
            .get_provider_profile(profile_id, project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ProviderProfile".to_string(),
                id: profile_id.to_string(),
            })?;
        Ok(provider_to_record(p, c, u))
    }

    pub(crate) fn validate_provider_profile_impl(
        &self,
        _ctx: &RequestContext,
        profile_id: &str,
        project_id: Option<&ProjectId>,
    ) -> AppResult<ProviderValidationResult> {
        let (profile, _, _) = self
            .storage
            .get_provider_profile(profile_id, project_id)?
            .ok_or_else(|| AppError::NotFound {
                entity: "ProviderProfile".to_string(),
                id: profile_id.to_string(),
            })?;
        let mut diagnostics = validate_provider_fields(
            &profile.profile_id,
            &profile.provider_id,
            &profile.model_id,
            profile.secret_ref.as_deref(),
            &profile.capabilities,
        );
        if profile.availability != ProviderAvailability::Enabled {
            diagnostics.push(HarnessDiagnostic {
                code: "PROVIDER_DISABLED".to_string(),
                severity: DiagnosticSeverity::Warn,
                path: None,
                line: None,
                column: None,
                message: format!("provider profile '{}' is disabled", profile.profile_id),
            });
        }
        Ok(ProviderValidationResult {
            profile_id: profile.profile_id,
            valid: diagnostics
                .iter()
                .all(|d| d.severity != DiagnosticSeverity::Error),
            diagnostics,
        })
    }

    // ========================================================================
    // Event Cursor Catch-Up
    // ========================================================================

    pub(crate) fn poll_events_impl(
        &self,
        _ctx: &RequestContext,
        project_id: Option<&ProjectId>,
        after_seq: i64,
        limit: usize,
    ) -> AppResult<EventPollResult> {
        let (events, latest_seq) =
            self.storage
                .poll_event_stream(project_id, after_seq.max(0), limit.clamp(1, 500))?;
        let resync_required = after_seq > latest_seq && latest_seq > 0;
        Ok(EventPollResult {
            after_seq,
            latest_seq,
            events,
            resync_required,
        })
    }

    fn build_compile_catalog(
        &self,
        project_id: Option<&ProjectId>,
        enforce_catalog: bool,
    ) -> AppResult<CompileCatalog> {
        let mut tools = BTreeMap::new();
        for (t, _, _) in self.storage.list_tool_definitions(project_id)? {
            tools.insert((t.tool_id.clone(), t.version.clone()), t);
        }
        let mut providers = BTreeMap::new();
        for (p, _, _) in self.storage.list_provider_profiles(project_id)? {
            providers.insert(p.profile_id.clone(), p);
        }
        Ok(CompileCatalog {
            tools,
            providers,
            enforce_catalog,
        })
    }
}

enum ScopeOutcome {
    Succeeded,
    WaitingApproval,
    Failed { code: String, message: String },
}

enum NodeBodySuccess {
    Completed {
        output: Value,
        tokens_used: u64,
        decision_branch: Option<String>,
        provider_usage: Option<gantry_graph::AgentUsage>,
    },
    WaitingApproval {
        approval_id: String,
        bound_hash: String,
    },
}

struct NodeBodyError {
    code: String,
    message: String,
    transient: bool,
}

impl NodeBodyError {
    fn from_app(err: AppError) -> Self {
        Self {
            code: "APPLICATION_ERROR".to_string(),
            message: err.to_string(),
            transient: false,
        }
    }
}

struct NodeRunResult {
    status: NodeExecutionStatus,
    output: Option<Value>,
    decision_branch: Option<String>,
    tokens_used: u64,
    journal_seq: i64,
    waiting_approval: bool,
    fatal_error: Option<(String, String)>,
}

impl NodeRunResult {
    fn failed(journal_seq: i64, code: String, message: String) -> Self {
        Self {
            status: NodeExecutionStatus::Failed,
            output: None,
            decision_branch: None,
            tokens_used: 0,
            journal_seq,
            waiting_approval: false,
            fatal_error: Some((code, message)),
        }
    }
}

fn apply_node_result(
    cp: &mut CheckpointPayload,
    loop_path: &str,
    node_id: &str,
    res: NodeRunResult,
) {
    let key = scoped_key(loop_path, node_id);
    cp.node_statuses.insert(key.clone(), res.status);
    if let Some(out) = res.output {
        cp.node_outputs.insert(node_id.to_string(), out);
    }
    if let Some(branch) = res.decision_branch {
        cp.decision_branches.insert(node_id.to_string(), branch);
    }
    if res.waiting_approval {
        cp.pending_approval_node = Some(key);
    }
    cp.usage.total_tokens = cp.usage.total_tokens.saturating_add(res.tokens_used);
    cp.usage.total_steps = cp.usage.total_steps.saturating_add(1);
    cp.journal_seq = cp.journal_seq.max(res.journal_seq);
}

fn scoped_key(loop_path: &str, node_id: &str) -> String {
    if loop_path.is_empty() {
        node_id.to_string()
    } else {
        format!("{loop_path}::{node_id}")
    }
}

fn validate_graph_relative_path(raw: &str) -> AppResult<String> {
    let norm = normalize_project_relative_path(raw).map_err(|e| AppError::ValidationFailed {
        message: e.to_string(),
        diagnostics: vec![],
    })?;
    if !norm.starts_with(".gantry/graphs/") || !norm.ends_with(".json") {
        return Err(AppError::PolicyViolation {
            rule: "GRAPH_PATH_SCOPE".to_string(),
            message: format!(
                "graph definitions must reside under '.gantry/graphs/*.json', got '{norm}'"
            ),
        });
    }
    Ok(norm)
}

fn validate_run_inputs(def: &GraphDefinition, inputs: &Value) -> AppResult<()> {
    let serialized = inputs.to_string();
    if serialized.len() > MAX_IO_PAYLOAD_BYTES {
        return Err(AppError::ValidationFailed {
            message: format!(
                "run inputs size {} exceeds MAX_IO_PAYLOAD_BYTES ({})",
                serialized.len(),
                MAX_IO_PAYLOAD_BYTES
            ),
            diagnostics: vec![],
        });
    }
    let Some(obj) = inputs.as_object() else {
        return Err(AppError::ValidationFailed {
            message: "run inputs must be a JSON object".to_string(),
            diagnostics: vec![],
        });
    };
    let mut diags = Vec::new();
    for port in &def.inputs {
        match obj.get(&port.name) {
            None if port.required => diags.push(HarnessDiagnostic {
                code: "GRAPH_MISSING_REQUIRED_INPUT".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some(format!("$.inputs.{}", port.name)),
                line: None,
                column: None,
                message: format!("missing required graph input '{}'", port.name),
            }),
            Some(val) if !port.value_type.matches_value(val) => diags.push(HarnessDiagnostic {
                code: "GRAPH_INPUT_TYPE_MISMATCH".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some(format!("$.inputs.{}", port.name)),
                line: None,
                column: None,
                message: format!(
                    "graph input '{}' expected type {:?}",
                    port.name, port.value_type
                ),
            }),
            _ => {}
        }
    }
    if !diags.is_empty() {
        return Err(AppError::ValidationFailed {
            message: "graph run inputs failed type/contract validation".to_string(),
            diagnostics: diags,
        });
    }
    Ok(())
}

fn build_eval_context(
    inputs: &Value,
    cp: &CheckpointPayload,
    def: &GraphDefinition,
    iteration: u32,
) -> EvalContext {
    let mut nodes_map = serde_json::Map::new();
    for (k, v) in &cp.node_outputs {
        nodes_map.insert(k.clone(), v.clone());
    }
    EvalContext::new(
        inputs.clone(),
        Value::Object(nodes_map),
        json!({ "iteration": iteration }),
        json!({
            "used_tokens": cp.usage.total_tokens,
            "max_tokens": def.budget.max_tokens,
            "remaining_tokens": def.budget.max_tokens.saturating_sub(cp.usage.total_tokens),
            "used_steps": cp.usage.total_steps,
            "max_steps": def.budget.max_steps,
        }),
    )
}

fn build_node_input(node: &GraphNodeSpec, run_inputs: &Value, cp: &CheckpointPayload) -> Value {
    match &node.config {
        NodeConfig::Tool {
            input_mapping,
            static_args,
            ..
        } => {
            let mut obj = serde_json::Map::new();
            for (k, v) in static_args {
                obj.insert(k.clone(), v.clone());
            }
            let eval_ctx = EvalContext::new(
                run_inputs.clone(),
                Value::Object(
                    cp.node_outputs
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                ),
                json!({}),
                json!({}),
            );
            for (arg_name, expr_path) in input_mapping {
                if let Some(resolved) = eval_ctx.lookup_path(expr_path) {
                    obj.insert(arg_name.clone(), resolved.clone());
                }
            }
            // If neither mapping nor static args supplied anything, forward run_inputs object.
            if obj.is_empty() {
                if let Some(m) = run_inputs.as_object() {
                    return Value::Object(m.clone());
                }
            }
            Value::Object(obj)
        }
        NodeConfig::Validator { .. } => {
            json!({
                "data": run_inputs,
                "nodes": cp.node_outputs,
            })
        }
        _ => run_inputs.clone(),
    }
}

fn render_template(template: &str, run_inputs: &Value, cp: &CheckpointPayload) -> String {
    let mut rendered = template.to_string();
    if let Some(obj) = run_inputs.as_object() {
        for (k, v) in obj {
            let placeholder = format!("{{{{inputs.{k}}}}}");
            let val_str = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            rendered = rendered.replace(&placeholder, &val_str);
        }
    }
    for (nid, out) in &cp.node_outputs {
        let placeholder = format!("{{{{nodes.{nid}}}}}");
        rendered = rendered.replace(&placeholder, &out.to_string());
    }
    rendered
}

/// Inspects the tail of a GraphRun's `execution_journal` to classify crash recovery safely:
/// - Clean boundary (no dangling `NodeIntent`): `SafeToResume`
/// - Dangling `NodeIntent` with `is_idempotent == true`: `SafeToReplay`
/// - Dangling `NodeIntent` with `is_idempotent == false`: `NeedsIntervention` (NEVER blind-replay!)
fn classify_in_flight_journal(journal: &[crate::dto::JournalEntryRecord]) -> (String, String) {
    let mut open_intents: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for entry in journal {
        let payload: Value = serde_json::from_str(&entry.payload_json).unwrap_or(Value::Null);
        let exec_id = payload
            .get("node_exec_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match entry.entry_type.as_str() {
            "NodeIntent" if !exec_id.is_empty() => {
                let node_id = payload
                    .get("node_id")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let is_idemp = payload
                    .get("is_idempotent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                open_intents.insert(exec_id, (node_id, is_idemp));
            }
            "NodeCompleted" | "NodeFailed" | "NodeWaitingApproval" if !exec_id.is_empty() => {
                open_intents.remove(&exec_id);
            }
            _ => {}
        }
    }

    if open_intents.is_empty() {
        return (
            "SafeToResume".to_string(),
            "last journal entry ended at a clean checkpoint boundary".to_string(),
        );
    }

    for (exec_id, (node_id, is_idempotent)) in &open_intents {
        if !*is_idempotent {
            return (
                "NeedsIntervention".to_string(),
                format!(
                    "in-flight non-idempotent node '{node_id}' ({exec_id}) interrupted with unknown side-effect outcome; blind replay is forbidden"
                ),
            );
        }
    }

    let ids: Vec<String> = open_intents.values().map(|(nid, _)| nid.clone()).collect();
    (
        "SafeToReplay".to_string(),
        format!(
            "in-flight idempotent node(s) [{}] can be safely replayed from last verified checkpoint",
            ids.join(", ")
        ),
    )
}

fn tool_to_record(t: ToolDefinition, created_at: String, updated_at: String) -> ToolRecord {
    ToolRecord {
        tool_id: t.tool_id,
        version: t.version,
        project_id: t.project_id,
        display_name: t.display_name,
        description: t.description,
        input_schema: t.input_schema,
        output_schema: t.output_schema,
        capabilities: t.capabilities,
        required_permissions: t.required_permissions,
        side_effect_class: t.side_effect_class,
        is_idempotent: t.is_idempotent,
        timeout_ms: t.timeout_ms,
        max_output_bytes: t.max_output_bytes,
        availability: t.availability,
        created_at,
        updated_at,
    }
}

fn provider_to_record(
    p: AgentProviderProfile,
    created_at: String,
    updated_at: String,
) -> ProviderProfileRecord {
    let has_secret_ref = p.secret_ref.is_some();
    let secret_ref_masked = mask_secret_ref(p.secret_ref.as_deref());
    ProviderProfileRecord {
        profile_id: p.profile_id,
        project_id: p.project_id,
        provider_id: p.provider_id,
        provider_kind: p.provider_kind,
        provider_version: p.provider_version,
        model_id: p.model_id,
        display_name: p.display_name,
        has_secret_ref,
        secret_ref_masked,
        capabilities: p.capabilities,
        availability: p.availability,
        created_at,
        updated_at,
    }
}

fn validate_provider_fields(
    profile_id: &str,
    provider_id: &str,
    model_id: &str,
    secret_ref: Option<&str>,
    caps: &gantry_graph::ProviderCapabilities,
) -> Vec<HarnessDiagnostic> {
    let mut diagnostics = Vec::new();
    if profile_id.trim().is_empty() || profile_id.len() > 64 {
        diagnostics.push(HarnessDiagnostic {
            code: "PROVIDER_INVALID_PROFILE_ID".to_string(),
            severity: DiagnosticSeverity::Error,
            path: None,
            line: None,
            column: None,
            message: "profile_id must be 1..=64 characters".to_string(),
        });
    }
    if provider_id.trim().is_empty() || model_id.trim().is_empty() {
        diagnostics.push(HarnessDiagnostic {
            code: "PROVIDER_MISSING_IDENTITY".to_string(),
            severity: DiagnosticSeverity::Error,
            path: None,
            line: None,
            column: None,
            message: "provider_id and model_id must not be empty".to_string(),
        });
    }
    if let Some(sref) = secret_ref {
        if let Err(msg) = validate_secret_ref(sref) {
            diagnostics.push(HarnessDiagnostic {
                code: "PROVIDER_INVALID_SECRET_REF".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some("secret_ref".to_string()),
                line: None,
                column: None,
                message: msg,
            });
        }
    }
    if caps.max_context_tokens == 0 || caps.max_output_tokens == 0 {
        diagnostics.push(HarnessDiagnostic {
            code: "PROVIDER_INVALID_TOKEN_LIMITS".to_string(),
            severity: DiagnosticSeverity::Error,
            path: None,
            line: None,
            column: None,
            message: "max_context_tokens and max_output_tokens must be positive".to_string(),
        });
    }
    diagnostics
}

/// Helper re-export check to keep compiler version visible in trace diagnostics.
pub fn graph_compiler_version() -> &'static str {
    GRAPH_COMPILER_VERSION
}
