//! Engineering Loop foundational contracts (Mission 01 scope).
//! Full Loop orchestration (Analysis -> Completion) belongs to Mission 04+.

use gantry_domain::{HarnessSnapshotId, MissionId, MissionStatus, ProjectId};
use serde::{Deserialize, Serialize};

/// Foundational Mission header contract referencing an immutable Harness snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionDescriptor {
    pub mission_id: MissionId,
    pub project_id: ProjectId,
    pub snapshot_id: HarnessSnapshotId,
    pub title: String,
    pub status: MissionStatus,
    pub retry_budget: u32,
}

impl MissionDescriptor {
    pub fn new_requested(
        project_id: ProjectId,
        snapshot_id: HarnessSnapshotId,
        title: impl Into<String>,
        retry_budget: u32,
    ) -> Self {
        Self {
            mission_id: MissionId::new(),
            project_id,
            snapshot_id,
            title: title.into(),
            status: MissionStatus::Requested,
            retry_budget,
        }
    }
}
