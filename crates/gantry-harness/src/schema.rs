use gantry_domain::ProtectionLevel;
use serde::{Deserialize, Serialize};

use crate::layout::{
    DEFAULT_DOCS_DIR, DEFAULT_POLICIES_DIR, DEFAULT_SKILLS_DIR, DEFAULT_VALIDATORS_DIR,
};

/// Canonical TOML Harness Manifest (`.gantry/harness.toml`).
/// Uses `deny_unknown_fields` so security-sensitive typos fail closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub adapter_profile: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub paths: HarnessManifestPaths,
    #[serde(default)]
    pub protected_paths: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub secret_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessManifestPaths {
    #[serde(default = "default_policies_dir")]
    pub policies: String,
    #[serde(default = "default_validators_dir")]
    pub validators: String,
    #[serde(default = "default_skills_dir")]
    pub skills: String,
    #[serde(default = "default_docs_dir")]
    pub docs: String,
}

impl Default for HarnessManifestPaths {
    fn default() -> Self {
        Self {
            policies: default_policies_dir(),
            validators: default_validators_dir(),
            skills: default_skills_dir(),
            docs: default_docs_dir(),
        }
    }
}

fn default_policies_dir() -> String {
    DEFAULT_POLICIES_DIR.to_string()
}

fn default_validators_dir() -> String {
    DEFAULT_VALIDATORS_DIR.to_string()
}

fn default_skills_dir() -> String {
    DEFAULT_SKILLS_DIR.to_string()
}

fn default_docs_dir() -> String {
    DEFAULT_DOCS_DIR.to_string()
}

/// Canonical TOML Policy Definition (`.gantry/policies/*.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDocument {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub path_rules: Vec<PathPolicyRule>,
    #[serde(default)]
    pub approval: ApprovalPolicySection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathPolicyRule {
    pub pattern: String,
    pub level: ProtectionLevel,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalPolicySection {
    #[serde(default = "default_true")]
    pub require_explicit_gate_for_ai: bool,
    #[serde(default = "default_true")]
    pub require_explicit_gate_for_protected: bool,
    #[serde(default)]
    pub allow_self_approval: bool,
    #[serde(default = "default_approval_ttl_minutes")]
    pub approval_ttl_minutes: u32,
}

impl Default for ApprovalPolicySection {
    fn default() -> Self {
        Self {
            require_explicit_gate_for_ai: true,
            require_explicit_gate_for_protected: true,
            allow_self_approval: false,
            approval_ttl_minutes: default_approval_ttl_minutes(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_approval_ttl_minutes() -> u32 {
    60
}

/// Canonical TOML Validator Definition (`.gantry/validators/*.toml`).
/// Configuration data only in Mission 02 — never executes arbitrary commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidatorDocument {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub kind: ValidatorKind,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub target_patterns: Vec<String>,
    #[serde(default)]
    pub required_fields: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidatorKind {
    SchemaCheck,
    PathSafety,
    ReferenceIntegrity,
    PolicyCompliance,
    CustomDeclarative,
}

/// Skill YAML Frontmatter metadata (`.gantry/skills/*.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillFrontmatter {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub refs: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDocument {
    pub frontmatter: SkillFrontmatter,
    pub body: String,
}

/// Reference document optional YAML Frontmatter (`.gantry/docs/*.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceDocFrontmatter {
    pub id: Option<String>,
    pub title: Option<String>,
    pub version: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceDocument {
    pub frontmatter: Option<ReferenceDocFrontmatter>,
    pub body: String,
}
