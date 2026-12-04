use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Duration as ChronoDuration;
use gantry_app::daemon::{
    DaemonControlEvent, DaemonControlRef, ExternalStopSignal, SeedRuntimeFn, ShutdownPhase,
};
use gantry_app::{
    AppError, AppResult, ClockPort, DaemonBootContext, DaemonConfig, DaemonControlHandle,
    DaemonMode, DaemonState, DaemonTransportHook, ExecutionLockInfo, OsSingletonGuard,
    OsSingletonPort, OwnedDaemonSession, PlatformApi, PlatformApp, ProcessLiveness,
    ProfileIdentityRef, RenewedLockInfo, ShutdownMode, ShutdownOutcome, SingletonAcquireOutcome,
    StoragePort, StorageStatus, VerifiedDeadOwnerProof, SINGLETON_LOCK_KEY,
    SINGLETON_RELEASED_OWNER_PREFIX,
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

struct TimedBarrier {
    parties: usize,
    label: &'static str,
    state: Mutex<(usize, usize, bool)>,
    cv: Condvar,
}

impl TimedBarrier {
    fn new(parties: usize, label: &'static str) -> Self {
        Self {
            parties,
            label,
            state: Mutex::new((0, 0, false)),
            cv: Condvar::new(),
        }
    }

    fn wait(&self) {
        let timeout = Duration::from_secs(5);
        let deadline = Instant::now() + timeout;
        let mut g = match self.state.lock() {
            Ok(guard) => guard,
            Err(_) => panic!(
                "TimedBarrier '{}' observed poisoned mutex after prior timeout",
                self.label
            ),
        };
        if g.2 {
            let arrived = g.0;
            drop(g);
            panic!(
                "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                self.label, arrived, self.parties
            );
        }
        let gen = g.1;
        g.0 += 1;
        if g.0 >= self.parties {
            g.0 = 0;
            g.1 = gen + 1;
            self.cv.notify_all();
            return;
        }
        while g.1 == gen {
            if g.2 {
                let arrived = g.0;
                drop(g);
                panic!(
                    "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                    self.label, arrived, self.parties
                );
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let arrived = g.0;
                g.2 = true;
                self.cv.notify_all();
                drop(g);
                panic!(
                    "TimedBarrier '{}' timed out after {:?} ({}/{} arrived)",
                    self.label, timeout, arrived, self.parties
                );
            }
            let (next_guard, res) = match self.cv.wait_timeout(g, remaining) {
                Ok(v) => v,
                Err(_) => panic!(
                    "TimedBarrier '{}' observed poisoned mutex while waiting",
                    self.label
                ),
            };
            g = next_guard;
            if g.2 {
                let arrived = g.0;
                drop(g);
                panic!(
                    "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                    self.label, arrived, self.parties
                );
            }
            if res.timed_out() && g.1 == gen {
                let arrived = g.0;
                g.2 = true;
                self.cv.notify_all();
                drop(g);
                panic!(
                    "TimedBarrier '{}' timed out after {:?} ({}/{} arrived)",
                    self.label, timeout, arrived, self.parties
                );
            }
        }
    }
}

fn wait_until_state(ctl: &DaemonControlRef, expected: DaemonState, timeout: Duration, stage: &str) {
    let start = Instant::now();
    loop {
        let actual = ctl.state();
        if actual == expected {
            return;
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            panic!(
                "wait_until_state timed out at stage '{stage}': expected={expected:?}, actual={actual:?}, elapsed={elapsed:?}"
            );
        }
        thread::sleep(Duration::from_millis(2));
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

type ListLocksHook =
    Box<dyn FnOnce(&MockStorage) -> Option<AppResult<Vec<ExecutionLockInfo>>> + Send>;

struct RecordingTransport {
    events: Mutex<Vec<&'static str>>,
    fail_bind: AtomicBool,
    fail_serve: AtomicBool,
    is_serving: AtomicBool,
    cleanups: AtomicUsize,
    begin_draining_notify: Mutex<Option<mpsc::Sender<()>>>,
    resume_ready_notify: Mutex<Option<mpsc::Sender<()>>>,
}

impl RecordingTransport {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            fail_bind: AtomicBool::new(false),
            fail_serve: AtomicBool::new(false),
            is_serving: AtomicBool::new(false),
            cleanups: AtomicUsize::new(0),
            begin_draining_notify: Mutex::new(None),
            resume_ready_notify: Mutex::new(None),
        }
    }

    fn set_begin_draining_notify(&self, tx: mpsc::Sender<()>) {
        *self.begin_draining_notify.lock().unwrap() = Some(tx);
    }

    fn set_resume_ready_notify(&self, tx: mpsc::Sender<()>) {
        *self.resume_ready_notify.lock().unwrap() = Some(tx);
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
        if let Some(tx) = &*self.begin_draining_notify.lock().unwrap() {
            let _ = tx.send(());
        }
    }

    fn resume_ready(&self) {
        self.events.lock().unwrap().push("resume_ready");
        if let Some(tx) = &*self.resume_ready_notify.lock().unwrap() {
            let _ = tx.send(());
        }
    }

    fn stop_and_cleanup(&self) {
        self.events.lock().unwrap().push("stop_and_cleanup");
        self.cleanups.fetch_add(1, Ordering::SeqCst);
        self.is_serving.store(false, Ordering::SeqCst);
    }
}

type ReleaseSingletonHook = Box<dyn FnOnce() + Send>;

struct MockStorage {
    locks: Mutex<HashMap<String, ExecutionLockInfo>>,
    fail_renew_after: Mutex<Option<usize>>,
    renew_calls: AtomicUsize,
    release_singleton_calls: AtomicUsize,
    fail_release_singleton: AtomicBool,
    list_locks_hooks: Mutex<VecDeque<ListLocksHook>>,
    release_hooks: Mutex<VecDeque<ReleaseSingletonHook>>,
    list_locks_calls: AtomicUsize,
}

impl MockStorage {
    fn new() -> Self {
        Self {
            locks: Mutex::new(HashMap::new()),
            fail_renew_after: Mutex::new(None),
            renew_calls: AtomicUsize::new(0),
            release_singleton_calls: AtomicUsize::new(0),
            fail_release_singleton: AtomicBool::new(false),
            list_locks_hooks: Mutex::new(VecDeque::new()),
            release_hooks: Mutex::new(VecDeque::new()),
            list_locks_calls: AtomicUsize::new(0),
        }
    }

    fn push_list_locks_hook<F>(&self, hook: F)
    where
        F: FnOnce(&MockStorage) -> Option<AppResult<Vec<ExecutionLockInfo>>> + Send + 'static,
    {
        self.list_locks_hooks
            .lock()
            .unwrap()
            .push_back(Box::new(hook));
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
        self.list_locks_calls.fetch_add(1, Ordering::SeqCst);
        let hook = self.list_locks_hooks.lock().unwrap().pop_front();
        if let Some(hook) = hook {
            if let Some(res) = hook(self) {
                return res;
            }
        }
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
        let hook = self.release_hooks.lock().unwrap().pop_front();
        if let Some(hook) = hook {
            hook();
        }
        if self.fail_release_singleton.load(Ordering::SeqCst) {
            return Err(AppError::Storage {
                operation: "release_singleton_lock_in_place".into(),
                message: "simulated cleanup release failure".into(),
            });
        }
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

        let ctl = sess.control_handle().expect("control");
        let accepted = ctl
            .request_shutdown(ShutdownMode::RefuseIfBusy)
            .expect("canonical refuse-if-busy accept");
        assert_eq!(accepted, ShutdownOutcome::RequestAccepted);
        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        assert!(sess.cleanup_errors().is_empty());
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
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
            wait_until_state(
                &ctl_adv,
                DaemonState::Draining,
                Duration::from_secs(5),
                "group_e_and_g_wait_draining",
            );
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
        let ctl = sess.control_handle().expect("control");
        assert_eq!(
            ctl.request_shutdown(ShutdownMode::RefuseIfBusy).unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        assert!(sess.cleanup_errors().is_empty());
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
    }
}

#[test]
fn b2_1_boot_seed_readiness_ordering_and_cleanup_error_preservation() {
    // §5.1 (1-2): Seed MUST complete after recovery and strictly BEFORE start_serving / Ready.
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
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let order_seed = Arc::clone(&order);
        let transport_seed = Arc::clone(&transport);
        let st_c = Arc::clone(&storage);
        let api_c = Arc::clone(&api);

        let seed_fn: SeedRuntimeFn = Box::new(move || {
            assert!(
                !transport_seed.is_serving.load(Ordering::SeqCst),
                "start_serving must NOT have run before seed completes"
            );
            assert!(
                !transport_seed
                    .events
                    .lock()
                    .unwrap()
                    .contains(&"start_serving"),
                "readiness/serving must NOT be exposed before seed"
            );
            order_seed.lock().unwrap().push("seed_completed");
            Ok(())
        });

        let mut sess = OwnedDaemonSession::boot_with_hooks(
            DaemonConfig::default(),
            dummy_identity("b21_seed_ok"),
            201,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            clock,
            None,
            None,
            Some(seed_fn),
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .expect("boot with seed succeeds");

        assert_eq!(*order.lock().unwrap(), vec!["seed_completed"]);
        assert_eq!(
            *transport.events.lock().unwrap(),
            vec!["bind_endpoint", "start_serving"]
        );
        assert!(transport.is_serving.load(Ordering::SeqCst));
        assert_eq!(sess.state(), DaemonState::Ready);

        let ctl = sess.control_handle().unwrap();
        assert_eq!(
            ctl.request_shutdown(ShutdownMode::RefuseIfBusy).unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        assert!(sess.cleanup_errors().is_empty());
    }

    // §5.1 (3-5): Seed failure blocks Ready/serving, runs canonical cleanup, and preserves cleanup errors.
    {
        for fail_cleanup in [false, true] {
            let storage = Arc::new(MockStorage::new());
            storage
                .fail_release_singleton
                .store(fail_cleanup, Ordering::SeqCst);
            let os = Arc::new(MockOsPort {
                outcome_busy: AtomicBool::new(false),
                released_count: Arc::new(AtomicUsize::new(0)),
                liveness: ProcessLiveness::Dead,
            });
            let transport = Arc::new(RecordingTransport::new());
            let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
            let st_c = Arc::clone(&storage);
            let api_c = Arc::clone(&api);

            let fail = OwnedDaemonSession::boot_with_hooks(
                DaemonConfig::default(),
                dummy_identity(if fail_cleanup {
                    "b21_seed_fail_clean_err"
                } else {
                    "b21_seed_fail"
                }),
                202,
                1_700_000_000_000,
                os.clone(),
                transport.clone(),
                Arc::new(VirtualClock::new(UtcTimestamp::now())),
                None,
                None,
                Some(Box::new(|| {
                    Err(AppError::Storage {
                        operation: "seed_builtin_catalog".into(),
                        message: "simulated seed failure".into(),
                    })
                })),
                Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
            )
            .err()
            .expect("seed failure must abort boot");

            assert_eq!(fail.state, DaemonState::FailedClosed);
            assert!(
                !transport.is_serving.load(Ordering::SeqCst),
                "start_serving must NOT run when seed fails"
            );
            assert!(
                !transport.events.lock().unwrap().contains(&"start_serving"),
                "start_serving must NOT appear in transport events on seed failure"
            );
            assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
            assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
            assert!(transport.cleanups.load(Ordering::SeqCst) >= 1);
            assert!(fail.error.to_string().contains("simulated seed failure"));
            if fail_cleanup {
                assert!(
                    !fail.cleanup_errors.is_empty(),
                    "cleanup error alongside seed failure must remain observable"
                );
            } else {
                assert!(fail.cleanup_errors.is_empty());
            }
        }
    }
}

#[test]
fn b2_1_shutdown_outcomes_cleanup_failure_and_coalescing() {
    // §5.2 (1-4): RequestAccepted != DrainCompleted != StoppedCleanly; cleanup failure NEVER yields StoppedCleanly.
    {
        let storage = Arc::new(MockStorage::new());
        storage.fail_release_singleton.store(true, Ordering::SeqCst);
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
                heartbeat_interval_secs: 60,
                drain_poll_ms: 5,
                ..DaemonConfig::default()
            },
            dummy_identity("b21_cleanup_fail"),
            203,
            1_700_000_000_000,
            os.clone(),
            transport,
            Arc::new(VirtualClock::new(UtcTimestamp::now())),
            None,
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .expect("boot");

        let ctl = sess.control_handle().unwrap();
        let outcome = ctl.request_shutdown(ShutdownMode::RefuseIfBusy).unwrap();
        assert_eq!(outcome, ShutdownOutcome::RequestAccepted);
        assert_eq!(ctl.shutdown_phase(), ShutdownPhase::RequestAccepted);
        assert_eq!(sess.last_shutdown_outcome(), None);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 0);

        let final_st = sess.run_until_stopped(None);
        assert_eq!(final_st, DaemonState::FailedClosed);
        assert_eq!(sess.shutdown_phase(), ShutdownPhase::FailedClosed);
        assert_eq!(sess.last_shutdown_outcome(), None);
        assert!(!sess.cleanup_errors().is_empty());
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    }

    // §5.2 (5) & §5.3 (4): Repeated Drain requests coalesce cleanly; RefuseIfBusy while Draining -> ENGINE_DRAINING;
    // canonical cleanup runs only once across shutdown + Drop.
    {
        let storage = Arc::new(MockStorage::new());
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
                heartbeat_interval_secs: 60,
                drain_poll_ms: 5,
                ..DaemonConfig::default()
            },
            dummy_identity("b21_coalesce"),
            204,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            Arc::new(VirtualClock::new(UtcTimestamp::now())),
            None,
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .expect("boot");

        let ctl = sess.control_handle().unwrap();
        assert_eq!(
            ctl.request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        // Duplicate Drain coalesces onto active drain.
        assert_eq!(
            ctl.request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        // RefuseIfBusy while already Draining is deterministically rejected.
        let refuse_err = ctl
            .request_shutdown(ShutdownMode::RefuseIfBusy)
            .expect_err("RefuseIfBusy during Draining must fail");
        assert!(matches!(
            refuse_err,
            AppError::Conflict { ref kind, .. } if kind == "ENGINE_DRAINING"
        ));

        let term = sess.run_until_stopped(None);
        assert_eq!(term, DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        drop(sess);

        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert_eq!(transport.cleanups.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn b2_1_admission_gate_concurrency_and_drain_handover() {
    // §5.3 (1-3): Atomic admission gate rejects post-Drain work while blocking RefuseIfBusy when in-flight,
    // and releasing the guard completes the Drain cleanly.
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

    let (drain_tx, drain_rx) = mpsc::channel();
    transport.set_begin_draining_notify(drain_tx);

    let mut sess = OwnedDaemonSession::boot(
        DaemonConfig {
            heartbeat_interval_secs: 60,
            drain_poll_ms: 5,
            ..DaemonConfig::default()
        },
        dummy_identity("b21_admit"),
        205,
        1_700_000_000_000,
        os.clone(),
        transport,
        clock,
        None,
        Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
    )
    .expect("boot");

    let ctl = sess.control_handle().unwrap();
    let guard = ctl.try_admit_work().expect("admit while Ready");
    assert_eq!(ctl.in_flight_work(), 1);

    // RefuseIfBusy must fail while work guard is held.
    let busy_err = ctl
        .request_shutdown(ShutdownMode::RefuseIfBusy)
        .expect_err("in-flight guard blocks RefuseIfBusy");
    assert!(matches!(
        busy_err,
        AppError::Conflict { ref kind, .. } if kind == "ENGINE_BUSY_ACTIVE_WORK"
    ));

    // Request Drain while guard is held -> closes admission gate immediately.
    let accepted = ctl
        .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
        .expect("Drain accepted even when busy");
    assert_eq!(accepted, ShutdownOutcome::RequestAccepted);
    assert_eq!(ctl.state(), DaemonState::Draining);

    let rejected_after_drain = ctl
        .try_admit_work()
        .err()
        .expect("new work MUST be rejected once Drain closes admission gate");
    assert!(matches!(
        rejected_after_drain,
        AppError::Conflict { ref kind, .. } if kind == "ENGINE_DRAINING"
    ));

    let ctl_rel = ctl.clone();
    let releaser = thread::spawn(move || {
        wait_until_state(
            &ctl_rel,
            DaemonState::Draining,
            Duration::from_secs(5),
            "b2_1_admission_gate_wait_draining",
        );
        drain_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("b2_1_admission_gate begin_draining timeout");
        drop(guard);
    });

    assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
    releaser.join().unwrap();
    assert!(sess.cleanup_errors().is_empty());
    assert_eq!(
        sess.last_shutdown_outcome(),
        Some(ShutdownOutcome::StoppedCleanly)
    );
    assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
    assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
}

#[test]
fn b2_1_drain_timeout_generation_signal_retry_and_concurrent_stop() {
    // §5.4 (1-5) & §5.5 (1-4): Stale signal consumed on timeout, concurrent new notify() preserved,
    // and console signal during Drain never force-stops active work.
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
        let signal = Arc::new(ExternalStopSignal::new());
        let st_c = Arc::clone(&storage);
        let api_c = Arc::clone(&api);

        let mut sess = OwnedDaemonSession::boot_with_hooks(
            DaemonConfig {
                heartbeat_interval_secs: 60,
                drain_poll_ms: 5,
                ..DaemonConfig::default()
            },
            dummy_identity("b21_gen_sig"),
            206,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            clock.clone(),
            None,
            Some(&signal),
            None,
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .expect("boot");

        let (drain_tx, drain_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        transport.set_begin_draining_notify(drain_tx);
        transport.set_resume_ready_notify(resume_tx);

        let ctl = sess.control_handle().unwrap();
        ctl.set_active_workers(1);

        // Fire external signal (gen 1), deterministically wait for begin_draining, then emit gen 2 during Drain,
        // advance virtual clock > 30s to force timeout, synchronize on resume_ready, consume gen 2 deterministically,
        // verify daemon remains Ready without looping infinitely on stale signals, then notify gen 3 cleanly.
        signal.notify();

        let ctl_t = ctl.clone();
        let clock_t = Arc::clone(&clock);
        let sig_t = Arc::clone(&signal);
        let driver = thread::spawn(move || {
            let advance_until_resume = |stage: &str| {
                let wait_deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    clock_t.advance_secs(31);
                    match resume_rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(()) => return,
                        Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < wait_deadline => {
                            continue;
                        }
                        Err(err) => panic!(
                            "b2_1_drain_timeout timed out at '{stage}' waiting for resume_ready: {err:?}"
                        ),
                    }
                }
            };

            drain_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("wait first begin_draining timeout");
            // Repeated Ctrl+C while Draining must NOT force-stop; worker stays protected.
            sig_t.notify();
            // Advance virtual clock past 30s and synchronize explicitly on resume_ready channel.
            advance_until_resume("first_drain_timeout");
            // Gen 2 arrived strictly after attempt_gen=1 snapshot -> starts second Drain, which also times out.
            drain_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("wait second begin_draining for gen 2 timeout");
            advance_until_resume("second_drain_timeout_gen2");
            // Daemon MUST remain Ready once gen 1..2 are consumed (no infinite loop).
            assert_eq!(ctl_t.state(), DaemonState::Ready);
            // Retry cleanly once work is quiescent with a fresh signal.
            ctl_t.set_active_workers(0);
            sig_t.notify();
        });

        let final_st = sess.run_until_stopped_with_signal(Some(&signal));
        driver.join().unwrap();
        assert_eq!(final_st, DaemonState::Stopped);
        assert!(transport.events.lock().unwrap().contains(&"resume_ready"));
        assert!(sess.cleanup_errors().is_empty());
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    }

    // §5.4 (3): Signal arriving strictly AFTER `observed_gen` snapshot (during Drain) is preserved.
    {
        let sig = ExternalStopSignal::new();
        assert_eq!(sig.notify(), 1);
        let attempt_gen = sig.current_generation();
        assert_eq!(attempt_gen, 1);
        // Simulate concurrent notify() during timeout cleanup:
        assert_eq!(sig.notify(), 2);
        // Timeout cleanup consumes only `attempt_gen` (1), so gen 2 remains pending:
        assert!(sig.has_pending_since(attempt_gen));
    }

    // §5.5 (1-2): Console signal before Ready aborts boot cleanly (EARLY_SHUTDOWN -> Stopped).
    {
        let storage = Arc::new(MockStorage::new());
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let transport = Arc::new(RecordingTransport::new());
        let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
        let sig = ExternalStopSignal::new();
        sig.notify();
        let st_c = Arc::clone(&storage);
        let api_c = Arc::clone(&api);

        let fail = OwnedDaemonSession::boot_with_hooks(
            DaemonConfig::default(),
            dummy_identity("b21_early_gen"),
            207,
            1_700_000_000_000,
            os.clone(),
            transport.clone(),
            Arc::new(VirtualClock::new(UtcTimestamp::now())),
            None,
            Some(&sig),
            None,
            Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
        )
        .err()
        .expect("early ExternalStopSignal must abort boot cleanly");

        assert_eq!(fail.state, DaemonState::Stopped);
        assert!(!transport.is_serving.load(Ordering::SeqCst));
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn b2_1_heartbeat_and_fencing_loss_during_drain_fail_closed() {
    // §5.6 (1-4): FatalStorageFencing or HeartbeatLost mid-Drain MUST abort Drain -> FailedClosed,
    // never release DB singleton row, and still release OS guard.
    let storage = Arc::new(MockStorage::new());
    let os = Arc::new(MockOsPort {
        outcome_busy: AtomicBool::new(false),
        released_count: Arc::new(AtomicUsize::new(0)),
        liveness: ProcessLiveness::Dead,
    });
    let transport = Arc::new(RecordingTransport::new());
    let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
    let st_c = Arc::clone(&storage);
    let api_c = Arc::clone(&api);

    let (drain_tx, drain_rx) = mpsc::channel();
    transport.set_begin_draining_notify(drain_tx);

    let mut sess = OwnedDaemonSession::boot(
        DaemonConfig {
            heartbeat_interval_secs: 60,
            drain_poll_ms: 5,
            ..DaemonConfig::default()
        },
        dummy_identity("b21_fatal_drain"),
        208,
        1_700_000_000_000,
        os.clone(),
        transport,
        Arc::new(VirtualClock::new(UtcTimestamp::now())),
        None,
        Box::new(move |_| Ok((st_c, api_c, Box::new(|_, _| {})))),
    )
    .expect("boot");

    let ctl = sess.control_handle().unwrap();
    let _guard = ctl.try_admit_work().expect("hold active work during Drain");
    assert_eq!(
        ctl.request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
            .unwrap(),
        ShutdownOutcome::RequestAccepted
    );

    let ctl_f = ctl.clone();
    let injector = thread::spawn(move || {
        wait_until_state(
            &ctl_f,
            DaemonState::Draining,
            Duration::from_secs(5),
            "b2_1_fatal_drain_wait_draining",
        );
        drain_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("b2_1_fatal_drain begin_draining timeout");
        ctl_f.signal_fatal_fencing("simulated fencing loss mid-drain");
    });

    let final_st = sess.run_until_stopped(None);
    injector.join().unwrap();

    assert_eq!(final_st, DaemonState::FailedClosed);
    assert_eq!(sess.shutdown_phase(), ShutdownPhase::FailedClosed);
    assert_eq!(sess.last_shutdown_outcome(), None);
    assert!(sess
        .cleanup_errors()
        .iter()
        .any(|m| m.contains("simulated fencing loss mid-drain")));
    assert_eq!(
        storage.release_singleton_calls.load(Ordering::SeqCst),
        0,
        "heartbeat/fencing loss during Drain MUST NOT release DB singleton row"
    );
    assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
}

#[test]
fn b2_1_platform_app_execution_mode_builder() {
    struct DummyFs;
    impl gantry_app::HarnessFsPort for DummyFs {
        fn canonicalize_project_root(
            &self,
            _: &str,
        ) -> AppResult<gantry_app::CanonicalProjectRoot> {
            unimplemented!()
        }
        fn is_root_available(&self, _: &str) -> bool {
            false
        }
        fn scan_harness_files(&self, _: &str) -> AppResult<Vec<gantry_harness::HarnessSourceFile>> {
            unimplemented!()
        }
        fn read_project_file(&self, _: &str, _: &str) -> AppResult<Option<Vec<u8>>> {
            unimplemented!()
        }
        fn stage_proposed_bytes(&self, _: &str, _: &str, _: u32, _: &[u8]) -> AppResult<String> {
            unimplemented!()
        }
        fn read_internal_file(&self, _: &str, _: &str) -> AppResult<Vec<u8>> {
            unimplemented!()
        }
        fn create_pre_image_backup(
            &self,
            _: &str,
            _: &str,
            _: u32,
            _: &str,
            _: &str,
        ) -> AppResult<String> {
            unimplemented!()
        }
        fn apply_operation(
            &self,
            _: &str,
            _: &gantry_app::FsApplyOperation,
        ) -> AppResult<Option<String>> {
            unimplemented!()
        }
        fn rollback_operation(
            &self,
            _: &str,
            _: &gantry_app::FsRollbackOperation,
        ) -> AppResult<gantry_app::FsRollbackOutcome> {
            unimplemented!()
        }
    }

    let storage = Arc::new(MockStorage::new());
    let fs_adapter = Arc::new(DummyFs);
    let ctx = gantry_app::RequestContext::for_cli("test");

    let default_app = PlatformApp::new(storage.clone(), fs_adapter.clone());
    assert_eq!(
        default_app.get_platform_info(&ctx).unwrap().execution_mode,
        "EmbeddedLibrary (Hybrid Seam Ready)"
    );

    let daemon_app = PlatformApp::new(storage.clone(), fs_adapter.clone())
        .with_execution_mode("LocalEngineDaemon (Windows Named Pipe IPC)");
    assert_eq!(
        daemon_app.get_platform_info(&ctx).unwrap().execution_mode,
        "LocalEngineDaemon (Windows Named Pipe IPC)"
    );

    let blank_preserved = PlatformApp::new(storage, fs_adapter).with_execution_mode("   ");
    assert_eq!(
        blank_preserved
            .get_platform_info(&ctx)
            .unwrap()
            .execution_mode,
        "EmbeddedLibrary (Hybrid Seam Ready)"
    );
}

fn boot_aud01_test_session(
    mode: DaemonMode,
    storage: Arc<MockStorage>,
    transport: Arc<RecordingTransport>,
    clock: Arc<VirtualClock>,
    tag: &str,
) -> OwnedDaemonSession {
    let os = Arc::new(MockOsPort {
        outcome_busy: AtomicBool::new(false),
        released_count: Arc::new(AtomicUsize::new(0)),
        liveness: ProcessLiveness::Dead,
    });
    let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
    let storage_for_reset = Arc::clone(&storage);
    let sess = OwnedDaemonSession::boot(
        DaemonConfig {
            mode,
            heartbeat_interval_secs: 60,
            drain_poll_ms: 5,
            ..DaemonConfig::default()
        },
        dummy_identity(tag),
        301,
        1_700_000_000_000,
        os,
        transport,
        clock,
        None,
        Box::new(move |_| Ok((storage, api, Box::new(|_, _| {})))),
    )
    .expect("boot aud01 test session");
    storage_for_reset
        .list_locks_calls
        .store(0, Ordering::SeqCst);
    sess
}

fn insert_active_non_singleton_lock(storage: &MockStorage, clock: &VirtualClock, key: &str) {
    let exp =
        UtcTimestamp::from_datetime(clock.now_utc().as_datetime() + ChronoDuration::seconds(120))
            .to_rfc3339_utc();
    storage.locks.lock().unwrap().insert(
        key.to_string(),
        ExecutionLockInfo {
            resource_key: key.to_string(),
            owner_id: "worker:active".to_string(),
            fencing_token: 1,
            heartbeat_at: clock.now_utc().to_rfc3339_utc(),
            expires_at: exp,
        },
    );
}

#[test]
fn aud01_test_01_idle_auto_shutdown_vs_drain_promotion_busy_and_storage_error() {
    // Subcase A: Idle quiescence check encounters Busy lock while Drain is promoted.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Auto,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t01_busy",
        );
        let control = sess.control_handle().unwrap();

        let idle_enter = Arc::new(TimedBarrier::new(2, "aud01_t01_a_idle_enter"));
        let idle_proceed = Arc::new(TimedBarrier::new(2, "aud01_t01_a_idle_proceed"));
        let drain_enter = Arc::new(TimedBarrier::new(2, "aud01_t01_a_drain_enter"));
        let drain_release = Arc::new(TimedBarrier::new(2, "aud01_t01_a_drain_release"));

        {
            let ie = Arc::clone(&idle_enter);
            let ip = Arc::clone(&idle_proceed);
            storage.push_list_locks_hook(move |_| {
                ie.wait();
                ip.wait();
                None
            });
        }
        {
            let de = Arc::clone(&drain_enter);
            let dr = Arc::clone(&drain_release);
            storage.push_list_locks_hook(move |_| {
                de.wait();
                dr.wait();
                None
            });
        }

        // Trigger idle shutdown deterministically on the next recv_timeout tick
        // while keeping the active non-singleton lock unexpired at idle check time.
        clock.advance_secs(901);
        insert_active_non_singleton_lock(&storage, &clock, "change_request:aud01_idle_busy");

        let worker_storage = Arc::clone(&storage);
        let worker_control = control.clone();
        let worker = thread::spawn(move || {
            idle_enter.wait();
            assert_eq!(worker_control.state(), DaemonState::Draining);
            assert!(matches!(
                worker_control.try_admit_work(),
                Err(AppError::Conflict { ref kind, .. }) if kind == "ENGINE_DRAINING"
            ));
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
            idle_proceed.wait();

            // Wait until Drain actually begins its quiescence poll loop, then clear busy lock.
            drain_enter.wait();
            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_idle_busy");
            drain_release.wait();
        });

        let final_state = sess.run_until_stopped(None);
        worker.join().unwrap();

        assert_eq!(final_state, DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert!(sess.cleanup_errors().is_empty());
        assert!(sess.runtime_diagnostics().is_empty());
        assert!(!transport.events.lock().unwrap().contains(&"resume_ready"));
    }

    // Subcase B: Idle quiescence check encounters transient Storage error while Drain is promoted.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Auto,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t01_err",
        );
        let control = sess.control_handle().unwrap();

        let idle_enter = Arc::new(TimedBarrier::new(2, "aud01_t01_b_idle_enter"));
        let idle_proceed = Arc::new(TimedBarrier::new(2, "aud01_t01_b_idle_proceed"));
        let drain_enter = Arc::new(TimedBarrier::new(2, "aud01_t01_b_drain_enter"));
        let drain_release = Arc::new(TimedBarrier::new(2, "aud01_t01_b_drain_release"));

        {
            let ie = Arc::clone(&idle_enter);
            let ip = Arc::clone(&idle_proceed);
            storage.push_list_locks_hook(move |_| {
                ie.wait();
                ip.wait();
                Some(Err(AppError::Storage {
                    operation: "list_execution_locks".to_string(),
                    message: "simulated transient idle storage error".to_string(),
                }))
            });
        }
        {
            let de = Arc::clone(&drain_enter);
            let dr = Arc::clone(&drain_release);
            storage.push_list_locks_hook(move |_| {
                de.wait();
                dr.wait();
                None
            });
        }

        clock.advance_secs(901);

        let worker_control = control.clone();
        let worker = thread::spawn(move || {
            idle_enter.wait();
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
            idle_proceed.wait();

            drain_enter.wait();
            drain_release.wait();
        });

        let final_state = sess.run_until_stopped(None);
        worker.join().unwrap();

        assert_eq!(final_state, DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert!(sess.cleanup_errors().is_empty());
        assert!(!transport.events.lock().unwrap().contains(&"resume_ready"));

        let diags = sess.runtime_diagnostics();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].source, "check_idle_shutdown");
        assert_eq!(diags[0].error_category, "storage");
        assert_eq!(diags[0].error_code, "list_execution_locks");
        assert!(diags[0].superseded_by_drain);
    }
}

#[test]
fn aud01_test_02b_1_refuse_if_busy_precheck_pass_then_queued_drain_promotion() {
    // Subcase A: Precheck Call #1 Quiescent -> queued RefuseIfBusy promoted to Drain before consumer runs.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t02b1_busy",
        );
        let control = sess.control_handle().unwrap();

        // Call #1 (request_shutdown(RefuseIfBusy) precheck): Quiescent.
        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(storage.list_locks_calls.load(Ordering::SeqCst), 1);

        // Promote to Drain while RefuseIfBusy is still queued in control_rx.
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );

        // Make Drain encounter a busy lock on Call #2 (RefuseIfBusy short-circuits without DB call).
        insert_active_non_singleton_lock(&storage, &clock, "change_request:aud01_2b1");
        let drain_enter = Arc::new(TimedBarrier::new(2, "aud01_t02b1_drain_enter"));
        let drain_release = Arc::new(TimedBarrier::new(2, "aud01_t02b1_drain_release"));
        {
            let de = Arc::clone(&drain_enter);
            let dr = Arc::clone(&drain_release);
            storage.push_list_locks_hook(move |_| {
                de.wait();
                dr.wait();
                None
            });
        }

        let worker_storage = Arc::clone(&storage);
        let worker = thread::spawn(move || {
            drain_enter.wait();
            assert_eq!(worker_storage.list_locks_calls.load(Ordering::SeqCst), 2);
            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_2b1");
            drain_release.wait();
        });

        let final_state = sess.run_until_stopped(None);
        worker.join().unwrap();

        assert_eq!(final_state, DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert!(sess.cleanup_errors().is_empty());
        assert!(!transport.events.lock().unwrap().contains(&"resume_ready"));
    }

    // Subcase B: Drain Call #2 encounters transient Storage Error (OQ-M05-02 preserves Ready + diagnostic), then re-Drain succeeds.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t02b1_err",
        );
        let control = sess.control_handle().unwrap();
        let (resume_tx, resume_rx) = mpsc::channel();
        transport.set_resume_ready_notify(resume_tx);

        // Call #1 (precheck): Quiescent.
        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );

        // Call #2 (Drain quiescence check): transient Storage Error -> resumes Ready, logs diagnostic.
        storage.push_list_locks_hook(|_| {
            Some(Err(AppError::Storage {
                operation: "list_execution_locks".to_string(),
                message: "transient storage failure on drain".to_string(),
            }))
        });

        let worker_control = control.clone();
        let worker = thread::spawn(move || {
            resume_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("aud01_t02b1_b resume_ready timeout");
            wait_until_state(
                &worker_control,
                DaemonState::Ready,
                Duration::from_secs(5),
                "aud01_t02b1_b_wait_ready",
            );
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
        });

        let final_state = sess.run_until_stopped(None);
        worker.join().unwrap();

        assert_eq!(final_state, DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert!(sess.cleanup_errors().is_empty());
        let diags = sess.runtime_diagnostics();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].source, "process_control_event.drain");
        assert_eq!(diags[0].error_category, "storage");
        assert_eq!(diags[0].error_code, "list_execution_locks");
    }
}

#[test]
fn aud01_test_02b_2_refuse_if_busy_in_flight_barrier_drain_promotion_busy_and_storage_error() {
    // Subcase A: In-flight RefuseIfBusy encounters Busy lock while promoted to Drain.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t02b2_busy",
        );
        let control = sess.control_handle().unwrap();

        let ref_enter = Arc::new(TimedBarrier::new(2, "aud01_t02b2_a_ref_enter"));
        let ref_proceed = Arc::new(TimedBarrier::new(2, "aud01_t02b2_a_ref_proceed"));
        let drain_enter = Arc::new(TimedBarrier::new(2, "aud01_t02b2_a_drain_enter"));
        let drain_release = Arc::new(TimedBarrier::new(2, "aud01_t02b2_a_drain_release"));

        // Call #1 (precheck): Quiescent.
        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        // Call #2 (RefuseIfBusy check_quiescent): pause at barrier, then become Busy.
        {
            let re = Arc::clone(&ref_enter);
            let rp = Arc::clone(&ref_proceed);
            let clk = Arc::clone(&clock);
            storage.push_list_locks_hook(move |st| {
                re.wait();
                rp.wait();
                insert_active_non_singleton_lock(st, &clk, "change_request:aud01_2b2");
                None
            });
        }
        // Call #3 (Drain check_quiescent): prove Drain entered cleanly, then clear lock.
        {
            let de = Arc::clone(&drain_enter);
            let dr = Arc::clone(&drain_release);
            storage.push_list_locks_hook(move |_| {
                de.wait();
                dr.wait();
                None
            });
        }

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(storage.list_locks_calls.load(Ordering::SeqCst), 1);

        let worker_control = control.clone();
        let worker_storage = Arc::clone(&storage);
        let worker = thread::spawn(move || {
            ref_enter.wait();
            assert_eq!(worker_control.state(), DaemonState::Draining);
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
            ref_proceed.wait();

            drain_enter.wait();
            assert_eq!(worker_storage.list_locks_calls.load(Ordering::SeqCst), 3);
            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_2b2");
            drain_release.wait();
        });

        let final_state = sess.run_until_stopped(None);
        worker.join().unwrap();

        assert_eq!(final_state, DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert!(sess.cleanup_errors().is_empty());
        assert!(sess.runtime_diagnostics().is_empty());
        assert!(!transport.events.lock().unwrap().contains(&"resume_ready"));
    }

    // Subcase B: In-flight RefuseIfBusy encounters Storage Error while promoted to Drain -> preserved via RuntimeDiagnostic!
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t02b2_err",
        );
        let control = sess.control_handle().unwrap();

        let ref_enter = Arc::new(TimedBarrier::new(2, "aud01_t02b2_b_ref_enter"));
        let ref_proceed = Arc::new(TimedBarrier::new(2, "aud01_t02b2_b_ref_proceed"));
        let drain_enter = Arc::new(TimedBarrier::new(2, "aud01_t02b2_b_drain_enter"));
        let drain_release = Arc::new(TimedBarrier::new(2, "aud01_t02b2_b_drain_release"));

        // Call #1 (precheck): Quiescent.
        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        // Call #2 (RefuseIfBusy): barrier -> transient Storage Error.
        {
            let re = Arc::clone(&ref_enter);
            let rp = Arc::clone(&ref_proceed);
            storage.push_list_locks_hook(move |_| {
                re.wait();
                rp.wait();
                Some(Err(AppError::Storage {
                    operation: "list_execution_locks".to_string(),
                    message: "simulated refuse_if_busy storage failure".to_string(),
                }))
            });
        }
        // Call #3 (Drain): enters cleanly and drains to Stopped.
        {
            let de = Arc::clone(&drain_enter);
            let dr = Arc::clone(&drain_release);
            storage.push_list_locks_hook(move |_| {
                de.wait();
                dr.wait();
                None
            });
        }

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );

        let worker_control = control.clone();
        let worker_storage = Arc::clone(&storage);
        let worker = thread::spawn(move || {
            ref_enter.wait();
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
            ref_proceed.wait();

            drain_enter.wait();
            assert_eq!(worker_storage.list_locks_calls.load(Ordering::SeqCst), 3);
            drain_release.wait();
        });

        let final_state = sess.run_until_stopped(None);
        worker.join().unwrap();

        assert_eq!(final_state, DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert!(sess.cleanup_errors().is_empty());
        assert!(!transport.events.lock().unwrap().contains(&"resume_ready"));

        let diags = sess.runtime_diagnostics();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].source, "process_control_event.refuse_if_busy");
        assert_eq!(diags[0].error_category, "storage");
        assert_eq!(diags[0].error_code, "list_execution_locks");
        assert!(diags[0].superseded_by_drain);
    }
}

#[test]
fn aud01_test_02b_3_promotion_first_vs_rollback_first_deterministic() {
    // Ordering 1: Promotion acquires admission before rollback -> rollback refused -> Drain completes without resume_ready.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t02b3_prom_first",
        );
        let control = sess.control_handle().unwrap();

        let ref_enter = Arc::new(TimedBarrier::new(2, "aud01_t02b3_o1_ref_enter"));
        let ref_proceed = Arc::new(TimedBarrier::new(2, "aud01_t02b3_o1_ref_proceed"));

        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        {
            let re = Arc::clone(&ref_enter);
            let rp = Arc::clone(&ref_proceed);
            let clk = Arc::clone(&clock);
            storage.push_list_locks_hook(move |st| {
                re.wait();
                rp.wait();
                insert_active_non_singleton_lock(st, &clk, "change_request:aud01_2b3_p");
                None
            });
        }
        storage.push_list_locks_hook(|st| {
            st.locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_2b3_p");
            None
        });

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );

        let worker_control = control.clone();
        let worker = thread::spawn(move || {
            ref_enter.wait();
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
            ref_proceed.wait();
        });

        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        worker.join().unwrap();
        assert!(!transport.events.lock().unwrap().contains(&"resume_ready"));
    }

    // Ordering 2A: Idle rollback completes first -> resume_ready notification -> Drain starts fresh attempt from Ready.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Auto,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t02b3_rb_idle",
        );
        let control = sess.control_handle().unwrap();
        let (resume_tx, resume_rx) = mpsc::channel();
        transport.set_resume_ready_notify(resume_tx);

        clock.advance_secs(901);
        insert_active_non_singleton_lock(&storage, &clock, "change_request:aud01_2b3_rb_idle");

        let worker_control = control.clone();
        let worker_storage = Arc::clone(&storage);
        let worker = thread::spawn(move || {
            resume_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("aud01_t02b3_o2a resume_ready timeout");
            wait_until_state(
                &worker_control,
                DaemonState::Ready,
                Duration::from_secs(5),
                "aud01_t02b3_o2a_wait_ready",
            );
            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_2b3_rb_idle");
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
        });

        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        worker.join().unwrap();
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert!(transport.events.lock().unwrap().contains(&"resume_ready"));
    }

    // Ordering 2B: RefuseIfBusy rollback completes first -> Drain starts fresh attempt from Ready.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t02b3_rb_refuse",
        );
        let control = sess.control_handle().unwrap();
        let ref_checked = Arc::new(TimedBarrier::new(2, "aud01_t02b3_o2b_ref_checked"));

        // Call #1 (precheck): Quiescent.
        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        // Call #2 (RefuseIfBusy check_quiescent): make Busy & signal rollback is next.
        {
            let rc = Arc::clone(&ref_checked);
            let clk = Arc::clone(&clock);
            storage.push_list_locks_hook(move |st| {
                insert_active_non_singleton_lock(st, &clk, "change_request:aud01_2b3_rb_ref");
                rc.wait();
                None
            });
        }

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );

        let worker_control = control.clone();
        let worker_storage = Arc::clone(&storage);
        let worker = thread::spawn(move || {
            ref_checked.wait();
            wait_until_state(
                &worker_control,
                DaemonState::Ready,
                Duration::from_secs(5),
                "aud01_t02b3_o2b_wait_ready",
            );
            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_2b3_rb_ref");
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
        });

        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        worker.join().unwrap();
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
    }
}

#[test]
fn aud01_test_03_duplicate_drain_coalescing_and_deadline_preservation() {
    // Part A: Duplicate Drain { 60 } coalesces onto active Drain { 10 } without extending 10s deadline.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t03_a",
        );
        insert_active_non_singleton_lock(&storage, &clock, "change_request:aud01_t03_a");
        let control = sess.control_handle().unwrap();
        let (resume_tx, resume_rx) = mpsc::channel();
        transport.set_resume_ready_notify(resume_tx);

        let drain_enter = Arc::new(TimedBarrier::new(2, "aud01_t03_a_drain_enter"));
        let drain_proceed = Arc::new(TimedBarrier::new(2, "aud01_t03_a_drain_proceed"));
        {
            let de = Arc::clone(&drain_enter);
            let dp = Arc::clone(&drain_proceed);
            storage.push_list_locks_hook(move |_| {
                de.wait();
                dp.wait();
                None
            });
        }

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::Drain { timeout_secs: 10 })
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );

        let worker_control = control.clone();
        let worker_storage = Arc::clone(&storage);
        let worker_clock = Arc::clone(&clock);
        let worker = thread::spawn(move || {
            drain_enter.wait();
            for _ in 0..3 {
                assert_eq!(
                    worker_control
                        .request_shutdown(ShutdownMode::Drain { timeout_secs: 60 })
                        .unwrap(),
                    ShutdownOutcome::RequestAccepted
                );
            }
            // Advance 11s (>10s original deadline, <60s): proves deadline was NOT extended!
            worker_clock.advance_secs(11);
            drain_proceed.wait();

            if let Err(err) = resume_rx.recv_timeout(Duration::from_secs(5)) {
                panic!(
                    "aud01_test_03 Part A timed out at stage 'await_resume_ready' waiting for state Ready (actual={:?}): {err:?}",
                    worker_control.state()
                );
            }
            wait_until_state(
                &worker_control,
                DaemonState::Ready,
                Duration::from_secs(5),
                "aud01_t03_a_wait_ready",
            );
            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_t03_a");
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 10 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
        });

        let final_state = sess.run_until_stopped(None);
        worker.join().unwrap();

        assert_eq!(final_state, DaemonState::Stopped);
        assert_eq!(transport.cleanups.load(Ordering::SeqCst), 1);
        assert!(transport.events.lock().unwrap().contains(&"resume_ready"));
    }

    // Part B: Pre-accepted Drain { 10 } combined with ExternalStopSignal (30s) preserves 10s deadline.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let mut sess = boot_aud01_test_session(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud01_t03_b",
        );
        insert_active_non_singleton_lock(&storage, &clock, "change_request:aud01_t03_b");
        let control = sess.control_handle().unwrap();
        let (resume_tx, resume_rx) = mpsc::channel();
        transport.set_resume_ready_notify(resume_tx);

        let sig = Arc::new(ExternalStopSignal::new());
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::Drain { timeout_secs: 10 })
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        sig.notify();

        let drain_enter = Arc::new(TimedBarrier::new(2, "aud01_t03_b_drain_enter"));
        let drain_proceed = Arc::new(TimedBarrier::new(2, "aud01_t03_b_drain_proceed"));
        {
            let de = Arc::clone(&drain_enter);
            let dp = Arc::clone(&drain_proceed);
            storage.push_list_locks_hook(move |_| {
                de.wait();
                dp.wait();
                None
            });
        }

        let worker_control = control.clone();
        let worker_storage = Arc::clone(&storage);
        let worker_clock = Arc::clone(&clock);
        let worker = thread::spawn(move || {
            drain_enter.wait();
            worker_clock.advance_secs(11);
            drain_proceed.wait();

            if let Err(err) = resume_rx.recv_timeout(Duration::from_secs(5)) {
                panic!(
                    "aud01_test_03 Part B timed out at stage 'await_resume_ready' waiting for state Ready (actual={:?}): {err:?}",
                    worker_control.state()
                );
            }
            wait_until_state(
                &worker_control,
                DaemonState::Ready,
                Duration::from_secs(5),
                "aud01_t03_b_wait_ready",
            );
            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("change_request:aud01_t03_b");
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 10 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
        });

        assert_eq!(
            sess.run_until_stopped_with_signal(Some(&sig)),
            DaemonState::Stopped
        );
        worker.join().unwrap();
        assert_eq!(transport.cleanups.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn aud01_test_04_control_channel_closed_prevents_phantom_draining() {
    let storage = Arc::new(MockStorage::new());
    let transport = Arc::new(RecordingTransport::new());
    let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

    let sess =
        boot_aud01_test_session(DaemonMode::Explicit, storage, transport, clock, "aud01_t04");
    let control = sess.control_handle().unwrap();
    drop(sess);

    assert_eq!(control.state(), DaemonState::Ready);

    let err_drain = control
        .request_shutdown(ShutdownMode::Drain { timeout_secs: 10 })
        .expect_err("closed receiver must reject Drain");
    assert!(matches!(
        err_drain,
        AppError::Conflict { ref kind, .. } if kind == "DAEMON_CONTROL_CHANNEL_CLOSED"
    ));
    assert_eq!(control.state(), DaemonState::Ready);

    let err_refuse = control
        .request_shutdown(ShutdownMode::RefuseIfBusy)
        .expect_err("closed receiver must reject RefuseIfBusy");
    assert!(matches!(
        err_refuse,
        AppError::Conflict { ref kind, .. } if kind == "DAEMON_CONTROL_CHANNEL_CLOSED"
    ));
    assert_eq!(control.state(), DaemonState::Ready);
}

#[allow(clippy::type_complexity)]
fn boot_reaud_session_with_os(
    mode: DaemonMode,
    storage: Arc<MockStorage>,
    transport: Arc<RecordingTransport>,
    clock: Arc<VirtualClock>,
    tag: &str,
) -> (OwnedDaemonSession, Arc<MockOsPort>) {
    let os = Arc::new(MockOsPort {
        outcome_busy: AtomicBool::new(false),
        released_count: Arc::new(AtomicUsize::new(0)),
        liveness: ProcessLiveness::Dead,
    });
    let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
    let storage_for_reset = Arc::clone(&storage);
    let sess = OwnedDaemonSession::boot(
        DaemonConfig {
            mode,
            heartbeat_interval_secs: 60,
            drain_poll_ms: 5,
            ..DaemonConfig::default()
        },
        dummy_identity(tag),
        302,
        1_700_000_000_000,
        Arc::clone(&os) as Arc<dyn OsSingletonPort>,
        transport,
        clock,
        None,
        Box::new(move |_| Ok((storage, api, Box::new(|_, _| {})))),
    )
    .expect("boot reaud test session");
    storage_for_reset
        .list_locks_calls
        .store(0, Ordering::SeqCst);
    (sess, os)
}

#[test]
fn reaud01_malformed_lock_vs_fatal_fencing_integration() {
    // 1. Runtime quiescence malformed non-singleton lock -> MALFORMED_EXECUTION_LOCK, stays Ready + diagnostic, then clean Drain stops cleanly.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));
        let (resume_tx, resume_rx) = mpsc::channel();
        transport.set_resume_ready_notify(resume_tx);

        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Auto,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "reaud01_malformed_rt",
        );
        let control = sess.control_handle().unwrap();

        storage.locks.lock().unwrap().insert(
            "run:malformed_it".to_string(),
            ExecutionLockInfo {
                resource_key: "run:malformed_it".to_string(),
                owner_id: "worker:corrupt".to_string(),
                fencing_token: 1,
                heartbeat_at: clock.now_utc().to_rfc3339_utc(),
                expires_at: "not-rfc3339".to_string(),
            },
        );
        clock.advance_secs(901);

        let worker_control = control.clone();
        let worker_storage = Arc::clone(&storage);
        let worker = thread::spawn(move || {
            resume_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("malformed lock idle rollback must resume Ready");
            worker_control.set_active_workers(1);
            wait_until_state(
                &worker_control,
                DaemonState::Ready,
                Duration::from_secs(5),
                "reaud01_malformed_wait_ready",
            );
            let diags = worker_control.runtime_diagnostics();
            assert!(
                !diags.is_empty(),
                "expected MALFORMED_EXECUTION_LOCK diagnostic"
            );
            assert_eq!(diags[0].error_code, "MALFORMED_EXECUTION_LOCK");

            worker_storage
                .locks
                .lock()
                .unwrap()
                .remove("run:malformed_it");
            worker_control.set_active_workers(0);
            assert_eq!(
                worker_control
                    .request_shutdown(ShutdownMode::Drain { timeout_secs: 10 })
                    .unwrap(),
                ShutdownOutcome::RequestAccepted
            );
        });

        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        worker.join().unwrap();
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    }

    // 2. Startup recovery malformed non-singleton lock -> BootFailure FailedClosed with MALFORMED_EXECUTION_LOCK.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let api = Arc::new(MockPlatformApi::new(Arc::clone(&transport)));
        storage.locks.lock().unwrap().insert(
            "run:malformed_boot_it".to_string(),
            ExecutionLockInfo {
                resource_key: "run:malformed_boot_it".to_string(),
                owner_id: "worker:corrupt".to_string(),
                fencing_token: 1,
                heartbeat_at: clock.now_utc().to_rfc3339_utc(),
                expires_at: "bad-boot-ts".to_string(),
            },
        );
        let fail = OwnedDaemonSession::boot(
            DaemonConfig::default(),
            dummy_identity("reaud01_malformed_boot"),
            303,
            1_700_000_000_000,
            Arc::clone(&os) as Arc<dyn OsSingletonPort>,
            transport,
            clock,
            None,
            Box::new(move |_| Ok((storage, api, Box::new(|_, _| {})))),
        )
        .err()
        .expect("startup recovery must reject malformed non-singleton lock");
        assert_eq!(fail.state, DaemonState::FailedClosed);
        assert!(matches!(
            fail.error,
            AppError::Conflict { ref kind, .. } if kind == "MALFORMED_EXECUTION_LOCK"
        ));
    }

    // 3. Quiescence lock listing returning STALE_SINGLETON_FENCING / LOCK_OWNERSHIP_UNCERTAIN escalates FailedClosed + 0 DB releases.
    for fatal_kind in ["STALE_SINGLETON_FENCING", "LOCK_OWNERSHIP_UNCERTAIN"] {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            fatal_kind,
        );
        let control = sess.control_handle().unwrap();

        // Call #1 (RefuseIfBusy precheck): Quiescent; Call #2 (Drain/RefuseIfBusy loop): Fatal singleton fencing error.
        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        let fk = fatal_kind.to_string();
        storage.push_list_locks_hook(move |_| {
            Some(Err(AppError::Conflict {
                kind: fk,
                message: "simulated storage singleton fencing loss".to_string(),
            }))
        });

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert!(!transport.events.lock().unwrap().contains(&"resume_ready"));
        assert!(sess.cleanup_errors().iter().any(|e| e.contains(fatal_kind)));
    }
}

#[test]
fn reaud02_fatal_fencing_preempts_external_stop_signal_integration() {
    let storage = Arc::new(MockStorage::new());
    let transport = Arc::new(RecordingTransport::new());
    let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

    let (mut sess, os) = boot_reaud_session_with_os(
        DaemonMode::Explicit,
        Arc::clone(&storage),
        Arc::clone(&transport),
        Arc::clone(&clock),
        "reaud02_fatal_preempt",
    );
    let control = sess.control_handle().unwrap();
    let os_sig = ExternalStopSignal::new();

    // Queue BOTH external OS stop signal and fatal fencing event before starting the loop.
    os_sig.notify();
    control.signal_fatal_fencing("fencing_lost_preempt_it");

    assert_eq!(
        sess.run_until_stopped_with_signal(Some(&os_sig)),
        DaemonState::FailedClosed
    );
    assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
    assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    assert!(!transport.events.lock().unwrap().contains(&"begin_draining"));
    assert!(sess
        .cleanup_errors()
        .iter()
        .any(|e| e == "fencing_lost_preempt_it"));
}

#[test]
fn aud22_01_refuse_if_busy_and_idle_shutdown_fatal_preemption_integration() {
    // 1. RefuseIfBusy quiescence check runs concurrently while FatalStorageFencing arrives -> FailedClosed + 0 DB releases.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud22_01_refuse_mid",
        );
        let control = sess.control_handle().unwrap();

        let enter_bar = Arc::new(TimedBarrier::new(2, "aud22_01_ref_enter"));
        let sent_bar = Arc::new(TimedBarrier::new(2, "aud22_01_ref_sent"));
        let enter_hook = Arc::clone(&enter_bar);
        let sent_hook = Arc::clone(&sent_bar);

        // Call #1 (request_shutdown RefuseIfBusy precheck): quiescent
        storage.push_list_locks_hook(|_| Some(Ok(vec![])));
        // Call #2 (process_control_event RefuseIfBusy): synchronize with concurrent fatal fencing signal.
        storage.push_list_locks_hook(move |_| {
            enter_hook.wait();
            sent_hook.wait();
            Some(Ok(vec![]))
        });

        let ctl_sig = control.clone();
        let injector = thread::spawn(move || {
            enter_bar.wait();
            ctl_sig.signal_fatal_fencing("aud22_01_fencing_during_refuse_quiescence");
            sent_bar.wait();
        });

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
        injector.join().unwrap();
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert_eq!(sess.last_shutdown_outcome(), None);
        assert!(sess
            .cleanup_errors()
            .iter()
            .any(|e| e == "aud22_01_fencing_during_refuse_quiescence"));
    }

    // 2. Auto idle shutdown quiescence check runs concurrently while FatalStorageFencing arrives -> FailedClosed + 0 DB releases.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Auto,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "aud22_01_idle_mid",
        );
        let control = sess.control_handle().unwrap();

        let enter_bar = Arc::new(TimedBarrier::new(2, "aud22_01_idle_enter"));
        let sent_bar = Arc::new(TimedBarrier::new(2, "aud22_01_idle_sent"));
        let enter_hook = Arc::clone(&enter_bar);
        let sent_hook = Arc::clone(&sent_bar);

        storage.push_list_locks_hook(move |_| {
            enter_hook.wait();
            sent_hook.wait();
            Some(Ok(vec![]))
        });

        clock.advance_secs(901);
        let ctl_sig = control.clone();
        let injector = thread::spawn(move || {
            enter_bar.wait();
            ctl_sig.signal_fatal_fencing("aud22_01_fencing_during_idle_quiescence");
            sent_bar.wait();
        });

        assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
        injector.join().unwrap();
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert_eq!(sess.last_shutdown_outcome(), None);
        assert!(sess
            .cleanup_errors()
            .iter()
            .any(|e| e == "aud22_01_fencing_during_idle_quiescence"));
    }
}

#[test]
fn reaud22_01_release_gate_during_and_post_release_linearization_integration() {
    // 1. RefuseIfBusy enters release_singleton_lock_in_place(), concurrent signal_fatal_fencing()
    //    hits Releasing gate -> honest 1 release + POST_RELEASE_FATAL_FENCING diagnostic + FailedClosed.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "reaud22_01_during_release",
        );
        let control = sess.control_handle().unwrap();

        let entered_bar = Arc::new(TimedBarrier::new(2, "reaud22_01_it_rel_enter"));
        let sent_bar = Arc::new(TimedBarrier::new(2, "reaud22_01_it_rel_sent"));
        let entered_hook = Arc::clone(&entered_bar);
        let sent_hook = Arc::clone(&sent_bar);
        storage
            .release_hooks
            .lock()
            .unwrap()
            .push_back(Box::new(move || {
                entered_hook.wait();
                sent_hook.wait();
            }));

        let ctl_sig = control.clone();
        let injector = thread::spawn(move || {
            entered_bar.wait();
            ctl_sig.signal_fatal_fencing("it_fencing_during_release");
            sent_bar.wait();
        });

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
        injector.join().unwrap();
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert_eq!(sess.last_shutdown_outcome(), None);
        assert!(sess.runtime_diagnostics().iter().any(|d| {
            d.source == "signal_fatal_fencing.during_release"
                && d.error_code == "POST_RELEASE_FATAL_FENCING"
        }));
    }

    // 2. Clean VerifiedOwned shutdown reaches StoppedCleanly (1 release), then post-seal
    //    signal_fatal_fencing() records post_release diagnostic without corrupting completed release.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "reaud22_01_post_release",
        );
        let control = sess.control_handle().unwrap();

        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        assert_eq!(
            sess.last_shutdown_outcome(),
            Some(ShutdownOutcome::StoppedCleanly)
        );
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);

        control.signal_fatal_fencing("it_fencing_post_release");
        assert_eq!(sess.state(), DaemonState::Stopped);
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert!(sess.runtime_diagnostics().iter().any(|d| {
            d.source == "signal_fatal_fencing.post_release"
                && d.error_code == "POST_RELEASE_FATAL_FENCING"
        }));
    }
}

struct IncompleteOnStopTransport {
    control: Mutex<Option<Arc<dyn DaemonControlHandle>>>,
}

impl IncompleteOnStopTransport {
    fn new() -> Self {
        Self {
            control: Mutex::new(None),
        }
    }
}

impl DaemonTransportHook for IncompleteOnStopTransport {
    fn bind_endpoint(&self, _ctx: &DaemonBootContext) -> AppResult<()> {
        Ok(())
    }

    fn start_serving(&self, control: Arc<dyn DaemonControlHandle>) -> AppResult<()> {
        *self.control.lock().unwrap() = Some(control);
        Ok(())
    }

    fn begin_draining(&self) {}

    fn resume_ready(&self) {}

    fn stop_and_cleanup(&self) {
        if let Some(ctrl) = self.control.lock().unwrap().as_ref() {
            ctrl.signal_transport_teardown_incomplete(
                "PENDING_IO_COMPLETION_UNCONFIRMED",
                "simulated unconfirmed pending IRP at teardown budget",
            );
        }
    }
}

#[test]
fn slice2_daemon_control_handle_snapshot_fencing_and_incomplete_os_guard_retention() {
    // 1. status_snapshot + notify_if_fatal_fencing behavior
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));

        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "slice2_snapshot_and_fencing",
        );
        let control = sess.control_handle().unwrap();
        let snap = control.status_snapshot();
        assert_eq!(snap.mode, DaemonMode::Explicit);
        assert_eq!(snap.state, DaemonState::Ready);
        assert_eq!(snap.shutdown_phase, ShutdownPhase::Active);
        assert_eq!(snap.profile_hash, sess.identity().profile_hash);
        assert_eq!(snap.pid, 302);
        assert_eq!(snap.in_flight_work, 0);

        // Non-fencing error does not escalate.
        control.notify_if_fatal_fencing(&AppError::Domain {
            message: "benign error".to_string(),
        });
        assert_eq!(control.state(), DaemonState::Ready);

        // Fatal singleton fencing escalates to FailedClosed without releasing DB singleton.
        control.notify_if_fatal_fencing(&AppError::Conflict {
            kind: "STALE_SINGLETON_FENCING".to_string(),
            message: "secret path C:\\secret\\db".to_string(),
        });
        assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
        // Normal fatal fencing (without incomplete transport teardown) still releases OS guard cleanly.
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
        assert!(!sess.is_os_guard_retained_incomplete());
    }

    // 2. Incomplete transport teardown retains os_guard, skips DB release + heartbeat join, and
    //    leak_retained_terminal_handles_for_process_exit() preserves released_count == 0 on drop.
    {
        let storage = Arc::new(MockStorage::new());
        // Hold a release hook so any accidental Heartbeat join / DB release would be caught.
        let transport = Arc::new(IncompleteOnStopTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));
        let os = Arc::new(MockOsPort {
            outcome_busy: AtomicBool::new(false),
            released_count: Arc::new(AtomicUsize::new(0)),
            liveness: ProcessLiveness::Dead,
        });
        let api = Arc::new(MockPlatformApi::new(Arc::new(RecordingTransport::new())));
        let storage_for_boot = Arc::clone(&storage);
        let mut sess = OwnedDaemonSession::boot(
            DaemonConfig {
                mode: DaemonMode::Explicit,
                heartbeat_interval_secs: 60,
                drain_poll_ms: 5,
                ..DaemonConfig::default()
            },
            dummy_identity("slice2_incomplete_retain"),
            303,
            1_700_000_000_000,
            Arc::clone(&os) as Arc<dyn OsSingletonPort>,
            transport,
            clock,
            None,
            Box::new(move |_| Ok((storage_for_boot, api, Box::new(|_, _| {})))),
        )
        .expect("boot incomplete test session");

        let control = sess.control_handle().unwrap();
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::FailedClosed);
        assert!(sess.is_os_guard_retained_incomplete());
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 0);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 0);

        sess.leak_retained_terminal_handles_for_process_exit();
        drop(sess);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 0);
    }

    // 3. Clean path still performs full Heartbeat join + DB release + os_guard.release() -> Stopped.
    {
        let storage = Arc::new(MockStorage::new());
        let transport = Arc::new(RecordingTransport::new());
        let clock = Arc::new(VirtualClock::new(UtcTimestamp::now()));
        let (mut sess, os) = boot_reaud_session_with_os(
            DaemonMode::Explicit,
            Arc::clone(&storage),
            Arc::clone(&transport),
            Arc::clone(&clock),
            "slice2_clean_release",
        );
        let control = sess.control_handle().unwrap();
        assert_eq!(
            control
                .request_shutdown(ShutdownMode::RefuseIfBusy)
                .unwrap(),
            ShutdownOutcome::RequestAccepted
        );
        assert_eq!(sess.run_until_stopped(None), DaemonState::Stopped);
        assert!(!sess.is_os_guard_retained_incomplete());
        assert_eq!(storage.release_singleton_calls.load(Ordering::SeqCst), 1);
        assert_eq!(os.released_count.load(Ordering::SeqCst), 1);
    }
}
