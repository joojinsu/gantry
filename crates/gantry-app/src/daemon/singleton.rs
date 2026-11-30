use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::Duration as ChronoDuration;

use crate::daemon::ports::ClockPort;
use crate::daemon::DaemonControlEvent;
use crate::error::{AppError, AppResult};
use crate::ports::StoragePort;

/// Structured daemon owner identifier embedded in `execution_locks.owner_id`
/// for `system:engine:singleton`: `daemon:{instance_id}:pid:{pid}:ts:{started_at_unix_ms}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonOwnerId {
    pub instance_id: String,
    pub pid: u32,
    pub started_at_unix_ms: i64,
}

impl DaemonOwnerId {
    pub fn new(instance_id: impl Into<String>, pid: u32, started_at_unix_ms: i64) -> Self {
        Self {
            instance_id: instance_id.into(),
            pid,
            started_at_unix_ms,
        }
    }

    pub fn format_owner_id(&self) -> String {
        format!(
            "daemon:{}:pid:{}:ts:{}",
            self.instance_id, self.pid, self.started_at_unix_ms
        )
    }

    pub fn parse(raw: &str) -> AppResult<Self> {
        let parts: Vec<&str> = raw.split(':').collect();
        if parts.len() != 6 || parts[0] != "daemon" || parts[2] != "pid" || parts[4] != "ts" {
            return Err(AppError::Conflict {
                kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                message: format!("malformed singleton owner_id '{raw}'"),
            });
        }
        let instance_id = parts[1].trim();
        if instance_id.is_empty() {
            return Err(AppError::Conflict {
                kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                message: "empty instance_id in singleton owner_id".to_string(),
            });
        }
        let pid = parts[3].parse::<u32>().map_err(|_| AppError::Conflict {
            kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
            message: format!("invalid pid in singleton owner_id '{raw}'"),
        })?;
        let started_at_unix_ms = parts[5].parse::<i64>().map_err(|_| AppError::Conflict {
            kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
            message: format!("invalid creation timestamp in singleton owner_id '{raw}'"),
        })?;
        Ok(Self {
            instance_id: instance_id.to_string(),
            pid,
            started_at_unix_ms,
        })
    }
}

/// Active SQLite singleton lease returned after `SingletonCoordinator::claim_singleton`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedSingletonLease {
    pub owner_id: String,
    pub fencing_token: i64,
    pub expires_at: String,
}

/// Two-level inline seal isolating `VerifiedDeadOwnerProof` construction strictly
/// inside `SingletonCoordinator::claim_singleton` (Phase B-1.2.2 + B-1.2.3).
mod coordinator_seal {
    use std::sync::Arc;

    use gantry_domain::UtcTimestamp;

    use super::{ChronoDuration, ClaimedSingletonLease, DaemonOwnerId};
    use crate::daemon::ports::{ClockPort, OsSingletonPort};
    use crate::error::{AppError, AppResult};
    use crate::ports::{StoragePort, SINGLETON_LOCK_KEY, SINGLETON_RELEASED_OWNER_PREFIX};

    mod proof_seal {
        use gantry_domain::UtcTimestamp;

        use super::DaemonOwnerId;
        use crate::daemon::ports::{OsSingletonPort, ProcessLiveness};
        use crate::error::{AppError, AppResult};
        use crate::ports::{ExecutionLockInfo, SINGLETON_LOCK_KEY};

        #[allow(dead_code)]
        struct ExpectedLockSnapshot {
            resource_key: String,
            owner_id: String,
            fencing_token: i64,
            expires_at: String,
        }

        #[allow(dead_code)]
        struct VerifiedDeadProcessEvidence {
            pid: u32,
            started_at_unix_ms: i64,
            verified_at: UtcTimestamp,
        }

        /// Opaque proof binding an OS-verified dead process to a specific SQLite singleton row.
        ///
        /// Cannot be constructed, deserialized, defaulted, or mutated outside `proof_seal`.
        ///
        /// ```compile_fail
        /// use gantry_app::VerifiedDeadOwnerProof;
        /// let _forged = VerifiedDeadOwnerProof {
        ///     resource_key: "system:engine:singleton".to_string(),
        ///     expected_owner_id: "daemon:1:pid:1:ts:1".to_string(),
        ///     expected_fencing_token: 1,
        ///     verified_pid: 1,
        ///     verified_started_at_unix_ms: 1,
        /// };
        /// ```
        ///
        /// ```compile_fail
        /// use gantry_app::{ProcessLiveness, VerifiedDeadOwnerProof};
        /// let _forged = VerifiedDeadOwnerProof::try_new(
        ///     "daemon:1:pid:1:ts:1".to_string(),
        ///     1,
        ///     1,
        ///     1,
        ///     ProcessLiveness::Dead,
        /// );
        /// ```
        ///
        /// ```compile_fail
        /// use gantry_app::VerifiedDeadOwnerProof;
        /// let _forged: VerifiedDeadOwnerProof = serde_json::from_str("{}").unwrap();
        /// ```
        ///
        /// ```compile_fail
        /// use gantry_app::VerifiedDeadOwnerProof;
        /// let _forged = VerifiedDeadOwnerProof::default();
        /// ```
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct VerifiedDeadOwnerProof {
            resource_key: String,
            expected_owner_id: String,
            expected_fencing_token: i64,
            verified_pid: u32,
            verified_started_at_unix_ms: i64,
        }

        impl VerifiedDeadOwnerProof {
            pub fn resource_key(&self) -> &str {
                &self.resource_key
            }

            pub fn expected_owner_id(&self) -> &str {
                &self.expected_owner_id
            }

            pub fn expected_fencing_token(&self) -> i64 {
                self.expected_fencing_token
            }

            pub fn verified_pid(&self) -> u32 {
                self.verified_pid
            }

            pub fn verified_started_at_unix_ms(&self) -> i64 {
                self.verified_started_at_unix_ms
            }
        }

        pub(super) fn verify_and_bind_singleton_dead_owner(
            os_port: &dyn OsSingletonPort,
            lock: &ExecutionLockInfo,
            now: UtcTimestamp,
        ) -> AppResult<VerifiedDeadOwnerProof> {
            if lock.resource_key != SINGLETON_LOCK_KEY {
                return Err(AppError::Conflict {
                    kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                    message: format!(
                        "singleton dead-owner proof requires '{SINGLETON_LOCK_KEY}', got '{}'",
                        lock.resource_key
                    ),
                });
            }

            UtcTimestamp::parse_rfc3339(&lock.expires_at).map_err(|err| AppError::Conflict {
                kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                message: format!(
                    "malformed singleton expires_at '{}': {err}",
                    lock.expires_at
                ),
            })?;

            let snapshot = ExpectedLockSnapshot {
                resource_key: lock.resource_key.clone(),
                owner_id: lock.owner_id.clone(),
                fencing_token: lock.fencing_token,
                expires_at: lock.expires_at.clone(),
            };

            let parsed_owner = DaemonOwnerId::parse(&snapshot.owner_id)?;
            let liveness = os_port
                .verify_process_liveness(parsed_owner.pid, Some(parsed_owner.started_at_unix_ms));

            match liveness {
                ProcessLiveness::Dead => {}
                ProcessLiveness::Alive => {
                    return Err(AppError::Conflict {
                        kind: "SINGLETON_OWNER_ALIVE".to_string(),
                        message: format!(
                            "cannot take over singleton lock held by alive owner '{}' (pid {})",
                            snapshot.owner_id, parsed_owner.pid
                        ),
                    });
                }
                ProcessLiveness::Uncertain => {
                    return Err(AppError::Conflict {
                        kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                        message: format!(
                            "previous singleton owner '{}' (pid {}) liveness is uncertain; failing closed",
                            snapshot.owner_id, parsed_owner.pid
                        ),
                    });
                }
            }

            let evidence = VerifiedDeadProcessEvidence {
                pid: parsed_owner.pid,
                started_at_unix_ms: parsed_owner.started_at_unix_ms,
                verified_at: now,
            };

            // Explicit cross-binding check between DB snapshot and OS dead-process evidence.
            let rebound_owner = DaemonOwnerId::parse(&snapshot.owner_id)?;
            if rebound_owner.pid != evidence.pid
                || rebound_owner.started_at_unix_ms != evidence.started_at_unix_ms
            {
                return Err(AppError::Conflict {
                    kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                    message: "singleton owner snapshot mismatched verified process evidence"
                        .to_string(),
                });
            }

            Ok(VerifiedDeadOwnerProof {
                resource_key: snapshot.resource_key,
                expected_owner_id: snapshot.owner_id,
                expected_fencing_token: snapshot.fencing_token,
                verified_pid: evidence.pid,
                verified_started_at_unix_ms: evidence.started_at_unix_ms,
            })
        }
    }

    pub use proof_seal::VerifiedDeadOwnerProof;

    /// Coordinated singleton claim boundary. Sole caller of `proof_seal::verify_and_bind_singleton_dead_owner`.
    pub struct SingletonCoordinator {
        storage: Arc<dyn StoragePort>,
        os_port: Arc<dyn OsSingletonPort>,
        clock: Arc<dyn ClockPort>,
    }

    impl SingletonCoordinator {
        pub fn new(
            storage: Arc<dyn StoragePort>,
            os_port: Arc<dyn OsSingletonPort>,
            clock: Arc<dyn ClockPort>,
        ) -> Self {
            Self {
                storage,
                os_port,
                clock,
            }
        }

        pub fn claim_singleton(
            &self,
            new_owner: &DaemonOwnerId,
            ttl_seconds: i64,
        ) -> AppResult<ClaimedSingletonLease> {
            self.claim_singleton_inner(new_owner, ttl_seconds, None)
        }

        #[cfg(feature = "test-fault-injection")]
        pub fn claim_singleton_with_pre_claim_hook(
            &self,
            new_owner: &DaemonOwnerId,
            ttl_seconds: i64,
            pre_claim_hook: &dyn Fn() -> AppResult<()>,
        ) -> AppResult<ClaimedSingletonLease> {
            self.claim_singleton_inner(new_owner, ttl_seconds, Some(pre_claim_hook))
        }

        fn claim_singleton_inner(
            &self,
            new_owner: &DaemonOwnerId,
            ttl_seconds: i64,
            pre_claim_hook: Option<&dyn Fn() -> AppResult<()>>,
        ) -> AppResult<ClaimedSingletonLease> {
            let now = self.clock.now_utc();
            let now_utc = now.to_rfc3339_utc();
            let new_owner_str = new_owner.format_owner_id();
            let existing = self.storage.get_execution_lock_info(SINGLETON_LOCK_KEY)?;

            let proof_opt = match existing.as_ref() {
                None => None,
                Some(info) => {
                    UtcTimestamp::parse_rfc3339(&info.expires_at).map_err(|err| {
                        AppError::Conflict {
                            kind: "LOCK_OWNERSHIP_UNCERTAIN".to_string(),
                            message: format!(
                                "malformed singleton expires_at '{}': {err}",
                                info.expires_at
                            ),
                        }
                    })?;
                    if info.owner_id.starts_with(SINGLETON_RELEASED_OWNER_PREFIX) {
                        None
                    } else {
                        Some(proof_seal::verify_and_bind_singleton_dead_owner(
                            &*self.os_port,
                            info,
                            now,
                        )?)
                    }
                }
            };

            if let Some(hook) = pre_claim_hook {
                hook()?;
            }

            let fencing_token = self.storage.claim_singleton_lock(
                &new_owner_str,
                ttl_seconds,
                &now_utc,
                proof_opt.as_ref(),
            )?;

            let expires_at = UtcTimestamp::from_datetime(
                now.as_datetime() + ChronoDuration::seconds(ttl_seconds.max(1)),
            )
            .to_rfc3339_utc();

            Ok(ClaimedSingletonLease {
                owner_id: new_owner_str,
                fencing_token,
                expires_at,
            })
        }
    }
}

pub use coordinator_seal::{SingletonCoordinator, VerifiedDeadOwnerProof};

/// Dedicated `std::thread` singleton heartbeat loop.
/// Never touches the OS Mutex directly; signals ownership loss via `DaemonControlEvent::HeartbeatLost`.
pub struct HeartbeatHandle {
    stop_flag: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl HeartbeatHandle {
    pub fn spawn(
        storage: Arc<dyn StoragePort>,
        clock: Arc<dyn ClockPort>,
        owner_id: String,
        fencing_token: i64,
        ttl_seconds: i64,
        interval: Duration,
        tx: Sender<DaemonControlEvent>,
    ) -> AppResult<Self> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop_flag);
        let builder = thread::Builder::new().name("gantry-daemon-heartbeat".to_string());
        let handle = builder
            .spawn(move || {
                let slice = Duration::from_millis(25);
                loop {
                    let mut elapsed = Duration::ZERO;
                    while elapsed < interval {
                        if thread_stop.load(Ordering::Acquire) {
                            return;
                        }
                        let step = slice.min(interval.saturating_sub(elapsed));
                        thread::sleep(step);
                        elapsed += step;
                    }
                    if thread_stop.load(Ordering::Acquire) {
                        return;
                    }
                    let now_utc = clock.now_utc().to_rfc3339_utc();
                    if let Err(err) = storage.renew_execution_lock(
                        crate::ports::SINGLETON_LOCK_KEY,
                        &owner_id,
                        fencing_token,
                        ttl_seconds,
                        &now_utc,
                    ) {
                        let _ = tx.send(DaemonControlEvent::HeartbeatLost(err.to_string()));
                        return;
                    }
                }
            })
            .map_err(|err| AppError::Configuration {
                message: format!("failed to spawn singleton heartbeat thread: {err}"),
            })?;

        Ok(Self {
            stop_flag,
            join_handle: Some(handle),
        })
    }

    pub fn stop_and_join(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HeartbeatHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}
