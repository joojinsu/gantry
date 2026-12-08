use gantry_domain::{ChangeRequestStatus, UtcTimestamp};

use crate::commands::RequestContext;
use crate::daemon::ports::ClockPort;
use crate::dto::RecoveryInspection;
use crate::error::{AppError, AppResult};
use crate::graph_dto::GraphRecoveryInspection;
use crate::loop_dto::MissionRecoveryInspection;
use crate::ports::{ExecutionLockInfo, StoragePort, SINGLETON_LOCK_KEY};
use crate::service::PlatformApi;

#[derive(Debug, Clone)]
pub struct StartupRecoveryReport {
    pub stale_expired_non_singleton_locks: Vec<ExecutionLockInfo>,
    pub harness_recovery: RecoveryInspection,
    pub harness_recovered_change_ids: Vec<String>,
    pub graph_recovery: GraphRecoveryInspection,
    pub mission_recovery: MissionRecoveryInspection,
}

/// Fail-Closed startup recovery orchestrator (ADR-0010 Step 10 + Option 2-A).
///
/// Option 2-A rule: Non-singleton locks cannot be proven dead without Phase B-3 owner binding.
/// Any malformed or unexpired non-singleton lock fails closed (`FailedClosed`) without auto-expiry.
pub struct StartupRecoveryCoordinator;

impl StartupRecoveryCoordinator {
    pub fn run_startup_recovery(
        storage: &dyn StoragePort,
        api: &dyn PlatformApi,
        clock: &dyn ClockPort,
        instance_id: &str,
    ) -> AppResult<StartupRecoveryReport> {
        let now = clock.now_utc();
        let all_locks = storage.list_execution_locks()?;
        let mut stale_expired_non_singleton_locks = Vec::new();

        for lock in all_locks {
            if lock.resource_key == SINGLETON_LOCK_KEY {
                continue;
            }
            let expires_at = UtcTimestamp::parse_rfc3339(&lock.expires_at).map_err(|err| {
                AppError::Conflict {
                    kind: "MALFORMED_EXECUTION_LOCK".to_string(),
                    message: format!(
                        "non-singleton lock '{}' has malformed expires_at '{}': {err}",
                        lock.resource_key, lock.expires_at
                    ),
                }
            })?;
            if expires_at >= now {
                return Err(AppError::Conflict {
                    kind: "NON_SINGLETON_LOCK_UNEXPIRED".to_string(),
                    message: format!(
                        "non-singleton lock '{}' owned by '{}' is still unexpired until {}; failing closed",
                        lock.resource_key, lock.owner_id, lock.expires_at
                    ),
                });
            }
            stale_expired_non_singleton_locks.push(lock);
        }

        let sys_ctx = RequestContext::for_system_recovery(format!("daemon:{instance_id}"));
        let recovery_ts = UtcTimestamp::now().to_rfc3339_utc();
        if storage.has_v5_mvp_schema() {
            let _ = storage.mark_inflight_mvp_rows_interrupted(&recovery_ts)?;
        }

        let harness_recovery = api.inspect_harness_recovery(&sys_ctx, None)?;
        let mut harness_recovered_change_ids = Vec::new();
        for cand in &harness_recovery.candidates {
            if !cand.requires_intervention
                && matches!(
                    cand.status,
                    ChangeRequestStatus::Applying | ChangeRequestStatus::Approved
                )
            {
                let _ = api.recover_harness_change(&sys_ctx, &cand.change_id)?;
                harness_recovered_change_ids.push(cand.change_id.to_string());
            }
        }

        // Only inspect and classify GraphRuns and Missions; never silently retry non-idempotent
        // tools or mutate WaitingApproval / Paused / NeedsIntervention states.
        let graph_recovery = api.inspect_graph_recovery(&sys_ctx, None)?;
        let mission_recovery = api.inspect_mission_recovery(&sys_ctx, None)?;

        Ok(StartupRecoveryReport {
            stale_expired_non_singleton_locks,
            harness_recovery,
            harness_recovered_change_ids,
            graph_recovery,
            mission_recovery,
        })
    }
}
