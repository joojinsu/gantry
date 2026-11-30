use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use gantry_app::daemon::DaemonControlEvent;
use gantry_app::{
    AppError, AppResult, ClockPort, DaemonBootContext, DaemonConfig, DaemonControlHandle,
    DaemonMode, DaemonState, DaemonTransportHook, ExecutionLockInfo, OsSingletonGuard,
    OsSingletonPort, OwnedDaemonSession, PlatformApi, ProcessLiveness, ProfileIdentityRef,
    RenewedLockInfo, ShutdownMode, SingletonAcquireOutcome, StoragePort, StorageStatus,
    VerifiedDeadOwnerProof, SINGLETON_LOCK_KEY, SINGLETON_RELEASED_OWNER_PREFIX,
};
use gantry_domain::{
    ApprovalRequestId, ChangeItemId, ChangeRequestId, ChangeRequestStatus, GraphRunId,
    GraphRunStatus, HarnessSnapshotId, MissionId, NodeExecutionId, NodeExecutionStatus, ProjectId,
    ProjectStatus, ScanId, TaskId, UtcTimestamp, ValidationReportId, ValidationStatus,
};
use gantry_graph::{AgentProviderProfile, ProviderAvailability, ToolAvailability, ToolDefinition};

// Mock implementations live strictly inside `tests/`.

struct VirtualClock(Mutex<UtcTimestamp>);

impl VirtualClock {
    fn new(start: UtcTimestamp) -> Self {
        Self(Mutex::new(start))
    }

    fn advance_secs(&self, secs: i64) {
        let mut g = self.0.lock().unwrap();
        *g = UtcTimestamp::from_datetime(g.as_datetime() + ChronoDuration::seconds(secs));
    }
}

impl ClockPort for VirtualClock {
    fn now_utc(&self) -> UtcTimestamp {
        *self.0.lock().unwrap()
    }
}

struct MockOsPort {
    outcome_busy: AtomicBool,
    released_count: Arc<AtomicUsize>,
    liveness: ProcessLiveness,
}

struct MockOsGuard {
    hash: String,
    path: PathBuf,
    released_count: Arc<AtomicUsize>,
    done: bool,
}

impl OsSingletonGuard for MockOsGuard {
    fn profile_hash(&self) -> &str {
        &self.hash
    }
    fn lock_file_path(&self) -> &Path {
        &self.path
    }
    fn release(mut self: Box<Self>) -> AppResult<()> {
        if !self.done {
            self.done = true;
            self.released_count.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

impl Drop for MockOsGuard {
    fn drop(&mut self) {
        if !self.done {
            self.done = true;
            self.released_count.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl OsSingletonPort for MockOsPort {
    fn acquire_profile_singleton(
        &self,
        identity: &ProfileIdentityRef,
        _instance_id: &str,
        _pid: u32,
    ) -> AppResult<SingletonAcquireOutcome> {
        if self.outcome_busy.load(Ordering::SeqCst) {
            Ok(SingletonAcquireOutcome::AlreadyHeldByLiveDaemon)
        } else {
            Ok(SingletonAcquireOutcome::Acquired {
                guard: Box::new(MockOsGuard {
                    hash: identity.profile_hash.clone(),
                    path: identity.lock_file_path.clone(),
                    released_count: Arc::clone(&self.released_count),
                    done: false,
                }),
                prior_abandoned_crash: false,
            })
        }
    }

    fn verify_process_liveness(
        &self,
        _pid: u32,
        _started_at_unix_ms: Option<i64>,
    ) -> ProcessLiveness {
        self.liveness
    }
}

struct RecordingTransport {
    events: Mutex<Vec<&'static str>>,
    fail_bind: AtomicBool,
    fail_serve: AtomicBool,
    is_serving: AtomicBool,
    cleanups: AtomicUsize,
}

impl RecordingTransport {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            fail_bind: AtomicBool::new(false),
            fail_serve: AtomicBool::new(false),
            is_serving: AtomicBool::new(false),
            cleanups: AtomicUsize::new(0),
        }
    }
}

impl DaemonTransportHook for RecordingTransport {
    fn bind_endpoint(&self, _ctx: &DaemonBootContext) -> AppResult<()> {
        self.events.lock().unwrap().push("bind_endpoint");
        if self.fail_bind.load(Ordering::SeqCst) {
            return Err(AppError::Conflict {
                kind: "PIPE_ENDPOINT_CONFLICT".into(),
                message: "simulated bind failure".into(),
            });
        }
        Ok(())
    }

    fn start_serving(&self, _control: Arc<dyn DaemonControlHandle>) -> AppResult<()> {
        self.events.lock().unwrap().push("start_serving");
        if self.fail_serve.load(Ordering::SeqCst) {
            return Err(AppError::Configuration {
                message: "simulated start_serving failure".into(),
            });
        }
        self.is_serving.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn begin_draining(&self) {
        self.events.lock().unwrap().push("begin_draining");
    }

    fn resume_ready(&self) {
        self.events.lock().unwrap().push("resume_ready");
    }

    fn stop_and_cleanup(&self) {
        self.events.lock().unwrap().push("stop_and_cleanup");
        self.cleanups.fetch_add(1, Ordering::SeqCst);
        self.is_serving.store(false, Ordering::SeqCst);
    }
}

struct MockStorage {
    locks: Mutex<HashMap<String, ExecutionLockInfo>>,
    fail_renew_after: Mutex<Option<usize>>,
    renew_calls: AtomicUsize,
    release_singleton_calls: AtomicUsize,
}

impl MockStorage {
    fn new() -> Self {
        Self {
            locks: Mutex::new(HashMap::new()),
            fail_renew_after: Mutex::new(None),
            renew_calls: AtomicUsize::new(0),
            release_singleton_calls: AtomicUsize::new(0),
        }
    }
}

// Minimal StoragePort implementation ONLY exercising daemon singleton + recovery lock APIs.
impl StoragePort for MockStorage {
    fn get_storage_status(&self) -> AppResult<StorageStatus> {
        unimplemented!()
    }
    fn insert_project(
        &self,
        _: &gantry_app::NewProjectRow,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn list_projects(&self) -> AppResult<Vec<gantry_app::ProjectRecord>> {
        unimplemented!()
    }
    fn get_project(&self, _: &ProjectId) -> AppResult<Option<gantry_app::ProjectRecord>> {
        unimplemented!()
    }
    fn update_project_metadata(
        &self,
        _: &ProjectId,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: &str,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn set_project_status(
        &self,
        _: &ProjectId,
        _: ProjectStatus,
        _: &str,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn commit_harness_scan(
        &self,
        _: &gantry_app::CommitScanPayload,
    ) -> AppResult<Vec<gantry_app::HarnessArtifactSummary>> {
        unimplemented!()
    }
    fn record_failed_scan(
        &self,
        _: &ScanId,
        _: &ProjectId,
        _: &str,
        _: &str,
        _: &str,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn list_harness_artifacts(
        &self,
        _: &ProjectId,
    ) -> AppResult<Vec<gantry_app::HarnessArtifactSummary>> {
        unimplemented!()
    }
    fn get_harness_artifact(
        &self,
        _: &ProjectId,
        _: &str,
    ) -> AppResult<Option<gantry_app::HarnessArtifactSummary>> {
        unimplemented!()
    }
    fn get_latest_snapshot(
        &self,
        _: &ProjectId,
    ) -> AppResult<Option<gantry_app::HarnessSnapshotSummary>> {
        unimplemented!()
    }
    fn get_snapshot_by_id(
        &self,
        _: &HarnessSnapshotId,
    ) -> AppResult<Option<gantry_app::HarnessSnapshotSummary>> {
        unimplemented!()
    }
    fn record_baseline_validation(
        &self,
        _: &ValidationReportId,
        _: &ProjectId,
        _: Option<&HarnessSnapshotId>,
        _: ValidationStatus,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn get_latest_baseline_validation(
        &self,
        _: &ProjectId,
    ) -> AppResult<Option<gantry_app::HarnessValidationResult>> {
        unimplemented!()
    }
    fn insert_change_request(
        &self,
        _: &gantry_app::NewChangeRequestRow,
    ) -> AppResult<gantry_app::ChangeRequestSummary> {
        unimplemented!()
    }
    fn get_change_request(
        &self,
        _: &ChangeRequestId,
    ) -> AppResult<Option<gantry_app::ChangeRequestSummary>> {
        unimplemented!()
    }
    fn list_change_requests(
        &self,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::ChangeRequestSummary>> {
        unimplemented!()
    }
    fn replace_change_plan(&self, _: &gantry_app::ReplacePlanPayload) -> AppResult<()> {
        unimplemented!()
    }
    fn list_change_items(
        &self,
        _: &ChangeRequestId,
    ) -> AppResult<Vec<gantry_app::ChangeItemRecord>> {
        unimplemented!()
    }
    fn record_change_validation(&self, _: &gantry_app::NewChangeValidationRow) -> AppResult<()> {
        unimplemented!()
    }
    fn get_latest_change_validation(
        &self,
        _: &ChangeRequestId,
    ) -> AppResult<Option<gantry_app::HarnessValidationResult>> {
        unimplemented!()
    }
    fn create_approval_request(
        &self,
        _: &gantry_app::NewApprovalRequestRow,
    ) -> AppResult<gantry_app::ApprovalRequestRecord> {
        unimplemented!()
    }
    fn list_approvals_for_change(
        &self,
        _: &ChangeRequestId,
    ) -> AppResult<Vec<gantry_app::ApprovalRequestRecord>> {
        unimplemented!()
    }
    fn get_approval_request(
        &self,
        _: &ApprovalRequestId,
    ) -> AppResult<Option<gantry_app::ApprovalRequestRecord>> {
        unimplemented!()
    }
    fn record_approval_decision(
        &self,
        _: &gantry_app::ApprovalDecisionRecord,
        _: gantry_domain::ApprovalRequestStatus,
        _: Option<ChangeRequestStatus>,
        _: &str,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn invalidate_pending_approvals(&self, _: &ChangeRequestId, _: &str) -> AppResult<()> {
        unimplemented!()
    }
    fn acquire_execution_lock(
        &self,
        _: &str,
        _: Option<&ProjectId>,
        _: &str,
        _: i64,
        _: &str,
    ) -> AppResult<i64> {
        unimplemented!()
    }
    fn release_execution_lock(&self, _: &str, _: &str) -> AppResult<()> {
        unimplemented!()
    }
    fn update_change_status(
        &self,
        _: &ChangeRequestId,
        _: ChangeRequestStatus,
        _: Option<bool>,
        _: Option<&str>,
        _: &str,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn update_change_item_apply_state(
        &self,
        _: &ChangeItemId,
        _: gantry_domain::ItemApplyState,
        _: Option<&str>,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn append_change_journal(
        &self,
        _: &ChangeRequestId,
        _: &str,
        _: &str,
        _: &str,
    ) -> AppResult<gantry_app::JournalEntryRecord> {
        unimplemented!()
    }
    fn list_change_journal(
        &self,
        _: &ChangeRequestId,
    ) -> AppResult<Vec<gantry_app::JournalEntryRecord>> {
        unimplemented!()
    }
    fn list_recovery_change_requests(
        &self,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::ChangeRequestSummary>> {
        Ok(vec![])
    }
    fn append_audit_event(
        &self,
        _: &gantry_app::NewAuditEventRow,
    ) -> AppResult<gantry_app::AuditEventRecord> {
        unimplemented!()
    }
    fn list_audit_events(
        &self,
        _: Option<&ProjectId>,
        _: usize,
    ) -> AppResult<Vec<gantry_app::AuditEventRecord>> {
        unimplemented!()
    }
    fn append_event_stream(&self, _: &gantry_app::NewEventStreamRow) -> AppResult<i64> {
        unimplemented!()
    }
    fn poll_event_stream(
        &self,
        _: Option<&ProjectId>,
        _: i64,
        _: usize,
    ) -> AppResult<(Vec<gantry_app::EventEnvelope>, i64)> {
        unimplemented!()
    }
    fn check_or_begin_idempotency(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> AppResult<gantry_app::IdempotencyCheckOutcome> {
        unimplemented!()
    }
    fn complete_idempotency(&self, _: &str, _: &str, _: Option<&str>) -> AppResult<()> {
        unimplemented!()
    }
    fn verify_execution_lock_fencing(&self, _: &str, _: &str, _: i64) -> AppResult<()> {
        Ok(())
    }

    fn get_execution_lock_info(&self, resource_key: &str) -> AppResult<Option<ExecutionLockInfo>> {
        Ok(self.locks.lock().unwrap().get(resource_key).cloned())
    }

    fn list_execution_locks(&self) -> AppResult<Vec<ExecutionLockInfo>> {
        Ok(self.locks.lock().unwrap().values().cloned().collect())
    }

    fn renew_execution_lock(
        &self,
        resource_key: &str,
        owner_id: &str,
        expected_fencing_token: i64,
        ttl_seconds: i64,
        now_utc: &str,
    ) -> AppResult<RenewedLockInfo> {
        let count = self.renew_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(limit) = *self.fail_renew_after.lock().unwrap() {
            if count >= limit {
                return Err(AppError::Conflict {
                    kind: "STALE_FENCING_TOKEN".into(),
                    message: "simulated heartbeat loss".into(),
                });
            }
        }
        let now_ts = UtcTimestamp::parse_rfc3339(now_utc).unwrap();
        let new_exp = UtcTimestamp::from_datetime(
            now_ts.as_datetime() + ChronoDuration::seconds(ttl_seconds),
        )
        .to_rfc3339_utc();
        let mut g = self.locks.lock().unwrap();
        let row = g.get_mut(resource_key).unwrap();
        assert_eq!(row.owner_id, owner_id);
        assert_eq!(row.fencing_token, expected_fencing_token);
        row.heartbeat_at = now_utc.to_string();
        row.expires_at = new_exp.clone();
        Ok(RenewedLockInfo {
            resource_key: resource_key.into(),
            owner_id: owner_id.into(),
            fencing_token: expected_fencing_token,
            heartbeat_at: now_utc.into(),
            expires_at: new_exp,
        })
    }

    fn claim_singleton_lock(
        &self,
        new_owner_id: &str,
        ttl_seconds: i64,
        now_utc: &str,
        proof: Option<&VerifiedDeadOwnerProof>,
    ) -> AppResult<i64> {
        let now_ts = UtcTimestamp::parse_rfc3339(now_utc).unwrap();
        let exp = UtcTimestamp::from_datetime(
            now_ts.as_datetime() + ChronoDuration::seconds(ttl_seconds),
        )
        .to_rfc3339_utc();
        let mut g = self.locks.lock().unwrap();
        let next = match g.get(SINGLETON_LOCK_KEY) {
            None => 1,
            Some(cur) => {
                if !cur.owner_id.starts_with(SINGLETON_RELEASED_OWNER_PREFIX) {
                    let p = proof.ok_or_else(|| AppError::Conflict {
                        kind: "LOCK_CONFLICT".into(),
                        message: "missing proof".into(),
                    })?;
                    assert_eq!(p.expected_owner_id(), cur.owner_id);
                    assert_eq!(p.expected_fencing_token(), cur.fencing_token);
                }
                cur.fencing_token + 1
            }
        };
        g.insert(
            SINGLETON_LOCK_KEY.into(),
            ExecutionLockInfo {
                resource_key: SINGLETON_LOCK_KEY.into(),
                owner_id: new_owner_id.into(),
                fencing_token: next,
                heartbeat_at: now_utc.into(),
                expires_at: exp,
            },
        );
        Ok(next)
    }

    fn release_singleton_lock_in_place(
        &self,
        owner_id: &str,
        expected_fencing_token: i64,
        now_utc: &str,
    ) -> AppResult<()> {
        self.release_singleton_calls.fetch_add(1, Ordering::SeqCst);
        let mut g = self.locks.lock().unwrap();
        if let Some(row) = g.get_mut(SINGLETON_LOCK_KEY) {
            if row.owner_id == owner_id && row.fencing_token == expected_fencing_token {
                row.owner_id = format!("{SINGLETON_RELEASED_OWNER_PREFIX}{owner_id}");
                row.heartbeat_at = now_utc.into();
                row.expires_at = "1970-01-01T00:00:00Z".into();
                return Ok(());
            }
        }
        Err(AppError::Conflict {
            kind: "STALE_FENCING_TOKEN".into(),
            message: "cas mismatch".into(),
        })
    }

    fn insert_graph_run(
        &self,
        _: &gantry_app::NewGraphRunRow,
    ) -> AppResult<gantry_app::GraphRunSummary> {
        unimplemented!()
    }
    fn get_graph_run_snapshot(
        &self,
        _: &GraphRunId,
    ) -> AppResult<Option<gantry_app::GraphRunSnapshotRow>> {
        unimplemented!()
    }
    fn list_graph_runs(
        &self,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::GraphRunSummary>> {
        unimplemented!()
    }
    fn update_graph_run_state(
        &self,
        _: &GraphRunId,
        _: GraphRunStatus,
        _: i64,
        _: &gantry_graph::GraphRunUsage,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<i64>,
        _: &str,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn insert_node_execution(
        &self,
        _: &gantry_app::NewNodeExecutionRow,
    ) -> AppResult<gantry_app::GraphNodeExecutionRecord> {
        unimplemented!()
    }
    fn update_node_execution(
        &self,
        _: &NodeExecutionId,
        _: NodeExecutionStatus,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<u64>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: &str,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn list_node_executions(
        &self,
        _: &GraphRunId,
    ) -> AppResult<Vec<gantry_app::GraphNodeExecutionRecord>> {
        unimplemented!()
    }
    fn insert_tool_invocation(
        &self,
        _: &gantry_app::NewToolInvocationRow,
    ) -> AppResult<gantry_app::ToolInvocationRecord> {
        unimplemented!()
    }
    fn list_tool_invocations(
        &self,
        _: &GraphRunId,
    ) -> AppResult<Vec<gantry_app::ToolInvocationRecord>> {
        unimplemented!()
    }
    fn insert_run_validation_report(
        &self,
        _: &gantry_app::NewRunValidationReportRow,
    ) -> AppResult<()> {
        unimplemented!()
    }
    fn insert_checkpoint(
        &self,
        _: &gantry_app::NewCheckpointRow,
    ) -> AppResult<gantry_app::CheckpointRecord> {
        unimplemented!()
    }
    fn list_checkpoints(&self, _: &GraphRunId) -> AppResult<Vec<gantry_app::CheckpointRecord>> {
        unimplemented!()
    }
    fn append_graph_journal(
        &self,
        _: &GraphRunId,
        _: &str,
        _: &str,
        _: &str,
    ) -> AppResult<gantry_app::JournalEntryRecord> {
        unimplemented!()
    }
    fn list_graph_journal(&self, _: &GraphRunId) -> AppResult<Vec<gantry_app::JournalEntryRecord>> {
        unimplemented!()
    }
    fn create_node_approval_request(
        &self,
        _: &gantry_app::NewNodeApprovalRequestRow,
    ) -> AppResult<gantry_app::ApprovalRequestRecord> {
        unimplemented!()
    }
    fn list_approvals_for_run(
        &self,
        _: &GraphRunId,
    ) -> AppResult<Vec<gantry_app::ApprovalRequestRecord>> {
        unimplemented!()
    }
    fn list_recovery_graph_runs(
        &self,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::GraphRunSummary>> {
        Ok(vec![])
    }
    fn upsert_tool_definition(
        &self,
        _: &ToolDefinition,
        _: bool,
        _: &str,
    ) -> AppResult<(ToolDefinition, String, String)> {
        unimplemented!()
    }
    fn list_tool_definitions(
        &self,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<(ToolDefinition, String, String)>> {
        unimplemented!()
    }
    fn get_tool_definition(
        &self,
        _: &str,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<Option<(ToolDefinition, String, String)>> {
        unimplemented!()
    }
    fn set_tool_availability(
        &self,
        _: &str,
        _: &str,
        _: Option<&ProjectId>,
        _: ToolAvailability,
        _: &str,
    ) -> AppResult<(ToolDefinition, String, String)> {
        unimplemented!()
    }
    fn upsert_provider_profile(
        &self,
        _: &AgentProviderProfile,
        _: bool,
        _: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)> {
        unimplemented!()
    }
    fn list_provider_profiles(
        &self,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<(AgentProviderProfile, String, String)>> {
        unimplemented!()
    }
    fn get_provider_profile(
        &self,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<Option<(AgentProviderProfile, String, String)>> {
        unimplemented!()
    }
    fn set_provider_availability(
        &self,
        _: &str,
        _: Option<&ProjectId>,
        _: ProviderAvailability,
        _: &str,
    ) -> AppResult<(AgentProviderProfile, String, String)> {
        unimplemented!()
    }
    fn insert_mission(
        &self,
        _: &gantry_app::NewMissionRow,
    ) -> AppResult<gantry_app::MissionSummary> {
        unimplemented!()
    }
    fn get_mission(&self, _: &MissionId) -> AppResult<Option<gantry_app::MissionSummary>> {
        unimplemented!()
    }
    fn list_missions(&self, _: Option<&ProjectId>) -> AppResult<Vec<gantry_app::MissionSummary>> {
        Ok(vec![])
    }
    fn update_mission_metadata(
        &self,
        _: &MissionId,
        _: u32,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<u32>,
        _: Option<&str>,
        _: Option<&str>,
        _: &str,
    ) -> AppResult<gantry_app::MissionSummary> {
        unimplemented!()
    }
    fn update_mission_runtime_state(
        &self,
        _: &gantry_app::MissionStatePatch,
    ) -> AppResult<gantry_app::MissionSummary> {
        unimplemented!()
    }
    fn insert_task(&self, _: &gantry_app::NewTaskRow) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn get_task(&self, _: &TaskId) -> AppResult<Option<gantry_app::TaskRecord>> {
        unimplemented!()
    }
    fn list_tasks_for_mission(&self, _: &MissionId) -> AppResult<Vec<gantry_app::TaskRecord>> {
        unimplemented!()
    }
    fn update_task_metadata(
        &self,
        _: &TaskId,
        _: u32,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<u32>,
        _: Option<&str>,
        _: Option<&str>,
        _: &str,
    ) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn bind_task_graph_row(
        &self,
        _: &gantry_app::BindTaskGraphRow,
    ) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn reorder_mission_tasks(
        &self,
        _: &MissionId,
        _: u32,
        _: &[TaskId],
        _: &str,
    ) -> AppResult<Vec<gantry_app::TaskRecord>> {
        unimplemented!()
    }
    fn update_task_runtime_state(
        &self,
        _: &gantry_app::TaskStatePatch,
    ) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn insert_task_attempt(
        &self,
        _: &gantry_app::NewTaskAttemptRow,
    ) -> AppResult<gantry_app::TaskAttemptRecord> {
        unimplemented!()
    }
    fn update_task_attempt(
        &self,
        _: &gantry_app::TaskAttemptPatch,
    ) -> AppResult<gantry_app::TaskAttemptRecord> {
        unimplemented!()
    }
    fn list_task_attempts_for_mission(
        &self,
        _: &MissionId,
    ) -> AppResult<Vec<gantry_app::TaskAttemptRecord>> {
        unimplemented!()
    }
    fn list_task_attempts_for_task(
        &self,
        _: &TaskId,
    ) -> AppResult<Vec<gantry_app::TaskAttemptRecord>> {
        unimplemented!()
    }
    fn insert_loop_evaluation(
        &self,
        _: &gantry_app::NewLoopEvaluationRow,
    ) -> AppResult<gantry_app::LoopEvaluationRecord> {
        unimplemented!()
    }
    fn list_loop_evaluations(
        &self,
        _: &MissionId,
    ) -> AppResult<Vec<gantry_app::LoopEvaluationRecord>> {
        unimplemented!()
    }
    fn list_run_validation_reports_for_run(
        &self,
        _: &GraphRunId,
    ) -> AppResult<Vec<gantry_app::RunValidationReportRecord>> {
        unimplemented!()
    }
    fn list_run_validation_reports_for_mission(
        &self,
        _: &MissionId,
    ) -> AppResult<Vec<gantry_app::RunValidationReportRecord>> {
        unimplemented!()
    }
    fn list_graph_runs_for_mission(
        &self,
        _: &MissionId,
    ) -> AppResult<Vec<gantry_app::GraphRunSummary>> {
        unimplemented!()
    }
    fn list_orphan_graph_runs_for_task(
        &self,
        _: &TaskId,
    ) -> AppResult<Vec<gantry_app::GraphRunSummary>> {
        unimplemented!()
    }
}

// MockPlatformApi delegating ONLY the 3 StartupRecovery inspect calls while tracking invocation.
struct MockPlatformApi {
    harness_calls: AtomicUsize,
    fail_recovery: AtomicBool,
    transport_ref: Arc<RecordingTransport>,
    serving_during_recovery: AtomicBool,
}

impl MockPlatformApi {
    fn new(transport_ref: Arc<RecordingTransport>) -> Self {
        Self {
            harness_calls: AtomicUsize::new(0),
            fail_recovery: AtomicBool::new(false),
            transport_ref,
            serving_during_recovery: AtomicBool::new(false),
        }
    }
}

impl PlatformApi for MockPlatformApi {
    fn get_platform_info(
        &self,
        _: &gantry_app::RequestContext,
    ) -> AppResult<gantry_app::PlatformInfo> {
        unimplemented!()
    }
    fn get_storage_status(&self, _: &gantry_app::RequestContext) -> AppResult<StorageStatus> {
        unimplemented!()
    }
    fn register_project(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::RegisterProjectRequest,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn list_projects(
        &self,
        _: &gantry_app::RequestContext,
    ) -> AppResult<Vec<gantry_app::ProjectRecord>> {
        unimplemented!()
    }
    fn get_project(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn update_project_metadata(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::UpdateProjectMetadataRequest,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn archive_project(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn reactivate_project(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<gantry_app::ProjectRecord> {
        unimplemented!()
    }
    fn scan_project_harness(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<gantry_app::HarnessScanResult> {
        unimplemented!()
    }
    fn get_harness_overview(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<gantry_app::HarnessOverview> {
        unimplemented!()
    }
    fn list_harness_artifacts(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<Vec<gantry_app::HarnessArtifactSummary>> {
        unimplemented!()
    }
    fn get_harness_artifact(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
        _: &str,
    ) -> AppResult<gantry_app::HarnessArtifactDetail> {
        unimplemented!()
    }
    fn validate_harness(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<gantry_app::HarnessValidationResult> {
        unimplemented!()
    }
    fn get_harness_snapshot(
        &self,
        _: &gantry_app::RequestContext,
        _: &HarnessSnapshotId,
    ) -> AppResult<gantry_app::HarnessSnapshotSummary> {
        unimplemented!()
    }
    fn create_harness_change_request(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::CreateChangeRequestInput,
    ) -> AppResult<gantry_app::ChangeRequestSummary> {
        unimplemented!()
    }
    fn get_harness_change_request(
        &self,
        _: &gantry_app::RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<gantry_app::ChangeRequestDetail> {
        unimplemented!()
    }
    fn list_harness_change_requests(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::ChangeRequestSummary>> {
        unimplemented!()
    }
    fn set_change_plan(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::SetChangePlanInput,
    ) -> AppResult<gantry_app::ChangeRequestDetail> {
        unimplemented!()
    }
    fn get_change_plan_diff(
        &self,
        _: &gantry_app::RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<gantry_app::ChangePlanDiff> {
        unimplemented!()
    }
    fn validate_harness_change_request(
        &self,
        _: &gantry_app::RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<gantry_app::HarnessValidationResult> {
        unimplemented!()
    }
    fn grant_approval(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::GrantApprovalCommand,
    ) -> AppResult<gantry_app::ApprovalRequestRecord> {
        unimplemented!()
    }
    fn deny_approval(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::DenyApprovalCommand,
    ) -> AppResult<gantry_app::ApprovalRequestRecord> {
        unimplemented!()
    }
    fn apply_approved_harness_change(
        &self,
        _: &gantry_app::RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<gantry_app::ApplyStatusSummary> {
        unimplemented!()
    }
    fn create_rollback_change_request(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::CreateRollbackRequestInput,
    ) -> AppResult<gantry_app::ChangeRequestDetail> {
        unimplemented!()
    }
    fn get_change_apply_status(
        &self,
        _: &gantry_app::RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<gantry_app::ApplyStatusSummary> {
        unimplemented!()
    }
    fn inspect_harness_recovery(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<gantry_app::RecoveryInspection> {
        self.harness_calls.fetch_add(1, Ordering::SeqCst);
        if self.transport_ref.is_serving.load(Ordering::SeqCst) {
            self.serving_during_recovery.store(true, Ordering::SeqCst);
        }
        if self.fail_recovery.load(Ordering::SeqCst) {
            return Err(AppError::Storage {
                operation: "JOURNAL_INTEGRITY_VIOLATION".into(),
                message: "simulated recovery failure".into(),
            });
        }
        Ok(gantry_app::RecoveryInspection {
            project_id: None,
            candidates: vec![],
            checked_at: UtcTimestamp::now(),
        })
    }
    fn recover_harness_change(
        &self,
        _: &gantry_app::RequestContext,
        _: &ChangeRequestId,
    ) -> AppResult<gantry_app::ApplyStatusSummary> {
        unimplemented!()
    }
    fn list_audit_events(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
        _: usize,
    ) -> AppResult<Vec<gantry_app::AuditEventRecord>> {
        unimplemented!()
    }
    fn list_graph_definitions(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
    ) -> AppResult<Vec<gantry_app::GraphDefinitionSummary>> {
        unimplemented!()
    }
    fn get_graph_definition(
        &self,
        _: &gantry_app::RequestContext,
        _: &ProjectId,
        _: &str,
    ) -> AppResult<gantry_app::GraphDefinitionDetail> {
        unimplemented!()
    }
    fn validate_graph_definition(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::ValidateGraphInput,
    ) -> AppResult<gantry_app::GraphValidationResult> {
        unimplemented!()
    }
    fn start_graph_run(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::StartGraphRunInput,
    ) -> AppResult<gantry_app::GraphRunDetail> {
        unimplemented!()
    }
    fn get_graph_run(
        &self,
        _: &gantry_app::RequestContext,
        _: &GraphRunId,
    ) -> AppResult<gantry_app::GraphRunDetail> {
        unimplemented!()
    }
    fn list_graph_runs(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::GraphRunSummary>> {
        unimplemented!()
    }
    fn cancel_graph_run(
        &self,
        _: &gantry_app::RequestContext,
        _: &GraphRunId,
    ) -> AppResult<gantry_app::GraphRunDetail> {
        unimplemented!()
    }
    fn resume_graph_run(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::ResumeGraphRunInput,
    ) -> AppResult<gantry_app::GraphRunDetail> {
        unimplemented!()
    }
    fn inspect_graph_recovery(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<gantry_app::GraphRecoveryInspection> {
        Ok(gantry_app::GraphRecoveryInspection { candidates: vec![] })
    }
    fn recover_graph_run(
        &self,
        _: &gantry_app::RequestContext,
        _: &GraphRunId,
        _: Vec<String>,
    ) -> AppResult<gantry_app::GraphRunDetail> {
        unimplemented!()
    }
    fn register_tool(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::RegisterToolInput,
    ) -> AppResult<gantry_app::ToolRecord> {
        unimplemented!()
    }
    fn list_tools(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::ToolRecord>> {
        unimplemented!()
    }
    fn get_tool(
        &self,
        _: &gantry_app::RequestContext,
        _: &str,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<gantry_app::ToolRecord> {
        unimplemented!()
    }
    fn validate_tool_definition(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::RegisterToolInput,
    ) -> AppResult<gantry_app::ToolValidationResult> {
        unimplemented!()
    }
    fn set_tool_availability(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::SetToolAvailabilityInput,
    ) -> AppResult<gantry_app::ToolRecord> {
        unimplemented!()
    }
    fn register_provider_profile(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::RegisterProviderProfileInput,
    ) -> AppResult<gantry_app::ProviderProfileRecord> {
        unimplemented!()
    }
    fn list_provider_profiles(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::ProviderProfileRecord>> {
        unimplemented!()
    }
    fn get_provider_profile(
        &self,
        _: &gantry_app::RequestContext,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<gantry_app::ProviderProfileRecord> {
        unimplemented!()
    }
    fn validate_provider_profile(
        &self,
        _: &gantry_app::RequestContext,
        _: &str,
        _: Option<&ProjectId>,
    ) -> AppResult<gantry_app::ProviderValidationResult> {
        unimplemented!()
    }
    fn poll_events(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
        _: i64,
        _: usize,
    ) -> AppResult<gantry_app::EventPollResult> {
        unimplemented!()
    }
    fn create_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::CreateMissionInput,
    ) -> AppResult<gantry_app::MissionSummary> {
        unimplemented!()
    }
    fn list_missions(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<Vec<gantry_app::MissionSummary>> {
        unimplemented!()
    }
    fn get_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::MissionDetail> {
        unimplemented!()
    }
    fn update_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::UpdateMissionInput,
    ) -> AppResult<gantry_app::MissionSummary> {
        unimplemented!()
    }
    fn validate_mission_plan(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::MissionPlanValidationResult> {
        unimplemented!()
    }
    fn start_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::MissionDetail> {
        unimplemented!()
    }
    fn advance_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::AdvanceMissionInput,
    ) -> AppResult<gantry_app::MissionDetail> {
        unimplemented!()
    }
    fn pause_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::MissionSummary> {
        unimplemented!()
    }
    fn resume_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::MissionDetail> {
        unimplemented!()
    }
    fn cancel_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::MissionDetail> {
        unimplemented!()
    }
    fn inspect_mission_recovery(
        &self,
        _: &gantry_app::RequestContext,
        _: Option<&ProjectId>,
    ) -> AppResult<gantry_app::MissionRecoveryInspection> {
        Ok(gantry_app::MissionRecoveryInspection { candidates: vec![] })
    }
    fn recover_mission(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::MissionDetail> {
        unimplemented!()
    }
    fn create_task(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::CreateTaskInput,
    ) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn list_tasks(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<Vec<gantry_app::TaskRecord>> {
        unimplemented!()
    }
    fn get_task(
        &self,
        _: &gantry_app::RequestContext,
        _: &TaskId,
    ) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn update_task(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::UpdateTaskInput,
    ) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn bind_task_graph(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::BindTaskGraphInput,
    ) -> AppResult<gantry_app::TaskRecord> {
        unimplemented!()
    }
    fn reorder_tasks(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::ReorderTasksInput,
    ) -> AppResult<Vec<gantry_app::TaskRecord>> {
        unimplemented!()
    }
    fn list_task_attempts(
        &self,
        _: &gantry_app::RequestContext,
        _: &TaskId,
    ) -> AppResult<Vec<gantry_app::TaskAttemptRecord>> {
        unimplemented!()
    }
    fn request_task_retry(
        &self,
        _: &gantry_app::RequestContext,
        _: gantry_app::RequestTaskRetryInput,
    ) -> AppResult<gantry_app::MissionDetail> {
        unimplemented!()
    }
    fn get_loop_status(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<gantry_app::LoopStatusSummary> {
        unimplemented!()
    }
    fn list_loop_evaluations(
        &self,
        _: &gantry_app::RequestContext,
        _: &MissionId,
    ) -> AppResult<Vec<gantry_app::LoopEvaluationRecord>> {
        unimplemented!()
    }
    fn inspect_retry_safety(
        &self,
        _: &gantry_app::RequestContext,
        _: &TaskId,
    ) -> AppResult<gantry_app::RetrySafetyInspection> {
        unimplemented!()
    }
}

fn dummy_identity(tag: &str) -> ProfileIdentityRef {
    ProfileIdentityRef {
        profile_hash: format!("0123456789abcd{tag}"),
        canonical_db_path: PathBuf::from("unused/runtime.db"),
        runtime_dir: PathBuf::from("unused"),
        lock_file_path: PathBuf::from("unused/engine.lock"),
        mutex_name: format!("Local\\GantryEngine-test-{tag}"),
        pipe_name: format!("\\\\.\\pipe\\gantry-engine-test-{tag}"),
        db_path_sha256: "00".repeat(32),
    }
}

#[test]
fn group_e_lifecycle_transitions_and_boot_failure_paths() {
    // E02: Reject illegal transitions
    assert!(DaemonState::Starting
        .transition_to(DaemonState::Ready)
        .is_err());
    assert!(DaemonState::Stopped
        .transition_to(DaemonState::Ready)
        .is_err());
    assert!(DaemonState::FailedClosed
        .transition_to(DaemonState::Ready)
        .is_err());
    assert!(DaemonState::Ready
        .transition_to(DaemonState::Draining)
        .is_ok());

    // E01 & E06: Happy path ordering (bind_endpoint -> DB -> recovery -> start_serving -> Ready)
    {
        let storage = Arc::new(MockStorage::new());
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));
        let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
        let db_opened = Arc::new(AtomicBool::new(false));
        let db_opened_c = Arc::clone(&db_opened);
        let st_c = Arc::clone(&storage);
        let api_c = Arc::clone(&api);

        let mut sess = OwnedDaemonSession::boot(
            DaemonConfig::default(),
            dummy_identity("e1"),
            100,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            clock,
            None,
            Box::new(move |_| {
                db_opened_c.store(true, Ordering::SeqCst);
                Ok((st_c, api_c, Box::new(|_, _| {})))
            }),
        )
        .expect("E01 boot");
        assert!(db_opened.load(Ordering::SeqCst));
        assert_eq!(sess.state(), DaemonState::Ready);
        assert!(!api.serving_during_recovery.load(Ordering::SeqCst));
        assert_eq!(
            *transport.events.lock().unwrap(),
            vec!["bind_endpoint", "start_serving"]
        );

        let final_st = sess.shutdown_for_tests();
        assert_eq!(final_st, DaemonState::Stopped);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
    }

    // E04: OS singleton conflict -> DB never opened & bind_endpoint never called
    {
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(true),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let transport = Arc::new(RecordingTransport::new());
        let db_opened = Arc::new(AtomicBool::new(false));
        let db_c = Arc::clone(&db_opened);
        let res = OwnedDaemonSession::boot(
            DaemonConfig::default(),
            dummy_identity("e4"),
            100,
            1_700_000_000_000,
            os,
            transport.clone(),
            Arc::new(VirtualClock::new(UtcTimestamp::now())),
            None,
            Box::new(move |_| {
                db_c.store(true, Ordering::SeqCst);
                unreachable!()
            }),
        );
        let fail = res.err().expect("must abort on singleton conflict");
        assert!(!db_opened.load(Ordering::SeqCst));
        assert!(transport.events.lock().unwrap().is_empty());
        assert_eq!(fail.state, DaemonState::Stopped);
    }

    // E05: bind_endpoint failure -> DB NEVER opened, FailedClosed, stop_and_cleanup & OS released
    {
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let transport = Arc::new(RecordingTransport::new());
        transport.fail_bind.store(true, Ordering::SeqCst);
        let db_opened = Arc::new(AtomicBool::new(false));
        let db_c = Arc::clone(&db_opened);
        let fail = OwnedDaemonSession::boot(
            DaemonConfig::default(),
            dummy_identity("e5"),
            100,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            Arc::new(VirtualClock::new(UtcTimestamp::now())),
            None,
            Box::new(move |_| {
                db_c.store(true, Ordering::SeqCst);
                unreachable!()
            }),
        )
        .err()
        .expect("bind failure");
        assert!(!db_opened.load(Ordering::SeqCst));
        assert_eq!(fail.state, DaemonState::FailedClosed);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert_eq!(transport.cleanups.load(Ordering::SeqCst), 1);
    }

    // E07 & E08 & E09: Recovery failure, start_serving failure, and Ready-before-Shutdown
    {
        for case in ["fail_recovery", "fail_serving", "early_shutdown"] {
            let storage = Arc::new(MockStorage::new());
            let os = Arc::new(MockOsPort {
                outcome_busy: AtomicBool::new(false),
                released_count: Arc::new(AtomicUsize::new(0)),
                liveness: ProcessLiveness::Dead,
            });
            let transport = Arc::new(RecordingTransport::new());
            let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
            let early = Arc::new(AtomicBool::new(false));
            if case == "fail_recovery" {
                api.fail_recovery.store(true, Ordering::SeqCst);
            } else if case == "fail_serving" {
                transport.fail_serve.store(true, Ordering::SeqCst);
            } else {
                early.store(true, Ordering::SeqCst);
            }
            let st_c = Arc::clone(&storage);
            let api_c = Arc::clone(&api);
            let fail = OwnedDaemonSession::boot(
                DaemonConfig::default(),
                dummy_identity(case),
                100,
                1_700_000_000_000,
                os.clone(),
                transport.clone(),
                Arc::new(VirtualClock::new(UtcTimestamp::now())),
                Some(early),
                Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
            )
            .err()
            .expect("expected abort");
            if case == "early_shutdown" {
                assert_eq!(fail.state, DaemonState::Stopped);
            } else {
                assert_eq!(fail.state, DaemonState::FailedClosed);
            }
            assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
            assert!(transport.cleanups.load(Ordering::SeqCst) >= 1);
            if case != "early_shutdown" {
                assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            }
        }
    }
}

#[test]
fn group_e_and_g_heartbeat_shutdown_drain_timeout_and_virtual_idle() {
    // E10 & E11: Heartbeat renewals preserve token, then HeartbeatLost transitions to FailedClosed WITHOUT releasing DB lock!
    {
        let storage = Arc::new(MockStorage::new());
        *storage.fail_renew_after.lock().unwrap() = Some(2);
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let transport = Arc::new(RecordingTransport::new());
        let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
        let st_c = Arc::clone(&storage);
        let api_c = Arc::clone(&api);

        let mut sess = OwnedDaemonSession::boot(
            DaemonConfig {
                heartbeat_interval_secs: 1,
                drain_poll_ms: 10,
                ..DaemonConfig::default()
            },
            dummy_identity("hb"),
            100,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            Arc::new(VirtualClock::new(UtcTimestamp::now())),
            None,
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .expect("boot");

        let term = sess.run_until_stopped(None);
        assert_eq!(term, DaemonState::FailedClosed);
        assert_eq!(storage.renew_calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            storage.release_singleton_calls.load(Ordering::SeqCst),
            0,
            "HeartbeatLost must NOT release DB singleton row"
        );
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    }

    // G01, G04, G05, G06, G07, G09, G10, G11, G12
    {
        let storage = Arc::new(MockStorage::new());
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let transport = Arc::new(RecordingTransport::new());
        let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));
        let st_c = Arc::clone(&storage);
        let api_c = Arc::clone(&api);

        let mut sess = OwnedDaemonSession::boot(
            DaemonConfig {
                mode: DaemonMode::Auto,
                idle_timeout_secs: 900,
                heartbeat_interval_secs: 60,
                drain_poll_ms: 10,
                ..DaemonConfig::default()
            },
            dummy_identity("idle_drain"),
            100,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            clock.clone(),
            None,
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .expect("boot auto");

        let ctl = sess.control_handle().expect("control");

        // G01: Active worker refuses RefuseIfBusy
        ctl.set_active_workers(1);
        let err = sess
            .process_control_event(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))
            .expect_err("must refuse when active worker exists");
        assert!(
            matches!(err, AppError::Conflict { ref kind, .. } if kind == "ENGINE_BUSY_ACTIVE_WORK")
        );
        assert_eq!(sess.state(), DaemonState::Ready);

        // G05 & G06: Drain Timeout (30s virtual clock advance) -> aborts shutdown & returns Ready
        let clock_adv = Arc::clone(&clock);
        let ctl_adv = ctl.clone();
        let adv_thread = thread::spawn(move || {
            while ctl_adv.state() != DaemonState::Draining {
                thread::sleep(Duration::from_millis(5));
            }
            clock_adv.advance_secs(31);
        });
        let drain_err = sess
            .process_control_event(DaemonControlEvent::Shutdown(ShutdownMode::Drain {
                timeout_secs: 30,
            }))
            .expect_err("drain timeout must abort shutdown");
        adv_thread.join().unwrap();
        assert!(matches!(
            drain_err,
            AppError::Conflict { ref kind, .. } if kind == "ABORT_SHUTDOWN_UNCERTAIN"
        ));
        assert_eq!(sess.state(), DaemonState::Ready);
        assert!(transport.events.lock().unwrap().contains(&"resume_ready"));
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);

        // Clear worker -> G09 & G10: Virtual-clock 15m Idle TTL + reset on client connect
        ctl.set_active_workers(0);
        clock.advance_secs(800);
        assert_eq!(sess.check_idle_shutdown().unwrap(), None);

        // Client connect resets timer, and keeps daemon alive even past 900s while connected
        assert_eq!(ctl.record_client_connected(), 1);
        clock.advance_secs(1000);
        assert_eq!(sess.check_idle_shutdown().unwrap(), None);

        // Client disconnects -> idle timer resets to now; +899s stays Ready, +1s triggers Stopped
        assert_eq!(ctl.record_client_disconnected(), 0);
        clock.advance_secs(899);
        assert_eq!(sess.check_idle_shutdown().unwrap(), None);
        clock.advance_secs(1);
        assert_eq!(
            sess.check_idle_shutdown().unwrap(),
            Some(DaemonState::Stopped)
        );
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    }

    // G11 & G12: Explicit mode ignores idle timeout & undocumented env vars are ignored
    {
        std::env::set_var("GANTRY_IDLE_TIMEOUT", "1");
        let cfg = DaemonConfig::default();
        assert_eq!(cfg.idle_timeout_secs, 900);

        let storage = Arc::new(MockStorage::new());
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let transport = Arc::new(RecordingTransport::new());
        let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));
        let st_c = Arc::clone(&storage);
        let api_c = Arc::clone(&api);
        let mut sess = OwnedDaemonSession::boot(
            DaemonConfig {
                mode: DaemonMode::Explicit,
                heartbeat_interval_secs: 60,
                ..cfg
            },
            dummy_identity("explicit"),
            100,
            1_700_000_000_000,
            os,
            transport,
            clock.clone(),
            None,
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .expect("boot explicit");
        clock.advance_secs(86_400);
        assert_eq!(sess.check_idle_shutdown().unwrap(), None);
        assert_eq!(sess.shutdown_for_tests(), DaemonState::Stopped);
    }
}
