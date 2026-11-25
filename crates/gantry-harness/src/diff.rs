use gantry_domain::ChangeOperationKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Computes lowercase hex SHA-256 of arbitrary bytes.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Checks if a byte buffer should be treated as binary (contains NUL byte or invalid UTF-8).
pub fn is_binary_bytes(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

/// Canonical operation fingerprint input used to compute deterministic `plan_hash`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalPlanOpDigest {
    pub seq_order: u32,
    pub relative_path: String,
    pub operation: ChangeOperationKind,
    pub pre_image_sha256: Option<String>,
    pub post_image_sha256: Option<String>,
    pub is_binary: bool,
}

/// Computes deterministic SHA-256 `plan_hash` binding change ID, base snapshot digest,
/// plan version, and ordered operations + hashes.
pub fn compute_plan_hash(
    change_id: &str,
    base_snapshot_digest: Option<&str>,
    plan_version: u32,
    ops: &[CanonicalPlanOpDigest],
) -> String {
    let payload = serde_json::json!({
        "change_id": change_id,
        "base_snapshot_digest": base_snapshot_digest,
        "plan_version": plan_version,
        "operations": ops,
    });
    let canonical = serde_json::to_string(&payload).expect("canonical JSON serialization");
    sha256_bytes(canonical.as_bytes())
}

/// Generates a deterministic unified diff for UTF-8 text files.
pub fn generate_unified_diff(
    relative_path: &str,
    operation: ChangeOperationKind,
    old_text: Option<&str>,
    new_text: Option<&str>,
) -> String {
    let (a_header, b_header) = match operation {
        ChangeOperationKind::Create => ("/dev/null".to_string(), format!("b/{relative_path}")),
        ChangeOperationKind::Delete => (format!("a/{relative_path}"), "/dev/null".to_string()),
        ChangeOperationKind::Modify => (format!("a/{relative_path}"), format!("b/{relative_path}")),
    };

    let old_lines: Vec<&str> = old_text.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = new_text.map(|s| s.lines().collect()).unwrap_or_default();

    let mut out = String::new();
    out.push_str(&format!("--- {a_header}\n"));
    out.push_str(&format!("+++ {b_header}\n"));
    out.push_str(&format!(
        "@@ -1,{} +1,{} @@\n",
        old_lines.len(),
        new_lines.len()
    ));

    // Simple LCS diff for deterministic, readable output (bounded by MAX_ARTIFACT_FILE_BYTES).
    let n = old_lines.len();
    let m = new_lines.len();
    if n.saturating_mul(m) > 2_000_000 {
        for line in &old_lines {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        for line in &new_lines {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        return out;
    }

    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            if old_lines[i] == new_lines[j] {
                dp[i][j] = dp[i + 1][j + 1] + 1;
            } else {
                dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }

    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if old_lines[i] == new_lines[j] {
            out.push(' ');
            out.push_str(old_lines[i]);
            out.push('\n');
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push('-');
            out.push_str(old_lines[i]);
            out.push('\n');
            i += 1;
        } else {
            out.push('+');
            out.push_str(new_lines[j]);
            out.push('\n');
            j += 1;
        }
    }
    while i < n {
        out.push('-');
        out.push_str(old_lines[i]);
        out.push('\n');
        i += 1;
    }
    while j < m {
        out.push('+');
        out.push_str(new_lines[j]);
        out.push('\n');
        j += 1;
    }

    out
}
