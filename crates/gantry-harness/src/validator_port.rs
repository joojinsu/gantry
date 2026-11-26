use gantry_domain::{
    DiagnosticSeverity, DomainError, DomainResult, HarnessDiagnostic, ValidationStatus,
    ValidatorPort, ValidatorRequest, ValidatorResult,
};
use serde_json::Value;

use crate::diff::sha256_bytes;
use crate::validator::{compute_overall_status, validate_harness_bundle, HarnessSourceFile};

/// Authoritative validator engine version for deterministic report provenance (REV-01).
pub const AUTHORITATIVE_VALIDATOR_VERSION: &str = "1.0.0";

/// REV-01: Single authoritative implementation of `gantry_domain::ValidatorPort`.
/// Both Graph `ValidatorNode` and Engineering Loop `Validating` delegate to this service.
#[derive(Debug, Default, Clone)]
pub struct AuthoritativeHarnessValidator;

impl AuthoritativeHarnessValidator {
    pub fn new() -> Self {
        Self
    }
}

impl ValidatorPort for AuthoritativeHarnessValidator {
    fn validate(&self, request: &ValidatorRequest) -> DomainResult<ValidatorResult> {
        let validator_id = request.validator_id.trim();
        if validator_id.is_empty() {
            return Err(DomainError::InvariantViolation(
                "validator_id must not be empty".to_string(),
            ));
        }

        let mut diagnostics: Vec<HarnessDiagnostic> = Vec::new();

        // 1. Validate Harness files deterministically whenever provided.
        if !request.target_files.is_empty() {
            let source_files: Vec<HarnessSourceFile> = request
                .target_files
                .iter()
                .map(|f| HarnessSourceFile {
                    relative_path: f.relative_path.clone(),
                    bytes: f.bytes.clone(),
                })
                .collect();
            let bundle = validate_harness_bundle(&source_files, &request.adapter_profile);
            diagnostics.extend(bundle.diagnostics);

            // If a specific validator ID (other than built-in generic IDs) is requested,
            // verify it exists and is enabled in the project's Harness bundle.
            if !matches!(
                validator_id,
                "harness_bundle" | "schema_check" | "payload_contract"
            ) {
                let matched = bundle.validators.values().find(|v| v.id == validator_id);
                match matched {
                    None => diagnostics.push(HarnessDiagnostic {
                        code: "VALIDATOR_NOT_REGISTERED".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: None,
                        line: None,
                        column: None,
                        message: format!(
                            "validator '{validator_id}' is not defined in project Harness"
                        ),
                    }),
                    Some(v) if !v.enabled => diagnostics.push(HarnessDiagnostic {
                        code: "VALIDATOR_DISABLED".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: None,
                        line: None,
                        column: None,
                        message: format!("validator '{validator_id}' is disabled in Harness"),
                    }),
                    Some(_) => {}
                }
            }
        } else if validator_id == "harness_bundle" {
            diagnostics.push(HarnessDiagnostic {
                code: "VALIDATOR_EMPTY_BUNDLE".to_string(),
                severity: DiagnosticSeverity::Error,
                path: None,
                line: None,
                column: None,
                message: "harness_bundle validator requires at least one Harness file".to_string(),
            });
        }

        // 2. Evaluate structured subject payload contract when present.
        validate_subject_payload(validator_id, &request.subject_payload, &mut diagnostics);

        // Sort diagnostics deterministically so identical inputs across Graph/Loop yield
        // byte-identical digests.
        diagnostics.sort_by(|a, b| {
            a.code
                .cmp(&b.code)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.column.cmp(&b.column))
                .then_with(|| a.message.cmp(&b.message))
        });

        let status: ValidationStatus = compute_overall_status(&diagnostics);
        let digest_payload = serde_json::json!({
            "validator_id": validator_id,
            "validator_version": AUTHORITATIVE_VALIDATOR_VERSION,
            "status": status.as_str(),
            "diagnostics": &diagnostics,
        });
        let report_digest = format!(
            "sha256:{}",
            sha256_bytes(digest_payload.to_string().as_bytes())
        );

        Ok(ValidatorResult {
            validator_id: validator_id.to_string(),
            validator_version: AUTHORITATIVE_VALIDATOR_VERSION.to_string(),
            scope: request.scope,
            status,
            diagnostics,
            report_digest,
            correlation_id: request.correlation_id.clone(),
        })
    }
}

fn validate_subject_payload(
    validator_id: &str,
    payload: &Value,
    diagnostics: &mut Vec<HarnessDiagnostic>,
) {
    if payload.is_null() {
        return;
    }

    if let Some(obj) = payload.as_object() {
        if let Some(required) = obj.get("required_fields").and_then(Value::as_array) {
            let target = obj.get("data").unwrap_or(payload);
            for field in required.iter().filter_map(Value::as_str) {
                let present = target
                    .as_object()
                    .map(|m| m.get(field).is_some_and(|v| !v.is_null()))
                    .unwrap_or(false);
                if !present {
                    diagnostics.push(HarnessDiagnostic {
                        code: "PAYLOAD_REQUIRED_FIELD_MISSING".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: Some(format!("$.{field}")),
                        line: None,
                        column: None,
                        message: format!(
                            "validator '{validator_id}' requires non-null field '{field}'"
                        ),
                    });
                }
            }
        }

        if obj.get("force_fail").and_then(Value::as_bool) == Some(true) {
            diagnostics.push(HarnessDiagnostic {
                code: "PAYLOAD_EXPLICIT_FAILURE".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some("$.force_fail".to_string()),
                line: None,
                column: None,
                message: format!("validator '{validator_id}' rejected payload (force_fail=true)"),
            });
        }

        if obj.get("force_warn").and_then(Value::as_bool) == Some(true) {
            diagnostics.push(HarnessDiagnostic {
                code: "PAYLOAD_EXPLICIT_WARNING".to_string(),
                severity: DiagnosticSeverity::Warn,
                path: Some("$.force_warn".to_string()),
                line: None,
                column: None,
                message: format!("validator '{validator_id}' emitted warning (force_warn=true)"),
            });
        }
    }
}
