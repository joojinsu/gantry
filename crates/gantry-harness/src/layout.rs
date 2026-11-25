use gantry_domain::{ArtifactKind, DomainError, DomainResult, ProtectionLevel};

/// Canonical on-disk Harness root directory relative to project root.
pub const HARNESS_ROOT_DIR: &str = ".gantry";
pub const MANIFEST_REL_PATH: &str = ".gantry/harness.toml";
pub const DEFAULT_POLICIES_DIR: &str = ".gantry/policies";
pub const DEFAULT_VALIDATORS_DIR: &str = ".gantry/validators";
pub const DEFAULT_SKILLS_DIR: &str = ".gantry/skills";
pub const DEFAULT_DOCS_DIR: &str = ".gantry/docs";
pub const DEFAULT_GRAPHS_DIR: &str = ".gantry/graphs";

/// Controlled internal directories (NEVER scanned as Harness artifacts, always Forbidden to plans).
pub const INTERNAL_STAGING_DIR: &str = ".gantry/.gantry-staging";
pub const INTERNAL_BACKUP_DIR: &str = ".gantry/.gantry-backups";

/// Resource exhaustion safety limits (§15).
pub const MAX_ARTIFACT_FILE_BYTES: usize = 1_048_576; // 1 MiB
pub const MAX_SCAN_ARTIFACTS: usize = 500;
pub const MAX_SCAN_DEPTH: usize = 8;
pub const MAX_PLAN_OPERATIONS: usize = 100;
pub const MAX_PLAN_TOTAL_BYTES: usize = 4_194_304; // 4 MiB

/// Supported manifest/policy/validator schema version.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

/// Validates and normalizes a project-relative path using forward slashes.
/// Rejects path traversal (`..`), absolute paths, Windows drive letters, UNC paths,
/// alternate data streams (`:`), NUL/control chars, and empty segments.
pub fn normalize_project_relative_path(raw: &str) -> DomainResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvariantViolation(
            "relative path must not be empty".to_string(),
        ));
    }
    if trimmed.bytes().any(|b| b == 0 || b < 0x20) {
        return Err(DomainError::InvariantViolation(format!(
            "path '{raw}' contains control characters"
        )));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(DomainError::InvariantViolation(format!(
            "absolute or UNC path is not allowed: '{raw}'"
        )));
    }
    if trimmed.contains(':') {
        return Err(DomainError::InvariantViolation(format!(
            "drive prefix or alternate data stream ':' is not allowed: '{raw}'"
        )));
    }

    let unified = trimmed.replace('\\', "/");
    let mut parts = Vec::new();
    for segment in unified.split('/') {
        if segment.is_empty() || segment == "." {
            return Err(DomainError::InvariantViolation(format!(
                "path '{raw}' contains empty or '.' segment"
            )));
        }
        if segment == ".." {
            return Err(DomainError::InvariantViolation(format!(
                "path traversal '..' is forbidden: '{raw}'"
            )));
        }
        if is_windows_reserved_device_name(segment) {
            return Err(DomainError::InvariantViolation(format!(
                "Windows reserved device name is forbidden: '{raw}'"
            )));
        }
        parts.push(segment);
    }

    Ok(parts.join("/"))
}

fn is_windows_reserved_device_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Checks whether a normalized relative path targets an internal or forbidden path.
pub fn is_forbidden_relative_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    lower == ".git"
        || lower.starts_with(".git/")
        || lower == INTERNAL_STAGING_DIR
        || lower.starts_with(".gantry/.gantry-staging/")
        || lower == INTERNAL_BACKUP_DIR
        || lower.starts_with(".gantry/.gantry-backups/")
        || lower == ".env"
        || lower.starts_with(".env.")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
}

/// Classifies a normalized project-relative path into a supported Harness artifact class.
/// Returns `None` for unknown/unsupported files (never auto-executed).
pub fn classify_artifact_path(rel_path: &str) -> Option<ArtifactKind> {
    if is_forbidden_relative_path(rel_path) {
        return None;
    }
    if rel_path == MANIFEST_REL_PATH {
        return Some(ArtifactKind::Manifest);
    }
    if rel_path.starts_with(".gantry/policies/") && rel_path.ends_with(".toml") {
        return Some(ArtifactKind::Policy);
    }
    if rel_path.starts_with(".gantry/validators/") && rel_path.ends_with(".toml") {
        return Some(ArtifactKind::Validator);
    }
    if rel_path.starts_with(".gantry/skills/") && rel_path.ends_with(".md") {
        return Some(ArtifactKind::Skill);
    }
    if rel_path.starts_with(".gantry/docs/") && rel_path.ends_with(".md") {
        return Some(ArtifactKind::ReferenceDoc);
    }
    if rel_path.starts_with(".gantry/graphs/") && rel_path.ends_with(".json") {
        return Some(ArtifactKind::GraphTemplate);
    }
    None
}

/// Default conservative protection level before project-specific policy rules.
pub fn default_protection_level(rel_path: &str) -> ProtectionLevel {
    if is_forbidden_relative_path(rel_path) {
        return ProtectionLevel::Forbidden;
    }
    if rel_path == MANIFEST_REL_PATH
        || rel_path.starts_with(".gantry/policies/")
        || rel_path.starts_with(".gantry/validators/")
    {
        return ProtectionLevel::Protected;
    }
    ProtectionLevel::AllowedWrite
}

/// Simple deterministic glob match supporting `*` (single segment) and `**` (any depth).
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pat_parts: Vec<&str> = pattern.split('/').collect();
    let path_parts: Vec<&str> = path.split('/').collect();
    glob_match_parts(&pat_parts, &path_parts)
}

fn glob_match_parts(pat: &[&str], path: &[&str]) -> bool {
    match (pat.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            glob_match_parts(&pat[1..], path)
                || (!path.is_empty() && glob_match_parts(pat, &path[1..]))
        }
        (Some(p), Some(s)) => segment_matches(p, s) && glob_match_parts(&pat[1..], &path[1..]),
        _ => false,
    }
}

fn segment_matches(pattern: &str, text: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;
    for i in 1..=p.len() {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
    }
    for i in 1..=p.len() {
        for j in 1..=t.len() {
            if p[i - 1] == '*' {
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            } else if p[i - 1] == '?' || p[i - 1] == t[j - 1] {
                dp[i][j] = dp[i - 1][j - 1];
            }
        }
    }
    dp[p.len()][t.len()]
}
