use gantry_domain::{DiagnosticSeverity, HarnessDiagnostic};

use crate::layout::SUPPORTED_SCHEMA_VERSION;
use crate::schema::{
    HarnessManifest, PolicyDocument, ReferenceDocFrontmatter, ReferenceDocument, SkillDocument,
    SkillFrontmatter, ValidatorDocument,
};

/// Result of parsing a single artifact: parsed value (if valid) plus structured diagnostics.
#[derive(Debug, Clone)]
pub struct ParseOutcome<T> {
    pub value: Option<T>,
    pub diagnostics: Vec<HarnessDiagnostic>,
}

fn line_col_from_offset(source: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(source.len());
    let prefix = &source[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rsplit('\n')
        .next()
        .map(|s| s.chars().count() + 1)
        .unwrap_or(1);
    (line, col)
}

fn is_valid_semver(raw: &str) -> bool {
    let core = raw.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn is_valid_artifact_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 96
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn parse_manifest(rel_path: &str, source: &str) -> ParseOutcome<HarnessManifest> {
    match toml::from_str::<HarnessManifest>(source) {
        Ok(manifest) => {
            let mut diags = Vec::new();
            if manifest.schema_version != SUPPORTED_SCHEMA_VERSION {
                diags.push(HarnessDiagnostic {
                    code: "MANIFEST_UNSUPPORTED_VERSION".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: Some(1),
                    column: Some(1),
                    message: format!(
                        "unsupported manifest schema_version {}; supported version is {}",
                        manifest.schema_version, SUPPORTED_SCHEMA_VERSION
                    ),
                });
            }
            if !is_valid_artifact_id(&manifest.id) {
                diags.push(HarnessDiagnostic {
                    code: "MANIFEST_INVALID_ID".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!("invalid manifest id '{}'", manifest.id),
                });
            }
            if manifest.name.trim().is_empty() {
                diags.push(HarnessDiagnostic {
                    code: "MANIFEST_EMPTY_NAME".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: "manifest name must not be empty".to_string(),
                });
            }
            if !is_valid_semver(&manifest.version) {
                diags.push(HarnessDiagnostic {
                    code: "MANIFEST_INVALID_SEMVER".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!(
                        "manifest version '{}' is not valid SemVer",
                        manifest.version
                    ),
                });
            }
            for secret_ref in &manifest.secret_refs {
                if !secret_ref.starts_with("keychain://") && !secret_ref.starts_with("env://") {
                    diags.push(HarnessDiagnostic {
                        code: "MANIFEST_INVALID_SECRET_REF".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: Some(rel_path.to_string()),
                        line: None,
                        column: None,
                        message: format!(
                            "secret_ref '{}' must use opaque 'keychain://' or 'env://' reference (never plaintext secrets)",
                            secret_ref
                        ),
                    });
                }
            }
            ParseOutcome {
                value: Some(manifest),
                diagnostics: diags,
            }
        }
        Err(err) => {
            let (line, col) = err
                .span()
                .map(|span| line_col_from_offset(source, span.start))
                .map(|(l, c)| (Some(l), Some(c)))
                .unwrap_or((None, None));
            ParseOutcome {
                value: None,
                diagnostics: vec![HarnessDiagnostic {
                    code: "MANIFEST_PARSE_ERROR".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line,
                    column: col,
                    message: err.message().to_string(),
                }],
            }
        }
    }
}

pub fn parse_policy(rel_path: &str, source: &str) -> ParseOutcome<PolicyDocument> {
    match toml::from_str::<PolicyDocument>(source) {
        Ok(policy) => {
            let mut diags = Vec::new();
            if policy.schema_version != SUPPORTED_SCHEMA_VERSION {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_UNSUPPORTED_VERSION".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: Some(1),
                    column: Some(1),
                    message: format!(
                        "unsupported policy schema_version {}; supported version is {}",
                        policy.schema_version, SUPPORTED_SCHEMA_VERSION
                    ),
                });
            }
            if !is_valid_artifact_id(&policy.id) {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_INVALID_ID".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!("invalid policy id '{}'", policy.id),
                });
            }
            if !is_valid_semver(&policy.version) {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_INVALID_SEMVER".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!("policy version '{}' is not valid SemVer", policy.version),
                });
            }
            if policy.approval.allow_self_approval {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_SELF_APPROVAL_FORBIDDEN".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: "policy must not enable allow_self_approval".to_string(),
                });
            }
            if !policy.approval.require_explicit_gate_for_ai {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_AI_GATE_REQUIRED".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: "policy must keep require_explicit_gate_for_ai = true (ADR-0004)"
                        .to_string(),
                });
            }
            if !policy.approval.require_explicit_gate_for_protected {
                diags.push(HarnessDiagnostic {
                    code: "POLICY_PROTECTED_GATE_REQUIRED".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: "policy must keep require_explicit_gate_for_protected = true"
                        .to_string(),
                });
            }
            ParseOutcome {
                value: Some(policy),
                diagnostics: diags,
            }
        }
        Err(err) => {
            let (line, col) = err
                .span()
                .map(|span| line_col_from_offset(source, span.start))
                .map(|(l, c)| (Some(l), Some(c)))
                .unwrap_or((None, None));
            ParseOutcome {
                value: None,
                diagnostics: vec![HarnessDiagnostic {
                    code: "POLICY_PARSE_ERROR".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line,
                    column: col,
                    message: err.message().to_string(),
                }],
            }
        }
    }
}

pub fn parse_validator(rel_path: &str, source: &str) -> ParseOutcome<ValidatorDocument> {
    match toml::from_str::<ValidatorDocument>(source) {
        Ok(val) => {
            let mut diags = Vec::new();
            if val.schema_version != SUPPORTED_SCHEMA_VERSION {
                diags.push(HarnessDiagnostic {
                    code: "VALIDATOR_UNSUPPORTED_VERSION".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: Some(1),
                    column: Some(1),
                    message: format!(
                        "unsupported validator schema_version {}; supported version is {}",
                        val.schema_version, SUPPORTED_SCHEMA_VERSION
                    ),
                });
            }
            if !is_valid_artifact_id(&val.id) {
                diags.push(HarnessDiagnostic {
                    code: "VALIDATOR_INVALID_ID".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!("invalid validator id '{}'", val.id),
                });
            }
            if !is_valid_semver(&val.version) {
                diags.push(HarnessDiagnostic {
                    code: "VALIDATOR_INVALID_SEMVER".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!("validator version '{}' is not valid SemVer", val.version),
                });
            }
            ParseOutcome {
                value: Some(val),
                diagnostics: diags,
            }
        }
        Err(err) => {
            let (line, col) = err
                .span()
                .map(|span| line_col_from_offset(source, span.start))
                .map(|(l, c)| (Some(l), Some(c)))
                .unwrap_or((None, None));
            ParseOutcome {
                value: None,
                diagnostics: vec![HarnessDiagnostic {
                    code: "VALIDATOR_PARSE_ERROR".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line,
                    column: col,
                    message: err.message().to_string(),
                }],
            }
        }
    }
}

/// Splits optional YAML Frontmatter delimited by `---` lines while preserving body bytes verbatim.
pub fn split_yaml_frontmatter(source: &str) -> Result<Option<(&str, &str)>, String> {
    let normalized_start = if let Some(rest) = source.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = source.strip_prefix("---\n") {
        rest
    } else {
        return Ok(None);
    };

    let mut offset = 0usize;
    for line in normalized_start.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            let yaml = &normalized_start[..offset];
            let body = &normalized_start[offset + line.len()..];
            return Ok(Some((yaml, body)));
        }
        offset += line.len();
    }

    if normalized_start.trim_end_matches(['\r', '\n']) == "---" {
        return Ok(Some(("", "")));
    }

    Err("unterminated YAML frontmatter (missing closing '---')".to_string())
}

pub fn parse_skill(rel_path: &str, source: &str) -> ParseOutcome<SkillDocument> {
    let split = match split_yaml_frontmatter(source) {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            return ParseOutcome {
                value: None,
                diagnostics: vec![HarnessDiagnostic {
                    code: "SKILL_MISSING_FRONTMATTER".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: Some(1),
                    column: Some(1),
                    message: "Skill Markdown file must begin with YAML Frontmatter ('---')"
                        .to_string(),
                }],
            };
        }
        Err(msg) => {
            return ParseOutcome {
                value: None,
                diagnostics: vec![HarnessDiagnostic {
                    code: "SKILL_UNTERMINATED_FRONTMATTER".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: Some(1),
                    column: Some(1),
                    message: msg,
                }],
            };
        }
    };

    let (yaml, body) = split;
    match serde_yaml::from_str::<SkillFrontmatter>(yaml) {
        Ok(frontmatter) => {
            let mut diags = Vec::new();
            if !is_valid_artifact_id(&frontmatter.id) {
                diags.push(HarnessDiagnostic {
                    code: "SKILL_INVALID_ID".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!("invalid skill id '{}'", frontmatter.id),
                });
            }
            if frontmatter.name.trim().is_empty() {
                diags.push(HarnessDiagnostic {
                    code: "SKILL_EMPTY_NAME".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: "skill name must not be empty".to_string(),
                });
            }
            if !is_valid_semver(&frontmatter.version) {
                diags.push(HarnessDiagnostic {
                    code: "SKILL_INVALID_SEMVER".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: None,
                    column: None,
                    message: format!(
                        "skill version '{}' is not valid SemVer",
                        frontmatter.version
                    ),
                });
            }
            ParseOutcome {
                value: Some(SkillDocument {
                    frontmatter,
                    body: body.to_string(),
                }),
                diagnostics: diags,
            }
        }
        Err(err) => {
            let loc = err.location();
            ParseOutcome {
                value: None,
                diagnostics: vec![HarnessDiagnostic {
                    code: "SKILL_FRONTMATTER_PARSE_ERROR".to_string(),
                    severity: DiagnosticSeverity::Error,
                    path: Some(rel_path.to_string()),
                    line: loc.as_ref().map(|l| l.line() + 1),
                    column: loc.as_ref().map(|l| l.column()),
                    message: err.to_string(),
                }],
            }
        }
    }
}

pub fn parse_reference_doc(rel_path: &str, source: &str) -> ParseOutcome<ReferenceDocument> {
    match split_yaml_frontmatter(source) {
        Ok(None) => ParseOutcome {
            value: Some(ReferenceDocument {
                frontmatter: None,
                body: source.to_string(),
            }),
            diagnostics: vec![],
        },
        Ok(Some((yaml, body))) => match serde_yaml::from_str::<ReferenceDocFrontmatter>(yaml) {
            Ok(fm) => ParseOutcome {
                value: Some(ReferenceDocument {
                    frontmatter: Some(fm),
                    body: body.to_string(),
                }),
                diagnostics: vec![],
            },
            Err(err) => {
                let loc = err.location();
                ParseOutcome {
                    value: None,
                    diagnostics: vec![HarnessDiagnostic {
                        code: "REFDOC_FRONTMATTER_PARSE_ERROR".to_string(),
                        severity: DiagnosticSeverity::Error,
                        path: Some(rel_path.to_string()),
                        line: loc.as_ref().map(|l| l.line() + 1),
                        column: loc.as_ref().map(|l| l.column()),
                        message: err.to_string(),
                    }],
                }
            }
        },
        Err(msg) => ParseOutcome {
            value: None,
            diagnostics: vec![HarnessDiagnostic {
                code: "REFDOC_UNTERMINATED_FRONTMATTER".to_string(),
                severity: DiagnosticSeverity::Error,
                path: Some(rel_path.to_string()),
                line: Some(1),
                column: Some(1),
                message: msg,
            }],
        },
    }
}
