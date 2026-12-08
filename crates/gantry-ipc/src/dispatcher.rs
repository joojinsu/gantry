use std::sync::Arc;

use gantry_app::{
    ActorRef, AppError, ApproveSourceOperationInput, BindTaskGraphInput, CreateChangeRequestInput,
    CreateMissionInput, CreateRollbackRequestInput, CreateTaskInput, DaemonControlHandle,
    DaemonState, DenyApprovalCommand, DenySourceOperationInput, ExecuteApprovedGitCommitInput,
    GitStageFilesInput, GrantApprovalCommand, PlatformApi, RegisterProjectRequest,
    RegisterProviderProfileInput, RegisterToolInput, ReorderTasksInput, RequestContext,
    RequestGitCommitApprovalInput, SetChangePlanInput, SetToolAvailabilityInput,
    StartAsyncJobInput, UpdateMissionInput, UpdateProjectExecutionConfigInput,
    UpdateProjectMetadataRequest, UpdateTaskInput, ValidateGraphInput,
};
use gantry_domain::{
    AsyncJobId, ChangeRequestId, CorrelationId, GraphRunId, HarnessSnapshotId, MissionId,
    ProcessExecutionId, ProjectId, SequentialExecId, TaskId,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::admission::{ConnectionTier, ServerAdmissionController};
use crate::protocol::handshake::IpcDaemonState;
use crate::protocol::operations::{
    classify_platform_api_operation, DeferredEventPushOperation, EnginePingResponse,
    EngineStatusSnapshot, ExcludedAsyncJobOperation, IpcActorContext, IpcOperation,
    IpcResponseEnvelope, IpcShutdownMode, IpcWireRequestEnvelope, PlatformApiDisposition,
};
use crate::protocol::safe_error::{
    project_app_error_to_wire, IpcErrorCategory, IpcErrorCode, IpcSafeErrorEnvelope,
};
use crate::protocol::version::{negotiate_version, ProtocolVersion, CURRENT_PROTOCOL_VERSION};
use crate::protocol::IpcClientKind;

#[derive(Debug, Clone)]
pub struct DispatchResult {
    pub response: IpcResponseEnvelope,
    pub should_close: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectIdParams {
    project_id: ProjectId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionalProjectIdParams {
    #[serde(default)]
    project_id: Option<ProjectId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessArtifactParams {
    project_id: ProjectId,
    relative_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotIdParams {
    snapshot_id: HarnessSnapshotId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeIdParams {
    change_id: ChangeRequestId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAuditEventsParams {
    #[serde(default)]
    project_id: Option<ProjectId>,
    limit: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphDefinitionParams {
    project_id: ProjectId,
    relative_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphRunIdParams {
    run_id: GraphRunId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GetToolParams {
    tool_id: String,
    version: String,
    #[serde(default)]
    project_id: Option<ProjectId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderProfileParams {
    profile_id: String,
    #[serde(default)]
    project_id: Option<ProjectId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PollEventsParams {
    #[serde(default)]
    project_id: Option<ProjectId>,
    after_seq: i64,
    limit: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MissionIdParams {
    mission_id: MissionId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskIdParams {
    task_id: TaskId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalIdStrParams {
    approval_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionalProjectMissionParams {
    #[serde(default)]
    project_id: Option<ProjectId>,
    #[serde(default)]
    mission_id: Option<MissionId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionalMissionTaskParams {
    #[serde(default)]
    mission_id: Option<MissionId>,
    #[serde(default)]
    task_id: Option<TaskId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionalProjectMissionTaskParams {
    #[serde(default)]
    project_id: Option<ProjectId>,
    #[serde(default)]
    mission_id: Option<MissionId>,
    #[serde(default)]
    task_id: Option<TaskId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionalMissionIdParams {
    #[serde(default)]
    mission_id: Option<MissionId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SequentialExecIdParams {
    exec_id: SequentialExecId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessExecutionIdParams {
    proc_id: ProcessExecutionId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AsyncJobIdParams {
    job_id: AsyncJobId,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GitDiffParams {
    project_id: ProjectId,
    #[serde(default)]
    staged: bool,
    #[serde(default)]
    files: Vec<String>,
}

pub enum PreParsedWireOp {
    Operation(IpcOperation),
    ExcludedAsyncJob,
    DeferredEventPush,
}

pub fn map_daemon_state(state: DaemonState) -> IpcDaemonState {
    match state {
        DaemonState::Starting => IpcDaemonState::Starting,
        DaemonState::Recovering => IpcDaemonState::Recovering,
        DaemonState::Ready => IpcDaemonState::Ready,
        DaemonState::Draining => IpcDaemonState::Draining,
        DaemonState::Stopped => IpcDaemonState::Stopped,
        DaemonState::FailedClosed => IpcDaemonState::FailedClosed,
    }
}

/// Pure wire dispatcher translating validated frames into Control-Plane or `PlatformApi` calls.
pub struct IpcDispatcher;

impl IpcDispatcher {
    pub fn decode_envelope(raw: &[u8]) -> Result<IpcWireRequestEnvelope, IpcSafeErrorEnvelope> {
        serde_json::from_slice::<IpcWireRequestEnvelope>(raw).map_err(|_| {
            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Protocol,
                IpcErrorCode::IpcMalformedFrame,
                false,
                false,
                None,
            )
        })
    }

    pub fn bind_actor(
        actor: IpcActorContext,
        client_kind: IpcClientKind,
    ) -> Result<ActorRef, IpcSafeErrorEnvelope> {
        match (actor, client_kind) {
            (IpcActorContext::CliUser, IpcClientKind::Cli) => Ok(ActorRef::CliUser),
            (IpcActorContext::GuiUser, IpcClientKind::Desktop) => Ok(ActorRef::GuiUser),
            _ => Err(IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Security,
                IpcErrorCode::IpcAuthenticationFailed,
                false,
                false,
                None,
            )),
        }
    }

    /// Validates wire envelope protocol version compatibility, `CorrelationId` syntax,
    /// and actor-to-client-kind anti-spoofing binding in one shared path (used by both normal
    /// dispatch and `EngineShutdown` handling).
    pub fn validate_wire_envelope_header(
        protocol_version: ProtocolVersion,
        correlation_id: &str,
        actor: IpcActorContext,
        client_kind: IpcClientKind,
    ) -> Result<(CorrelationId, ActorRef), IpcSafeErrorEnvelope> {
        if negotiate_version(CURRENT_PROTOCOL_VERSION, protocol_version).is_none() {
            return Err(IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Protocol,
                IpcErrorCode::IpcProtocolVersionMismatch,
                false,
                false,
                None,
            ));
        }
        let parsed_corr = CorrelationId::parse(correlation_id).map_err(|_| {
            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Protocol,
                IpcErrorCode::IpcMalformedFrame,
                false,
                false,
                None,
            )
        })?;
        let actor_ref = Self::bind_actor(actor, client_kind)?;
        Ok((parsed_corr, actor_ref))
    }

    /// Dispatches a single authenticated non-shutdown request envelope against control/admission/PlatformApi.
    /// `EngineShutdown` is handled at the transport layer (`server.rs`) so it owns the
    /// `ShutdownAckBarrierGuard` and linearized ACK + receipt protocol.
    pub fn dispatch_authenticated_non_shutdown(
        wire: IpcWireRequestEnvelope,
        tier: ConnectionTier,
        client_kind: IpcClientKind,
        authenticated_client_id: &str,
        uptime_ms: u64,
        control: &Arc<dyn DaemonControlHandle>,
        admission: &ServerAdmissionController,
    ) -> DispatchResult {
        let req_id = wire.request_id.clone();
        let corr_id = wire.correlation_id.clone();

        let (parsed_corr, actor_ref) = match Self::validate_wire_envelope_header(
            wire.protocol_version,
            &wire.correlation_id,
            wire.actor,
            client_kind,
        ) {
            Ok(v) => v,
            Err(safe_err) => {
                return DispatchResult {
                    response: IpcResponseEnvelope::err(req_id, corr_id, safe_err),
                    should_close: true,
                };
            }
        };

        let op_str = wire.operation.as_str();
        let op = match classify_wire_operation(op_str) {
            Some(PreParsedWireOp::ExcludedAsyncJob) => {
                if tier == ConnectionTier::ControlPlaneOnly {
                    return DispatchResult {
                        response: IpcResponseEnvelope::err(
                            req_id,
                            corr_id,
                            IpcSafeErrorEnvelope::server_busy(),
                        ),
                        should_close: true,
                    };
                }
                return DispatchResult {
                    response: IpcResponseEnvelope::err(
                        req_id,
                        corr_id,
                        IpcSafeErrorEnvelope::async_job_api_required(),
                    ),
                    should_close: false,
                };
            }
            Some(PreParsedWireOp::DeferredEventPush) => {
                if tier == ConnectionTier::ControlPlaneOnly {
                    return DispatchResult {
                        response: IpcResponseEnvelope::err(
                            req_id,
                            corr_id,
                            IpcSafeErrorEnvelope::server_busy(),
                        ),
                        should_close: true,
                    };
                }
                return DispatchResult {
                    response: IpcResponseEnvelope::err(
                        req_id,
                        corr_id,
                        IpcSafeErrorEnvelope::from_fixed(
                            IpcErrorCategory::UnsupportedOperation,
                            IpcErrorCode::IpcUnsupportedCapability,
                            false,
                            false,
                            None,
                        ),
                    ),
                    should_close: false,
                };
            }
            Some(PreParsedWireOp::Operation(op)) => op,
            None => {
                return DispatchResult {
                    response: IpcResponseEnvelope::err(
                        req_id,
                        corr_id,
                        IpcSafeErrorEnvelope::from_fixed(
                            IpcErrorCategory::Protocol,
                            IpcErrorCode::IpcMalformedFrame,
                            false,
                            false,
                            None,
                        ),
                    ),
                    should_close: true,
                };
            }
        };

        if op.is_control_plane() {
            return Self::dispatch_control_non_shutdown(
                op,
                req_id,
                corr_id,
                wire.payload,
                uptime_ms,
                control,
                admission,
            );
        }

        // ControlPlaneOnly slots are reserved exclusively for Control-Plane ops (anti-squatting).
        if tier == ConnectionTier::ControlPlaneOnly {
            return DispatchResult {
                response: IpcResponseEnvelope::err(
                    req_id,
                    corr_id,
                    IpcSafeErrorEnvelope::server_busy(),
                ),
                should_close: true,
            };
        }

        // Reject normal PlatformApi ops when stop_and_cleanup Step 1 closed normal dispatch gate.
        if admission.is_normal_dispatch_gate_closed() {
            return DispatchResult {
                response: IpcResponseEnvelope::err(
                    req_id,
                    corr_id,
                    IpcSafeErrorEnvelope::from_fixed(
                        IpcErrorCategory::Conflict,
                        IpcErrorCode::EngineDraining,
                        false,
                        false,
                        None,
                    ),
                ),
                should_close: false,
            };
        }

        // Admission order: General(16) -> Heavy(2) if heavy -> DaemonControlHandle::try_admit_work()
        let _general_permit = match admission.general_limiter().try_acquire() {
            Ok(p) => p,
            Err(busy) => {
                return DispatchResult {
                    response: IpcResponseEnvelope::err(req_id, corr_id, busy.to_wire_envelope()),
                    should_close: false,
                };
            }
        };

        let _heavy_permit = if op.requires_heavy_admission() {
            match admission.heavy_limiter().try_acquire() {
                Ok(p) => Some(p),
                Err(busy) => {
                    return DispatchResult {
                        response: IpcResponseEnvelope::err(
                            req_id,
                            corr_id,
                            busy.to_wire_envelope(),
                        ),
                        should_close: false,
                    };
                }
            }
        } else {
            None
        };

        let _work_guard = match control.try_admit_work() {
            Ok(g) => g,
            Err(err) => {
                control.notify_if_fatal_fencing(&err);
                return DispatchResult {
                    response: IpcResponseEnvelope::err(
                        req_id,
                        corr_id,
                        project_app_error_to_wire(&err),
                    ),
                    should_close: false,
                };
            }
        };

        let idempotency_key =
            wire.idempotency_key
                .and_then(|k| if k.trim().is_empty() { None } else { Some(k) });

        let ctx = RequestContext {
            correlation_id: parsed_corr,
            actor: actor_ref,
            client_id: authenticated_client_id.to_string(),
            idempotency_key,
        };

        let api = control.platform_api();
        let res = Self::dispatch_platform_api_63(op, &ctx, wire.payload, &*api);
        let response = match res {
            Ok(payload_val) => IpcResponseEnvelope::ok(req_id, corr_id, payload_val),
            Err(err) => {
                control.notify_if_fatal_fencing(&err);
                IpcResponseEnvelope::err(req_id, corr_id, project_app_error_to_wire(&err))
            }
        };
        DispatchResult {
            response,
            should_close: false,
        }
    }

    fn dispatch_control_non_shutdown(
        op: IpcOperation,
        req_id: String,
        corr_id: String,
        payload: serde_json::Value,
        uptime_ms: u64,
        control: &Arc<dyn DaemonControlHandle>,
        admission: &ServerAdmissionController,
    ) -> DispatchResult {
        let _ctl_slot = match admission.try_acquire_control_slot() {
            Ok(g) => g,
            Err(_) => {
                return DispatchResult {
                    response: IpcResponseEnvelope::err(
                        req_id,
                        corr_id,
                        IpcSafeErrorEnvelope::server_busy(),
                    ),
                    should_close: false,
                };
            }
        };

        if let Err(safe) = decode_params::<EmptyParams>(payload) {
            return DispatchResult {
                response: IpcResponseEnvelope::err(req_id, corr_id, safe),
                should_close: false,
            };
        }

        let snap = control.status_snapshot();
        if !matches!(snap.state, DaemonState::Ready | DaemonState::Draining) {
            return DispatchResult {
                response: IpcResponseEnvelope::err(
                    req_id,
                    corr_id,
                    IpcSafeErrorEnvelope::from_fixed(
                        IpcErrorCategory::Conflict,
                        IpcErrorCode::EngineDraining,
                        false,
                        false,
                        None,
                    ),
                ),
                should_close: false,
            };
        }

        let response = match op {
            IpcOperation::EnginePing => {
                let body = EnginePingResponse {
                    instance_id: snap.instance_id,
                    daemon_state: map_daemon_state(snap.state),
                    uptime_ms,
                };
                serialize_ok_envelope(req_id, corr_id, &body)
            }
            IpcOperation::EngineStatus => match control.latest_event_seq() {
                Ok(latest_event_seq) => {
                    let body = EngineStatusSnapshot {
                        instance_id: snap.instance_id,
                        profile_hash: snap.profile_hash,
                        daemon_state: map_daemon_state(snap.state),
                        shutdown_phase: format!("{:?}", snap.shutdown_phase),
                        pid: snap.pid,
                        singleton_fencing_token: control.singleton_fencing_token(),
                        latest_event_seq,
                        active_heavy_ops: admission.heavy_limiter().active_permits(),
                    };
                    serialize_ok_envelope(req_id, corr_id, &body)
                }
                Err(err) => {
                    control.notify_if_fatal_fencing(&err);
                    IpcResponseEnvelope::err(req_id, corr_id, project_app_error_to_wire(&err))
                }
            },
            _ => IpcResponseEnvelope::err(
                req_id,
                corr_id,
                IpcSafeErrorEnvelope::from_fixed(
                    IpcErrorCategory::Protocol,
                    IpcErrorCode::IpcMalformedFrame,
                    false,
                    false,
                    None,
                ),
            ),
        };
        DispatchResult {
            response,
            should_close: false,
        }
    }

    pub fn parse_shutdown_mode(
        payload: serde_json::Value,
    ) -> Result<IpcShutdownMode, IpcSafeErrorEnvelope> {
        decode_params::<IpcShutdownMode>(payload)
    }

    /// Exhaustive 1:1 dispatch across all 63 Unary v1 `PlatformApi` operations (`service.rs:61-411`).
    pub fn dispatch_platform_api_63(
        op: IpcOperation,
        ctx: &RequestContext,
        payload: serde_json::Value,
        api: &dyn PlatformApi,
    ) -> Result<serde_json::Value, AppError> {
        match op {
            IpcOperation::GetPlatformInfo => {
                decode_domain_params::<EmptyParams>(payload)?;
                to_json_value(&api.get_platform_info(ctx)?)
            }
            IpcOperation::GetStorageStatus => {
                decode_domain_params::<EmptyParams>(payload)?;
                to_json_value(&api.get_storage_status(ctx)?)
            }
            IpcOperation::RegisterProject => {
                let req: RegisterProjectRequest = decode_domain_params(payload)?;
                to_json_value(&api.register_project(ctx, req)?)
            }
            IpcOperation::ListProjects => {
                decode_domain_params::<EmptyParams>(payload)?;
                to_json_value(&api.list_projects(ctx)?)
            }
            IpcOperation::GetProject => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_project(ctx, &p.project_id)?)
            }
            IpcOperation::UpdateProjectMetadata => {
                let req: UpdateProjectMetadataRequest = decode_domain_params(payload)?;
                to_json_value(&api.update_project_metadata(ctx, req)?)
            }
            IpcOperation::ArchiveProject => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.archive_project(ctx, &p.project_id)?)
            }
            IpcOperation::ReactivateProject => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.reactivate_project(ctx, &p.project_id)?)
            }
            IpcOperation::ScanProjectHarness => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.scan_project_harness(ctx, &p.project_id)?)
            }
            IpcOperation::GetHarnessOverview => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_harness_overview(ctx, &p.project_id)?)
            }
            IpcOperation::ListHarnessArtifacts => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_harness_artifacts(ctx, &p.project_id)?)
            }
            IpcOperation::GetHarnessArtifact => {
                let p: HarnessArtifactParams = decode_domain_params(payload)?;
                to_json_value(&api.get_harness_artifact(ctx, &p.project_id, &p.relative_path)?)
            }
            IpcOperation::ValidateHarness => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.validate_harness(ctx, &p.project_id)?)
            }
            IpcOperation::GetHarnessSnapshot => {
                let p: SnapshotIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_harness_snapshot(ctx, &p.snapshot_id)?)
            }
            IpcOperation::CreateHarnessChangeRequest => {
                let req: CreateChangeRequestInput = decode_domain_params(payload)?;
                to_json_value(&api.create_harness_change_request(ctx, req)?)
            }
            IpcOperation::GetHarnessChangeRequest => {
                let p: ChangeIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_harness_change_request(ctx, &p.change_id)?)
            }
            IpcOperation::ListHarnessChangeRequests => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_harness_change_requests(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::SetChangePlan => {
                let req: SetChangePlanInput = decode_domain_params(payload)?;
                to_json_value(&api.set_change_plan(ctx, req)?)
            }
            IpcOperation::GetChangePlanDiff => {
                let p: ChangeIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_change_plan_diff(ctx, &p.change_id)?)
            }
            IpcOperation::ValidateHarnessChangeRequest => {
                let p: ChangeIdParams = decode_domain_params(payload)?;
                to_json_value(&api.validate_harness_change_request(ctx, &p.change_id)?)
            }
            IpcOperation::GrantApproval => {
                let cmd: GrantApprovalCommand = decode_domain_params(payload)?;
                to_json_value(&api.grant_approval(ctx, cmd)?)
            }
            IpcOperation::DenyApproval => {
                let cmd: DenyApprovalCommand = decode_domain_params(payload)?;
                to_json_value(&api.deny_approval(ctx, cmd)?)
            }
            IpcOperation::ApplyApprovedHarnessChange => {
                let p: ChangeIdParams = decode_domain_params(payload)?;
                to_json_value(&api.apply_approved_harness_change(ctx, &p.change_id)?)
            }
            IpcOperation::CreateRollbackChangeRequest => {
                let req: CreateRollbackRequestInput = decode_domain_params(payload)?;
                to_json_value(&api.create_rollback_change_request(ctx, req)?)
            }
            IpcOperation::GetChangeApplyStatus => {
                let p: ChangeIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_change_apply_status(ctx, &p.change_id)?)
            }
            IpcOperation::InspectHarnessRecovery => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.inspect_harness_recovery(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::RecoverHarnessChange => {
                let p: ChangeIdParams = decode_domain_params(payload)?;
                to_json_value(&api.recover_harness_change(ctx, &p.change_id)?)
            }
            IpcOperation::ListAuditEvents => {
                let p: ListAuditEventsParams = decode_domain_params(payload)?;
                to_json_value(&api.list_audit_events(ctx, p.project_id.as_ref(), p.limit)?)
            }
            IpcOperation::ListGraphDefinitions => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_graph_definitions(ctx, &p.project_id)?)
            }
            IpcOperation::GetGraphDefinition => {
                let p: GraphDefinitionParams = decode_domain_params(payload)?;
                to_json_value(&api.get_graph_definition(ctx, &p.project_id, &p.relative_path)?)
            }
            IpcOperation::ValidateGraphDefinition => {
                let req: ValidateGraphInput = decode_domain_params(payload)?;
                to_json_value(&api.validate_graph_definition(ctx, req)?)
            }
            IpcOperation::GetGraphRun => {
                let p: GraphRunIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_graph_run(ctx, &p.run_id)?)
            }
            IpcOperation::ListGraphRuns => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_graph_runs(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::CancelGraphRun => {
                let p: GraphRunIdParams = decode_domain_params(payload)?;
                to_json_value(&api.cancel_graph_run(ctx, &p.run_id)?)
            }
            IpcOperation::InspectGraphRecovery => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.inspect_graph_recovery(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::RegisterTool => {
                let req: RegisterToolInput = decode_domain_params(payload)?;
                to_json_value(&api.register_tool(ctx, req)?)
            }
            IpcOperation::ListTools => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_tools(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::GetTool => {
                let p: GetToolParams = decode_domain_params(payload)?;
                to_json_value(&api.get_tool(ctx, &p.tool_id, &p.version, p.project_id.as_ref())?)
            }
            IpcOperation::ValidateToolDefinition => {
                let req: RegisterToolInput = decode_domain_params(payload)?;
                to_json_value(&api.validate_tool_definition(ctx, req)?)
            }
            IpcOperation::SetToolAvailability => {
                let req: SetToolAvailabilityInput = decode_domain_params(payload)?;
                to_json_value(&api.set_tool_availability(ctx, req)?)
            }
            IpcOperation::RegisterProviderProfile => {
                let req: RegisterProviderProfileInput = decode_domain_params(payload)?;
                to_json_value(&api.register_provider_profile(ctx, req)?)
            }
            IpcOperation::ListProviderProfiles => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_provider_profiles(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::GetProviderProfile => {
                let p: ProviderProfileParams = decode_domain_params(payload)?;
                to_json_value(&api.get_provider_profile(
                    ctx,
                    &p.profile_id,
                    p.project_id.as_ref(),
                )?)
            }
            IpcOperation::ValidateProviderProfile => {
                let p: ProviderProfileParams = decode_domain_params(payload)?;
                to_json_value(&api.validate_provider_profile(
                    ctx,
                    &p.profile_id,
                    p.project_id.as_ref(),
                )?)
            }
            IpcOperation::PollEvents => {
                let p: PollEventsParams = decode_domain_params(payload)?;
                to_json_value(&api.poll_events(ctx, p.project_id.as_ref(), p.after_seq, p.limit)?)
            }
            IpcOperation::CreateMission => {
                let req: CreateMissionInput = decode_domain_params(payload)?;
                to_json_value(&api.create_mission(ctx, req)?)
            }
            IpcOperation::ListMissions => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_missions(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::GetMission => {
                let p: MissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_mission(ctx, &p.mission_id)?)
            }
            IpcOperation::UpdateMission => {
                let req: UpdateMissionInput = decode_domain_params(payload)?;
                to_json_value(&api.update_mission(ctx, req)?)
            }
            IpcOperation::ValidateMissionPlan => {
                let p: MissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.validate_mission_plan(ctx, &p.mission_id)?)
            }
            IpcOperation::PauseMission => {
                let p: MissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.pause_mission(ctx, &p.mission_id)?)
            }
            IpcOperation::CancelMission => {
                let p: MissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.cancel_mission(ctx, &p.mission_id)?)
            }
            IpcOperation::InspectMissionRecovery => {
                let p: OptionalProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.inspect_mission_recovery(ctx, p.project_id.as_ref())?)
            }
            IpcOperation::CreateTask => {
                let req: CreateTaskInput = decode_domain_params(payload)?;
                to_json_value(&api.create_task(ctx, req)?)
            }
            IpcOperation::ListTasks => {
                let p: MissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_tasks(ctx, &p.mission_id)?)
            }
            IpcOperation::GetTask => {
                let p: TaskIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_task(ctx, &p.task_id)?)
            }
            IpcOperation::UpdateTask => {
                let req: UpdateTaskInput = decode_domain_params(payload)?;
                to_json_value(&api.update_task(ctx, req)?)
            }
            IpcOperation::ReorderTasks => {
                let req: ReorderTasksInput = decode_domain_params(payload)?;
                to_json_value(&api.reorder_tasks(ctx, req)?)
            }
            IpcOperation::BindTaskGraph => {
                let req: BindTaskGraphInput = decode_domain_params(payload)?;
                to_json_value(&api.bind_task_graph(ctx, req)?)
            }
            IpcOperation::ListTaskAttempts => {
                let p: TaskIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_task_attempts(ctx, &p.task_id)?)
            }
            IpcOperation::GetLoopStatus => {
                let p: MissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_loop_status(ctx, &p.mission_id)?)
            }
            IpcOperation::ListLoopEvaluations => {
                let p: MissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_loop_evaluations(ctx, &p.mission_id)?)
            }
            IpcOperation::InspectRetrySafety => {
                let p: TaskIdParams = decode_domain_params(payload)?;
                to_json_value(&api.inspect_retry_safety(ctx, &p.task_id)?)
            }
            IpcOperation::OnboardProjectHarness => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.onboard_project_harness(ctx, &p.project_id)?)
            }
            IpcOperation::SelectActiveProject => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.select_active_project(ctx, &p.project_id)?)
            }
            IpcOperation::GetActiveProject => {
                decode_domain_params::<EmptyParams>(payload)?;
                to_json_value(&api.get_active_project(ctx)?)
            }
            IpcOperation::GetProjectExecutionConfig => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_project_execution_config(ctx, &p.project_id)?)
            }
            IpcOperation::UpdateProjectExecutionConfig => {
                let req: UpdateProjectExecutionConfigInput = decode_domain_params(payload)?;
                to_json_value(&api.update_project_execution_config(ctx, req)?)
            }
            IpcOperation::ListSourceApprovals => {
                let p: OptionalProjectMissionParams = decode_domain_params(payload)?;
                to_json_value(&api.list_source_approvals(
                    ctx,
                    p.project_id.as_ref(),
                    p.mission_id.as_ref(),
                )?)
            }
            IpcOperation::GetSourceApproval => {
                let p: ApprovalIdStrParams = decode_domain_params(payload)?;
                to_json_value(&api.get_source_approval(ctx, &p.approval_id)?)
            }
            IpcOperation::ApproveSourceOperation => {
                let req: ApproveSourceOperationInput = decode_domain_params(payload)?;
                to_json_value(&api.approve_source_operation(ctx, req)?)
            }
            IpcOperation::DenySourceOperation => {
                let req: DenySourceOperationInput = decode_domain_params(payload)?;
                to_json_value(&api.deny_source_operation(ctx, req)?)
            }
            IpcOperation::ListSequentialTaskRuns => {
                let p: OptionalMissionTaskParams = decode_domain_params(payload)?;
                to_json_value(&api.list_sequential_task_runs(
                    ctx,
                    p.mission_id.as_ref(),
                    p.task_id.as_ref(),
                )?)
            }
            IpcOperation::GetSequentialTaskRun => {
                let p: SequentialExecIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_sequential_task_run(ctx, &p.exec_id)?)
            }
            IpcOperation::ListProcessExecutions => {
                let p: OptionalProjectMissionTaskParams = decode_domain_params(payload)?;
                to_json_value(&api.list_process_executions(
                    ctx,
                    p.project_id.as_ref(),
                    p.mission_id.as_ref(),
                    p.task_id.as_ref(),
                )?)
            }
            IpcOperation::GetProcessExecution => {
                let p: ProcessExecutionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_process_execution(ctx, &p.proc_id)?)
            }
            IpcOperation::GitInspectRepo => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.git_inspect_repo(ctx, &p.project_id)?)
            }
            IpcOperation::GitStatus => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.git_status(ctx, &p.project_id)?)
            }
            IpcOperation::GitDiff => {
                let p: GitDiffParams = decode_domain_params(payload)?;
                to_json_value(&api.git_diff(ctx, &p.project_id, p.staged, p.files)?)
            }
            IpcOperation::GitStageFiles => {
                let req: GitStageFilesInput = decode_domain_params(payload)?;
                to_json_value(&api.git_stage_files(ctx, req)?)
            }
            IpcOperation::RequestGitCommitApproval => {
                let req: RequestGitCommitApprovalInput = decode_domain_params(payload)?;
                to_json_value(&api.request_git_commit_approval(ctx, req)?)
            }
            IpcOperation::ExecuteApprovedGitCommit => {
                let req: ExecuteApprovedGitCommitInput = decode_domain_params(payload)?;
                to_json_value(&api.execute_approved_git_commit(ctx, req)?)
            }
            IpcOperation::ListGitCommits => {
                let p: ProjectIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_git_commits(ctx, &p.project_id)?)
            }
            IpcOperation::StartAsyncJob => {
                let req: StartAsyncJobInput = decode_domain_params(payload)?;
                to_json_value(&api.start_async_job(ctx, req)?)
            }
            IpcOperation::GetAsyncJob => {
                let p: AsyncJobIdParams = decode_domain_params(payload)?;
                to_json_value(&api.get_async_job(ctx, &p.job_id)?)
            }
            IpcOperation::ListAsyncJobs => {
                let p: OptionalMissionIdParams = decode_domain_params(payload)?;
                to_json_value(&api.list_async_jobs(ctx, p.mission_id.as_ref())?)
            }
            IpcOperation::ReadAsyncJobOutput => {
                let p: AsyncJobIdParams = decode_domain_params(payload)?;
                to_json_value(&api.read_async_job_output(ctx, &p.job_id)?)
            }
            IpcOperation::CancelAsyncJob => {
                let p: AsyncJobIdParams = decode_domain_params(payload)?;
                to_json_value(&api.cancel_async_job(ctx, &p.job_id)?)
            }
            IpcOperation::EnginePing
            | IpcOperation::EngineStatus
            | IpcOperation::EngineShutdown => Err(AppError::Domain {
                message: "control-plane operation cannot enter PlatformApi dispatcher".to_string(),
            }),
        }
    }
}

pub fn classify_wire_operation(raw: &str) -> Option<PreParsedWireOp> {
    if let Some(op) = IpcOperation::parse_wire_name(raw) {
        return Some(PreParsedWireOp::Operation(op));
    }
    match classify_platform_api_operation(raw) {
        Some(PlatformApiDisposition::AsyncJobApiRequired(_)) => {
            Some(PreParsedWireOp::ExcludedAsyncJob)
        }
        Some(PlatformApiDisposition::UnaryV1(op)) => Some(PreParsedWireOp::Operation(op)),
        None => {
            if DeferredEventPushOperation::parse_wire_name(raw).is_some() {
                Some(PreParsedWireOp::DeferredEventPush)
            } else {
                let _ = ExcludedAsyncJobOperation::ALL;
                None
            }
        }
    }
}

fn decode_params<T: DeserializeOwned>(
    payload: serde_json::Value,
) -> Result<T, IpcSafeErrorEnvelope> {
    serde_json::from_value(payload).map_err(|_| {
        IpcSafeErrorEnvelope::from_fixed(
            IpcErrorCategory::ValidationFailed,
            IpcErrorCode::ValidationFailed,
            false,
            false,
            None,
        )
    })
}

fn decode_domain_params<T: DeserializeOwned>(payload: serde_json::Value) -> Result<T, AppError> {
    serde_json::from_value(payload).map_err(|err| AppError::ValidationFailed {
        message: format!("invalid IPC request payload: {err}"),
        diagnostics: Vec::new(),
    })
}

fn to_json_value<T: Serialize>(v: &T) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(v).map_err(|err| AppError::Domain {
        message: format!("failed serializing IPC response payload: {err}"),
    })
}

fn serialize_ok_envelope<T: Serialize>(
    req_id: String,
    corr_id: String,
    v: &T,
) -> IpcResponseEnvelope {
    match serde_json::to_value(v) {
        Ok(val) => IpcResponseEnvelope::ok(req_id, corr_id, val),
        Err(_) => IpcResponseEnvelope::err(
            req_id,
            corr_id,
            IpcSafeErrorEnvelope::from_fixed(
                IpcErrorCategory::Domain,
                IpcErrorCode::DomainError,
                false,
                false,
                None,
            ),
        ),
    }
}
