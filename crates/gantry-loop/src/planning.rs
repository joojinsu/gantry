use std::collections::HashSet;

use gantry_domain::{
    DiagnosticSeverity, HarnessDiagnostic, HarnessSnapshotId, MissionId, PlanOrigin, ProjectId,
    TaskId, ValidationStatus,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionExecutionPolicy {
    #[serde(default = "default_true")]
    pub stop_on_first_failure: bool,
    #[serde(default = "default_true")]
    pub skip_duplicate_same_validator: bool,
}

fn default_true() -> bool {
    true
}

impl Default for MissionExecutionPolicy {
    fn default() -> Self {
        Self {
            stop_on_first_failure: true,
            skip_duplicate_same_validator: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedTaskSpec {
    pub task_id: TaskId,
    pub seq_no: u32,
    pub title: String,
    pub graph_ref: Option<String>,
    pub graph_digest: Option<String>,
    pub validator_id: String,
    pub max_attempts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrozenMissionPlan {
    pub mission_id: MissionId,
    pub project_id: ProjectId,
    pub snapshot_id: HarnessSnapshotId,
    pub plan_origin: PlanOrigin,
    pub ordered_task_ids: Vec<TaskId>,
    pub plan_hash: String,
    pub status: ValidationStatus,
    pub diagnostics: Vec<HarnessDiagnostic>,
}

/// Deterministic planner boundary seam (§5.3).
/// Mission 04 uses Manual / Imported deterministic plans without autonomous AI planning.
pub trait MissionPlannerPort: Send + Sync {
    fn build_plan(
        &self,
        mission_id: &MissionId,
        project_id: &ProjectId,
        snapshot_id: &HarnessSnapshotId,
        plan_origin: PlanOrigin,
        tasks: &[PlannedTaskSpec],
    ) -> FrozenMissionPlan;
}

#[derive(Debug, Default, Clone)]
pub struct DeterministicMissionPlanner;

impl MissionPlannerPort for DeterministicMissionPlanner {
    fn build_plan(
        &self,
        mission_id: &MissionId,
        project_id: &ProjectId,
        snapshot_id: &HarnessSnapshotId,
        plan_origin: PlanOrigin,
        tasks: &[PlannedTaskSpec],
    ) -> FrozenMissionPlan {
        build_and_validate_mission_plan(mission_id, project_id, snapshot_id, plan_origin, tasks)
    }
}

/// Validates task ordering, graph bindings, and freezes a canonical SHA-256 mission `plan_hash`.
pub fn build_and_validate_mission_plan(
    mission_id: &MissionId,
    project_id: &ProjectId,
    snapshot_id: &HarnessSnapshotId,
    plan_origin: PlanOrigin,
    tasks: &[PlannedTaskSpec],
) -> FrozenMissionPlan {
    let mut diagnostics = Vec::new();
    let mut sorted = tasks.to_vec();
    sorted.sort_by_key(|t| (t.seq_no, t.task_id.as_str().to_string()));

    if sorted.is_empty() {
        diagnostics.push(HarnessDiagnostic {
            code: "MISSION_NO_TASKS".to_string(),
            severity: DiagnosticSeverity::Error,
            path: None,
            line: None,
            column: None,
            message: format!("Mission '{mission_id}' must define at least one Task before start"),
        });
    }

    let mut seen_seq = HashSet::new();
    for task in &sorted {
        if !seen_seq.insert(task.seq_no) {
            diagnostics.push(HarnessDiagnostic {
                code: "TASK_DUPLICATE_SEQ_NO".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: format!(
                    "Mission '{mission_id}' has duplicate task seq_no {}",
                    task.seq_no
                ),
            });
        }
        if task.max_attempts == 0 {
            diagnostics.push(HarnessDiagnostic {
                code: "TASK_INVALID_MAX_ATTEMPTS".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: format!(
                    "Task '{}' ({}) max_attempts must be >= 1",
                    task.task_id, task.title
                ),
            });
        }
        let has_graph_ref = task
            .graph_ref
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let has_graph_digest = task
            .graph_digest
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if has_graph_ref && !has_graph_digest {
            diagnostics.push(HarnessDiagnostic {
                code: "TASK_GRAPH_DIGEST_MISSING".to_string(),
                severity: DiagnosticSeverity::Error,
                path: task.graph_ref.clone(),
                line: None,
                column: None,
                message: format!(
                    "Task '{}' (#{} {}) specifies a Graph path without a pinned definition digest",
                    task.task_id, task.seq_no, task.title
                ),
            });
        }
        if task.validator_id.trim().is_empty() {
            diagnostics.push(HarnessDiagnostic {
                code: "TASK_VALIDATOR_MISSING".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: format!(
                    "Task '{}' ({}) must specify a non-empty validator_id",
                    task.task_id, task.title
                ),
            });
        }
    }

    let canonical = serde_json::json!({
        "mission_id": mission_id.as_str(),
        "project_id": project_id.as_str(),
        "snapshot_id": snapshot_id.as_str(),
        "plan_origin": plan_origin.as_str(),
        "tasks": sorted.iter().map(|t| serde_json::json!({
            "task_id": t.task_id.as_str(),
            "seq_no": t.seq_no,
            "graph_ref": t.graph_ref,
            "graph_digest": t.graph_digest,
            "validator_id": t.validator_id,
            "max_attempts": t.max_attempts,
        })).collect::<Vec<_>>(),
    });
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    let plan_hash = format!("sha256:{hex}");

    let status = if diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error)
    {
        ValidationStatus::Fail
    } else {
        ValidationStatus::Pass
    };

    FrozenMissionPlan {
        mission_id: mission_id.clone(),
        project_id: project_id.clone(),
        snapshot_id: snapshot_id.clone(),
        plan_origin,
        ordered_task_ids: sorted.into_iter().map(|t| t.task_id).collect(),
        plan_hash,
        status,
        diagnostics,
    }
}
