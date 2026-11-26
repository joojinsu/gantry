use gantry_domain::{
    CorrelationId, DomainResult, MissionId, ProjectId, TaskId, ValidationFileInput,
    ValidationScope, ValidationStatus, ValidatorPort, ValidatorRequest, ValidatorResult,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Input contract for the Engineering Loop `Validating` phase (Mission 04 seam, REV-01).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopValidationInput {
    pub project_id: ProjectId,
    pub mission_id: MissionId,
    pub task_id: Option<TaskId>,
    pub correlation_id: CorrelationId,
    pub validator_id: String,
    pub adapter_profile: String,
    pub target_files: Vec<ValidationFileInput>,
    pub subject_payload: Value,
}

/// Outcome returned by the Engineering Loop `Validating` phase delegating to `ValidatorPort`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopValidationOutcome {
    pub mission_id: MissionId,
    pub task_id: Option<TaskId>,
    pub passed: bool,
    pub result: ValidatorResult,
}

/// REV-01: Engineering Loop `Validating` phase integration seam.
/// Calls the exact same authoritative `ValidatorPort` used by Graph `ValidatorNode`.
/// Full Loop lifecycle orchestration remains reserved for Mission 04.
pub struct LoopValidatingRunner;

impl LoopValidatingRunner {
    pub fn execute_validating_phase(
        validator: &dyn ValidatorPort,
        input: &LoopValidationInput,
    ) -> DomainResult<LoopValidationOutcome> {
        let req = ValidatorRequest {
            validator_id: input.validator_id.clone(),
            scope: ValidationScope::LoopValidatingPhase,
            project_id: input.project_id.clone(),
            correlation_id: input.correlation_id.clone(),
            run_id: None,
            node_exec_id: None,
            mission_id: Some(input.mission_id.clone()),
            task_id: input.task_id.clone(),
            adapter_profile: input.adapter_profile.clone(),
            target_files: input.target_files.clone(),
            subject_payload: input.subject_payload.clone(),
        };

        let result = validator.validate(&req)?;
        let passed = !matches!(result.status, ValidationStatus::Fail);

        Ok(LoopValidationOutcome {
            mission_id: input.mission_id.clone(),
            task_id: input.task_id.clone(),
            passed,
            result,
        })
    }
}
