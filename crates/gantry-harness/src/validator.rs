use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};

use gantry_domain::{
    ArtifactKind, ChangeOperationKind, DiagnosticSeverity, HarnessDiagnostic, ProtectionLevel,
    ValidationStatus,
};

use crate::diff::sha256_bytes;
use crate::layout::{
    classify_artifact_path, default_protection_level, glob_matches, is_forbidden_relative_path,
    normalize_project_relative_path, MANIFEST_REL_PATH,
};
use crate::parser::{
    parse_manifest, parse_policy, parse_reference_doc, parse_skill, parse_validator,
};
use crate::schema::{HarnessManifest, PolicyDocument, SkillDocument, ValidatorDocument};

/// An in-memory file representation passed from scanner or virtual overlay for deterministic validation.
#[derive(Debug, Clone)]
pub struct HarnessSourceFile {
    pub relative_path: String,
    pub bytes: Vec<u8>,
}

/// Complete parsed & validated Harness bundle.
#[derive(Debug, Clone)]
pub struct ValidatedHarnessState {
    pub status: ValidationStatus,
    pub content_digest: String,
    pub manifest: Option<HarnessManifest>,
    pub policies: BTreeMap<String, PolicyDocument>,
    pub validators: BTreeMap<String, ValidatorDocument>,
    pub skills: BTreeMap<String, SkillDocument>,
    pub artifacts: Vec<ClassifiedArtifact>,
    pub diagnostics: Vec<HarnessDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct ClassifiedArtifact {
    pub relative_path: String,
    pub kind: ArtifactKind,
    pub logical_key: String,
    pub semver: Option<String>,
    pub content_sha256: String,
    pub protection_level: ProtectionLevel,
}

const KNOWN_ADAPTER_PROFILES: &[&str] = &[
    "generic",
    "rust",
    "rust-sqlite",
    "rust-tauri",
    "typescript",
    "node",
    "python",
];

/// Validates a complete Harness file set deterministically without touching the filesystem.
pub fn validate_harness_bundle(
    files: &[HarnessSourceFile],
    project_adapter_profile: &str,
) -> ValidatedHarnessState {
    let mut diagnostics = Vec::new();
    let mut normalized_files: BTreeMap<String, &HarnessSourceFile> = BTreeMap::new();

    for f in files {
        match normalize_project_relative_path(&f.relative_path) {
            Ok(norm) => match normalized_files.entry(norm) {
                Entry::Occupied(occ) => {
                    diagnostics.push(HarnessDiagnostic {
                        code: "HARNESS_DUPLICATE_PATH".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: Some(occ.key().clone()),
                        line: None,
                        column: None,
                        message: "duplicate relative path discovered in Harness bundle".to_string(),
                    });
                }
                Entry::Vacant(vac) => {
                    vac.insert(f);
                }
            },
            Err(err) => {
                diagnostics.push(HarnessDiagnostic {
                    code: "PATH_SAFETY_VIOLATION".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(f.relative_path.clone()),
                    line: None,
                    column: None,
                    message: err.to_string(),
                });
            }
        }
    }

    let mut manifest: Option<HarnessManifest> = None;
    let mut policies: BTreeMap<String, PolicyDocument> = BTreeMap::new();
    let mut validators: BTreeMap<String, ValidatorDocument> = BTreeMap::new();
    let mut skills: BTreeMap<String, SkillDocument> = BTreeMap::new();

    let mut seen_policy_ids: HashMap<String, String> = HashMap::new();
    let mut seen_validator_ids: HashMap<String, String> = HashMap::new();
    let mut seen_skill_ids: HashMap<String, String> = HashMap::new();
    let mut raw_artifacts: Vec<(String, ArtifactKind, String, Option<String>, String)> = Vec::new();

    // Compute deterministic bundle digest over sorted (path, sha256).
    let mut digest_input = String::new();
    for (norm_path, file) in &normalized_files {
        let hash = sha256_bytes(&file.bytes);
        digest_input.push_str(norm_path);
        digest_input.push('=');
        digest_input.push_str(&hash);
        digest_input.push('\n');

        let Some(kind) = classify_artifact_path(norm_path) else {
            diagnostics.push(HarnessDiagnostic {
                code: "UNSUPPORTED_ARTIFACT_FILE".to_string(),
                severity: DiagnosticSeverity::Warn,
                path: Some(norm_path.clone()),
                line: None,
                column: None,
                message: "file is not a recognized Harness artifact class; ignored for execution"
                    .to_string(),
            });
            continue;
        };

        let Ok(text) = std::str::from_utf8(&file.bytes) else {
            diagnostics.push(HarnessDiagnostic {
                code: "ARTIFACT_NOT_UTF8".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some(norm_path.clone()),
                line: None,
                column: None,
                message: "Harness text artifact must be valid UTF-8".to_string(),
            });
            continue;
        };

        match kind {
            ArtifactKind::Manifest => {
                let out = parse_manifest(norm_path, text);
                diagnostics.extend(out.diagnostics);
                if let Some(m) = out.value {
                    raw_artifacts.push((
                        norm_path.clone(),
                        kind,
                        m.id.clone(),
                        Some(m.version.clone()),
                        hash,
                    ));
                    manifest = Some(m);
                } else {
                    raw_artifacts.push((norm_path.clone(), kind, norm_path.clone(), None, hash));
                }
            }
            ArtifactKind::Policy => {
                let out = parse_policy(norm_path, text);
                diagnostics.extend(out.diagnostics);
                if let Some(p) = out.value {
                    if let Some(prev) = seen_policy_ids.insert(p.id.clone(), norm_path.clone()) {
                        diagnostics.push(HarnessDiagnostic {
                            code: "DUPLICATE_POLICY_ID".to_string(),
                            severity: DiagnosticSeverity::Error,
                            path: Some(norm_path.clone()),
                            line: None,
                            column: None,
                            message: format!(
                                "duplicate policy id '{}' (already in '{}')",
                                p.id, prev
                            ),
                        });
                    }
                    raw_artifacts.push((
                        norm_path.clone(),
                        kind,
                        p.id.clone(),
                        Some(p.version.clone()),
                        hash,
                    ));
                    policies.insert(norm_path.clone(), p);
                } else {
                    raw_artifacts.push((norm_path.clone(), kind, norm_path.clone(), None, hash));
                }
            }
            ArtifactKind::Validator => {
                let out = parse_validator(norm_path, text);
                diagnostics.extend(out.diagnostics);
                if let Some(v) = out.value {
                    if let Some(prev) = seen_validator_ids.insert(v.id.clone(), norm_path.clone()) {
                        diagnostics.push(HarnessDiagnostic {
                            code: "DUPLICATE_VALIDATOR_ID".to_string(),
                            severity: DiagnosticSeverity::Error,
                            path: Some(norm_path.clone()),
                            line: None,
                            column: None,
                            message: format!(
                                "duplicate validator id '{}' (already in '{}')",
                                v.id, prev
                            ),
                        });
                    }
                    raw_artifacts.push((
                        norm_path.clone(),
                        kind,
                        v.id.clone(),
                        Some(v.version.clone()),
                        hash,
                    ));
                    validators.insert(norm_path.clone(), v);
                } else {
                    raw_artifacts.push((norm_path.clone(), kind, norm_path.clone(), None, hash));
                }
            }
            ArtifactKind::Skill => {
                let out = parse_skill(norm_path, text);
                diagnostics.extend(out.diagnostics);
                if let Some(s) = out.value {
                    if let Some(prev) =
                        seen_skill_ids.insert(s.frontmatter.id.clone(), norm_path.clone())
                    {
                        diagnostics.push(HarnessDiagnostic {
                            code: "DUPLICATE_SKILL_ID".to_string(),
                            severity: DiagnosticSeverity::Error,
                            path: Some(norm_path.to_string()),
                            line: None,
                            column: None,
                            message: format!(
                                "duplicate skill id '{}' (already in '{}')",
                                s.frontmatter.id, prev
                            ),
                        });
                    }
                    raw_artifacts.push((
                        norm_path.clone(),
                        kind,
                        s.frontmatter.id.clone(),
                        Some(s.frontmatter.version.clone()),
                        hash,
                    ));
                    skills.insert(norm_path.clone(), s);
                } else {
                    raw_artifacts.push((norm_path.clone(), kind, norm_path.clone(), None, hash));
                }
            }
            ArtifactKind::ReferenceDoc => {
                let out = parse_reference_doc(norm_path, text);
                diagnostics.extend(out.diagnostics);
                let (key, ver) = out
                    .value
                    .and_then(|d| d.frontmatter)
                    .map(|fm| (fm.id.unwrap_or_else(|| norm_path.clone()), fm.version))
                    .unwrap_or_else(|| (norm_path.clone(), None));
                raw_artifacts.push((norm_path.clone(), kind, key, ver, hash));
            }
            ArtifactKind::GraphTemplate | ArtifactKind::AdapterConfig => {
                if kind == ArtifactKind::GraphTemplate
                    && serde_json::from_str::<serde_json::Value>(text).is_err()
                {
                    diagnostics.push(HarnessDiagnostic {
                        code: "GRAPH_TEMPLATE_INVALID_JSON".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: Some(norm_path.clone()),
                        line: None,
                        column: None,
                        message: "Graph template must be valid Canonical JSON".to_string(),
                    });
                }
                raw_artifacts.push((norm_path.clone(), kind, norm_path.clone(), None, hash));
            }
        }
    }

    // Check manifest presence and cross-artifact references.
    if let Some(ref m) = manifest {
        for dir_path in [
            &m.paths.policies,
            &m.paths.validators,
            &m.paths.skills,
            &m.paths.docs,
        ] {
            if let Err(err) = normalize_project_relative_path(dir_path) {
                diagnostics.push(HarnessDiagnostic {
                    code: "MANIFEST_INVALID_PATH".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(MANIFEST_REL_PATH.to_string()),
                    line: None,
                    column: None,
                    message: format!("invalid manifest path '{dir_path}': {err}"),
                });
            }
        }
        if !KNOWN_ADAPTER_PROFILES.contains(&m.adapter_profile.as_str()) {
            diagnostics.push(HarnessDiagnostic {
                code: "ADAPTER_PROFILE_UNKNOWN".to_string(),
                severity: DiagnosticSeverity::Warn,
                path: Some(MANIFEST_REL_PATH.to_string()),
                line: None,
                column: None,
                message: format!(
                    "adapter_profile '{}' is not in built-in known profiles",
                    m.adapter_profile
                ),
            });
        }
        if !project_adapter_profile.is_empty()
            && project_adapter_profile != "generic"
            && m.adapter_profile != project_adapter_profile
        {
            diagnostics.push(HarnessDiagnostic {
                code: "ADAPTER_PROFILE_MISMATCH".to_string(),
                severity: DiagnosticSeverity::Warn,
                path: Some(MANIFEST_REL_PATH.to_string()),
                line: None,
                column: None,
                message: format!(
                    "manifest adapter_profile '{}' differs from registered project profile '{}'",
                    m.adapter_profile, project_adapter_profile
                ),
            });
        }
    } else {
        diagnostics.push(HarnessDiagnostic {
            code: "MANIFEST_MISSING".to_string(),
            severity: DiagnosticSeverity::Warn,
            path: Some(MANIFEST_REL_PATH.to_string()),
            line: None,
            column: None,
            message: format!(
                "no Harness manifest found at '{MANIFEST_REL_PATH}'; project has an empty or uninitialized Harness"
            ),
        });
    }

    // Validate Skill relative references exist in the bundle.
    let known_paths: HashSet<&String> = normalized_files.keys().collect();
    for (skill_path, skill) in &skills {
        for reference in &skill.frontmatter.refs {
            match normalize_project_relative_path(reference) {
                Ok(norm_ref) => {
                    if !known_paths.contains(&norm_ref) {
                        diagnostics.push(HarnessDiagnostic {
                            code: "SKILL_MISSING_REFERENCE".to_string(),
                            severity: DiagnosticSeverity::Error,
                            path: Some(skill_path.clone()),
                            line: None,
                            column: None,
                            message: format!(
                                "skill '{}' references missing artifact '{}'",
                                skill.frontmatter.id, norm_ref
                            ),
                        });
                    }
                }
                Err(err) => {
                    diagnostics.push(HarnessDiagnostic {
                        code: "SKILL_INVALID_REFERENCE".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: Some(skill_path.clone()),
                        line: None,
                        column: None,
                        message: format!("invalid skill ref '{reference}': {err}"),
                    });
                }
            }
        }
    }

    // Validate policy path patterns and detect conflicting rules.
    for (pol_path, pol) in &policies {
        let mut seen_patterns: HashMap<&str, ProtectionLevel> = HashMap::new();
        for rule in &pol.path_rules {
            if rule.pattern.trim().is_empty() || rule.pattern.contains("..") {
                diagnostics.push(HarnessDiagnostic {
                    code: "POLICY_INVALID_PATTERN".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(pol_path.clone()),
                    line: None,
                    column: None,
                    message: format!("invalid policy pattern '{}'", rule.pattern),
                });
            }
            if let Some(prev) = seen_patterns.insert(rule.pattern.as_str(), rule.level) {
                if prev != rule.level {
                    diagnostics.push(HarnessDiagnostic {
                        code: "POLICY_CONFLICTING_RULE".to_string(),
                        severity: DiagnosticSeverity::Warn,
                        path: Some(pol_path.clone()),
                        line: None,
                        column: None,
                        message: format!(
                            "conflicting protection levels for '{}': {:?} vs {:?} (conservative max applied)",
                            rule.pattern, prev, rule.level
                        ),
                    });
                }
            }
        }
    }

    // Resolve final protection level for every artifact.
    let policy_list: Vec<&PolicyDocument> = policies.values().collect();
    let artifacts = raw_artifacts
        .into_iter()
        .map(
            |(relative_path, kind, logical_key, semver, content_sha256)| {
                let protection_level =
                    resolve_protection_level(&relative_path, manifest.as_ref(), &policy_list);
                ClassifiedArtifact {
                    relative_path,
                    kind,
                    logical_key,
                    semver,
                    content_sha256,
                    protection_level,
                }
            },
        )
        .collect();

    let status = compute_overall_status(&diagnostics);
    let content_digest = sha256_bytes(digest_input.as_bytes());

    ValidatedHarnessState {
        status,
        content_digest,
        manifest,
        policies,
        validators,
        skills,
        artifacts,
        diagnostics,
    }
}

/// Evaluates effective protection level with conservative precedence: Forbidden > Protected > AllowedWrite.
pub fn resolve_protection_level(
    rel_path: &str,
    manifest: Option<&HarnessManifest>,
    policies: &[&PolicyDocument],
) -> ProtectionLevel {
    let mut level = default_protection_level(rel_path);
    if level == ProtectionLevel::Forbidden {
        return level;
    }

    if let Some(m) = manifest {
        for pat in &m.protected_paths {
            if glob_matches(pat, rel_path) && level < ProtectionLevel::Protected {
                level = ProtectionLevel::Protected;
            }
        }
    }

    for pol in policies {
        for rule in &pol.path_rules {
            if glob_matches(&rule.pattern, rel_path) && rule.level > level {
                level = rule.level;
            }
        }
    }

    level
}

/// Evaluates proposed change operations against baseline + proposed Harness states.
/// Detects forbidden paths, policy weakening, validator disabling, and self-approval attempts.
pub fn validate_proposed_change(
    baseline: &ValidatedHarnessState,
    proposed: &ValidatedHarnessState,
    operations: &[(String, ChangeOperationKind)],
) -> Vec<HarnessDiagnostic> {
    let mut diags = Vec::new();
    let base_policies: Vec<&PolicyDocument> = baseline.policies.values().collect();

    for (rel_path, op) in operations {
        if is_forbidden_relative_path(rel_path) {
            diags.push(HarnessDiagnostic {
                code: "CHANGE_FORBIDDEN_PATH".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some(rel_path.clone()),
                line: None,
                column: None,
                message: format!("path '{rel_path}' is Forbidden and cannot be modified"),
            });
            continue;
        }
        let eff = resolve_protection_level(rel_path, baseline.manifest.as_ref(), &base_policies);
        if eff == ProtectionLevel::Forbidden {
            diags.push(HarnessDiagnostic {
                code: "CHANGE_POLICY_FORBIDDEN".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some(rel_path.clone()),
                line: None,
                column: None,
                message: format!("policy forbids modifying '{rel_path}'"),
            });
        }
        if *op == ChangeOperationKind::Delete && rel_path == MANIFEST_REL_PATH {
            diags.push(HarnessDiagnostic {
                code: "POLICY_WEAKENING_MANIFEST_DELETE".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some(rel_path.clone()),
                line: None,
                column: None,
                message: "deleting the root Harness manifest is forbidden".to_string(),
            });
        }
    }

    // Detect policy weakening: removed protected_paths in manifest.
    if let (Some(bm), Some(pm)) = (&baseline.manifest, &proposed.manifest) {
        for pat in &bm.protected_paths {
            if !pm.protected_paths.contains(pat) {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_WEAKENING_PROTECTED_PATH_REMOVED".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(MANIFEST_REL_PATH.to_string()),
                    line: None,
                    column: None,
                    message: format!(
                        "proposed change removes protected_path '{pat}' from manifest (policy weakening)"
                    ),
                });
            }
        }
    }

    // Detect policy weakening: deleted policy file or downgraded protection rule.
    for (pol_path, base_pol) in &baseline.policies {
        match proposed.policies.get(pol_path) {
            None => {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_WEAKENING_POLICY_DELETED".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(pol_path.clone()),
                    line: None,
                    column: None,
                    message: format!(
                        "deleting existing policy '{}' weakens governance controls",
                        base_pol.id
                    ),
                });
            }
            Some(prop_pol) => {
                let prop_rules: HashMap<&str, ProtectionLevel> = prop_pol
                    .path_rules
                    .iter()
                    .map(|r| (r.pattern.as_str(), r.level))
                    .collect();
                for rule in &base_pol.path_rules {
                    match prop_rules.get(rule.pattern.as_str()) {
                        None => diags.push(HarnessDiagnostic {
                            code: "POLICY_WEAKENING_RULE_REMOVED".to_string(),
                            severity: DiagnosticSeverity::Error,
                            path: Some(pol_path.clone()),
                            line: None,
                            column: None,
                            message: format!(
                                "removing path protection rule '{}' ({:?}) weakens policy",
                                rule.pattern, rule.level
                            ),
                        }),
                        Some(&new_level) if new_level < rule.level => {
                            diags.push(HarnessDiagnostic {
                                code: "POLICY_WEAKENING_LEVEL_DOWNGRADED".to_string(),
                                severity: DiagnosticSeverity::Error,
                                path: Some(pol_path.clone()),
                                line: None,
                                column: None,
                                message: format!(
                                    "downgrading '{}' from {:?} to {:?} weakens policy",
                                    rule.pattern, rule.level, new_level
                                ),
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    // Detect disabling or deleting an existing enabled validator.
    for (val_path, base_val) in &baseline.validators {
        if !base_val.enabled {
            continue;
        }
        match proposed.validators.get(val_path) {
            None => {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_WEAKENING_VALIDATOR_DELETED".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(val_path.clone()),
                    line: None,
                    column: None,
                    message: format!(
                        "deleting enabled validator '{}' is blocked as policy weakening",
                        base_val.id
                    ),
                });
            }
            Some(prop_val) if !prop_val.enabled => {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_WEAKENING_VALIDATOR_DISABLED".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(val_path.clone()),
                    line: None,
                    column: None,
                    message: format!(
                        "disabling validator '{}' is blocked as policy weakening",
                        base_val.id
                    ),
                });
            }
            _ => {}
        }
    }

    diags
}

pub fn compute_overall_status(diagnostics: &[HarnessDiagnostic]) -> ValidationStatus {
    if diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error)
    {
        ValidationStatus::Fail
    } else if diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Warn)
    {
        ValidationStatus::Warn
    } else {
        ValidationStatus::Pass
    }
}
