//! Project Harness Core: canonical layout, TOML Manifest/Policy/Validator parsers,
//! Markdown + YAML Frontmatter Skill parser, deterministic validation, policy-weakening
//! detection, deterministic diff/plan hashing, and planner extension seam.

pub mod diff;
pub mod layout;
pub mod parser;
pub mod planner;
pub mod schema;
pub mod validator;
pub mod validator_port;

use gantry_domain::{ApprovalMode, ChangeOrigin, ChangeRequestId, ChangeRequestStatus, ProjectId};
use serde::{Deserialize, Serialize};

pub use diff::{
    compute_plan_hash, generate_unified_diff, is_binary_bytes, sha256_bytes, CanonicalPlanOpDigest,
};
pub use layout::{
    classify_artifact_path, default_protection_level, glob_matches, is_forbidden_relative_path,
    normalize_project_relative_path, DEFAULT_DOCS_DIR, DEFAULT_GRAPHS_DIR, DEFAULT_POLICIES_DIR,
    DEFAULT_SKILLS_DIR, DEFAULT_VALIDATORS_DIR, HARNESS_ROOT_DIR, INTERNAL_BACKUP_DIR,
    INTERNAL_STAGING_DIR, MANIFEST_REL_PATH, MAX_ARTIFACT_FILE_BYTES, MAX_PLAN_OPERATIONS,
    MAX_PLAN_TOTAL_BYTES, MAX_SCAN_ARTIFACTS, MAX_SCAN_DEPTH, SUPPORTED_SCHEMA_VERSION,
};
pub use parser::{
    parse_manifest, parse_policy, parse_reference_doc, parse_skill, parse_validator,
    split_yaml_frontmatter, ParseOutcome,
};
pub use planner::{ChangePlannerInput, ChangePlannerPort, PlannedFileOp, PlannedProposal};
pub use schema::{
    ApprovalPolicySection, HarnessManifest, HarnessManifestPaths, PathPolicyRule, PolicyDocument,
    ReferenceDocFrontmatter, ReferenceDocument, SkillDocument, SkillFrontmatter, ValidatorDocument,
    ValidatorKind,
};
pub use validator::{
    compute_overall_status, resolve_protection_level, validate_harness_bundle,
    validate_proposed_change, ClassifiedArtifact, HarnessSourceFile, ValidatedHarnessState,
};
pub use validator_port::{AuthoritativeHarnessValidator, AUTHORITATIVE_VALIDATOR_VERSION};

/// Canonical configuration format baseline ratified by OD-003.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HarnessConfigFormat {
    /// Harness Manifest, Policy, and Validator configuration.
    Toml,
    /// Skills and Reference Documents (Markdown + YAML Frontmatter).
    MarkdownWithYamlFrontmatter,
}

/// Foundational metadata descriptor for a Harness Change Request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequestDescriptor {
    pub change_id: ChangeRequestId,
    pub project_id: ProjectId,
    pub origin: ChangeOrigin,
    pub approval_mode: ApprovalMode,
    pub status: ChangeRequestStatus,
}

impl ChangeRequestDescriptor {
    pub fn new_requested(
        project_id: ProjectId,
        origin: ChangeOrigin,
        approval_mode: ApprovalMode,
    ) -> Self {
        Self {
            change_id: ChangeRequestId::new(),
            project_id,
            origin,
            approval_mode,
            status: ChangeRequestStatus::Requested,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gantry_domain::{ChangeOperationKind, DiagnosticSeverity, ValidationStatus};

    const VALID_MANIFEST: &str = r#"
schema_version = 1
id = "demo-harness"
name = "Demo Harness"
version = "1.0.0"
adapter_profile = "rust-sqlite"
protected_paths = [".gantry/harness.toml", ".gantry/policies/**"]
secret_refs = ["keychain://gantry/openai_api_key"]
"#;

    const VALID_POLICY: &str = r#"
schema_version = 1
id = "core-policy"
version = "1.0.0"

[[path_rules]]
pattern = ".gantry/policies/**"
level = "Protected"
rationale = "Policies require explicit approval"

[approval]
require_explicit_gate_for_ai = true
require_explicit_gate_for_protected = true
allow_self_approval = false
approval_ttl_minutes = 60
"#;

    const VALID_VALIDATOR: &str = r#"
schema_version = 1
id = "schema-check"
version = "1.0.0"
kind = "schema_check"
enabled = true
"#;

    const VALID_SKILL: &str = "---\nid: review-skill\nname: Code Review\nversion: 1.0.0\nrefs:\n  - .gantry/docs/arch.md\n---\n# Review Body\nKeep exact body.\n";

    #[test]
    fn manifest_policy_validator_skill_parse_and_validate_cleanly() {
        let files = vec![
            HarnessSourceFile {
                relative_path: ".gantry/harness.toml".into(),
                bytes: VALID_MANIFEST.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/policies/core.toml".into(),
                bytes: VALID_POLICY.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/validators/schema.toml".into(),
                bytes: VALID_VALIDATOR.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/skills/review.md".into(),
                bytes: VALID_SKILL.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/docs/arch.md".into(),
                bytes: b"# Architecture\n".to_vec(),
            },
        ];

        let state = validate_harness_bundle(&files, "rust-sqlite");
        assert_eq!(
            state.status,
            ValidationStatus::Pass,
            "diags: {:?}",
            state.diagnostics
        );
        assert_eq!(state.artifacts.len(), 5);
        assert_eq!(
            state.skills[".gantry/skills/review.md"].body,
            "# Review Body\nKeep exact body.\n"
        );
    }

    #[test]
    fn unsupported_version_malformed_skill_and_missing_ref_fail() {
        let bad_manifest = VALID_MANIFEST.replace("schema_version = 1", "schema_version = 99");
        let bad_skill = "---\nid: bad-skill\nname: Bad\nversion: 1.0.0\nrefs:\n  - .gantry/docs/missing.md\n---\nBody\n";
        let files = vec![
            HarnessSourceFile {
                relative_path: ".gantry/harness.toml".into(),
                bytes: bad_manifest.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/skills/bad.md".into(),
                bytes: bad_skill.as_bytes().to_vec(),
            },
        ];

        let state = validate_harness_bundle(&files, "rust-sqlite");
        assert_eq!(state.status, ValidationStatus::Fail);
        assert!(state
            .diagnostics
            .iter()
            .any(|d| d.code == "MANIFEST_UNSUPPORTED_VERSION"));
        assert!(state
            .diagnostics
            .iter()
            .any(|d| d.code == "SKILL_MISSING_REFERENCE"));
    }

    #[test]
    fn policy_weakening_and_validator_disabling_are_blocked() {
        let base_files = vec![
            HarnessSourceFile {
                relative_path: ".gantry/harness.toml".into(),
                bytes: VALID_MANIFEST.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/policies/core.toml".into(),
                bytes: VALID_POLICY.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/validators/schema.toml".into(),
                bytes: VALID_VALIDATOR.as_bytes().to_vec(),
            },
        ];
        let baseline = validate_harness_bundle(&base_files, "rust-sqlite");

        let weakened_validator = VALID_VALIDATOR.replace("enabled = true", "enabled = false");
        let proposed_files = vec![
            HarnessSourceFile {
                relative_path: ".gantry/harness.toml".into(),
                bytes: VALID_MANIFEST.as_bytes().to_vec(),
            },
            HarnessSourceFile {
                relative_path: ".gantry/validators/schema.toml".into(),
                bytes: weakened_validator.as_bytes().to_vec(),
            },
        ];
        let proposed = validate_harness_bundle(&proposed_files, "rust-sqlite");

        let diags = validate_proposed_change(
            &baseline,
            &proposed,
            &[
                (
                    ".gantry/policies/core.toml".into(),
                    ChangeOperationKind::Delete,
                ),
                (
                    ".gantry/validators/schema.toml".into(),
                    ChangeOperationKind::Modify,
                ),
            ],
        );
        assert!(diags
            .iter()
            .any(|d| d.code == "POLICY_WEAKENING_POLICY_DELETED"
                && d.severity == DiagnosticSeverity::Error));
        assert!(diags
            .iter()
            .any(|d| d.code == "POLICY_WEAKENING_VALIDATOR_DISABLED"
                && d.severity == DiagnosticSeverity::Error));
    }

    #[test]
    fn path_normalization_blocks_traversal_drive_unc_and_ads() {
        assert_eq!(
            normalize_project_relative_path(".gantry\\skills\\a.md").expect("norm"),
            ".gantry/skills/a.md"
        );
        assert!(normalize_project_relative_path("../escape.toml").is_err());
        assert!(normalize_project_relative_path("/etc/passwd").is_err());
        assert!(normalize_project_relative_path("C:\\Windows\\win.ini").is_err());
        assert!(normalize_project_relative_path("\\\\server\\share\\file").is_err());
        assert!(normalize_project_relative_path(".gantry/a.toml:stream").is_err());
        assert!(normalize_project_relative_path(".gantry/CON.toml").is_err());
    }

    #[test]
    fn plan_hash_is_deterministic_and_sensitive_to_mutation() {
        let op1 = CanonicalPlanOpDigest {
            seq_order: 1,
            relative_path: ".gantry/docs/a.md".into(),
            operation: ChangeOperationKind::Create,
            pre_image_sha256: None,
            post_image_sha256: Some(sha256_bytes(b"hello")),
            is_binary: false,
        };
        let h1 = compute_plan_hash("chg_1", Some("snap_1"), 1, std::slice::from_ref(&op1));
        let h2 = compute_plan_hash("chg_1", Some("snap_1"), 1, std::slice::from_ref(&op1));
        assert_eq!(h1, h2);

        let mut op_mut = op1;
        op_mut.post_image_sha256 = Some(sha256_bytes(b"hello!"));
        let h3 = compute_plan_hash("chg_1", Some("snap_1"), 1, &[op_mut]);
        assert_ne!(h1, h3);
    }
}
