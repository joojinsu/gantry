use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use gantry_app::{
    AppError, AppResult, GitDiffReport, GitPort, GitRepoInfo, GitStatusEntry, GitStatusReport,
};
use gantry_domain::ProjectId;
use gantry_harness::{is_forbidden_relative_path, sha256_bytes};

/// Direct `git` CLI adapter bounded to canonical registered project roots (Push disabled).
#[derive(Debug, Default)]
pub struct LocalGitAdapter;

impl LocalGitAdapter {
    pub fn new() -> Self {
        Self
    }

    fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
        if meta.file_type().is_symlink() {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                return true;
            }
        }
        false
    }

    fn validate_root(canonical_root: &str) -> AppResult<PathBuf> {
        let trimmed = canonical_root.trim();
        if trimmed.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "project root must not be empty".to_string(),
                diagnostics: vec![],
            });
        }
        let path = Path::new(trimmed);
        let meta = fs::symlink_metadata(path).map_err(|err| AppError::Filesystem {
            operation: "git_root_metadata".to_string(),
            message: format!("cannot access project root '{trimmed}': {err}"),
        })?;
        if Self::is_symlink_or_reparse(&meta) {
            return Err(AppError::PolicyViolation {
                rule: "GIT_ROOT_SYMLINK_FORBIDDEN".to_string(),
                message: format!("project root '{trimmed}' must not be a symlink"),
            });
        }
        let canon = fs::canonicalize(path).map_err(|err| AppError::Filesystem {
            operation: "canonicalize_git_root".to_string(),
            message: format!("cannot canonicalize '{trimmed}': {err}"),
        })?;
        if !canon.is_dir() {
            return Err(AppError::ValidationFailed {
                message: format!("project root '{}' is not a directory", canon.display()),
                diagnostics: vec![],
            });
        }
        Ok(canon)
    }

    fn validate_explicit_relative_path(canon_root: &Path, raw: &str) -> AppResult<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == "*"
            || trimmed == "-A"
            || trimmed == "--all"
            || trimmed.starts_with('-')
            || trimmed.contains(['\0', '\r', '\n'])
        {
            return Err(AppError::PolicyViolation {
                rule: "GIT_EXPLICIT_PATH_REQUIRED".to_string(),
                message: format!(
                    "git file selection requires an explicit safe relative file path, got '{raw}'"
                ),
            });
        }
        let rel = trimmed.replace('\\', "/");
        if rel == ".git" || rel.starts_with(".git/") || rel.contains("/.git/") {
            return Err(AppError::PolicyViolation {
                rule: "GIT_INTERNAL_PATH_FORBIDDEN".to_string(),
                message: format!("refusing direct access to internal .git path '{rel}'"),
            });
        }
        let rel_path = Path::new(&rel);
        if is_forbidden_relative_path(&rel)
            || rel_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_forbidden_relative_path)
        {
            return Err(AppError::PolicyViolation {
                rule: "GIT_STAGE_FORBIDDEN_PATH".to_string(),
                message: format!(
                    "refusing git operation on sensitive or internal harness path '{rel}'"
                ),
            });
        }
        if rel_path.is_absolute() {
            return Err(AppError::PolicyViolation {
                rule: "GIT_ABSOLUTE_PATH_FORBIDDEN".to_string(),
                message: format!("git path must be relative to project root: '{rel}'"),
            });
        }
        for comp in rel_path.components() {
            match comp {
                Component::Normal(_) => {}
                Component::CurDir => {
                    return Err(AppError::PolicyViolation {
                        rule: "GIT_RELATIVE_DOT_FORBIDDEN".to_string(),
                        message: format!("ambiguous '.' path component forbidden: '{rel}'"),
                    });
                }
                _ => {
                    return Err(AppError::PolicyViolation {
                        rule: "GIT_PATH_ESCAPE_FORBIDDEN".to_string(),
                        message: format!("path escapes project root: '{rel}'"),
                    });
                }
            }
        }
        // Check symlink traversal on existing path prefixes inside the repository.
        let mut cursor = canon_root.to_path_buf();
        for comp in rel_path.components() {
            if let Component::Normal(seg) = comp {
                cursor.push(seg);
                match fs::symlink_metadata(&cursor) {
                    Ok(meta) => {
                        if Self::is_symlink_or_reparse(&meta) {
                            return Err(AppError::PolicyViolation {
                                rule: "GIT_SYMLINK_ESCAPE_FORBIDDEN".to_string(),
                                message: format!(
                                    "refusing symlink path component '{}' inside git operation",
                                    cursor.display()
                                ),
                            });
                        }
                        if let Ok(resolved) = fs::canonicalize(&cursor) {
                            if !resolved.starts_with(canon_root) {
                                return Err(AppError::PolicyViolation {
                                    rule: "GIT_ROOT_ESCAPE_FORBIDDEN".to_string(),
                                    message: format!(
                                        "resolved path '{}' escapes project root '{}'",
                                        resolved.display(),
                                        canon_root.display()
                                    ),
                                });
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                    Err(err) => {
                        return Err(AppError::Filesystem {
                            operation: "git_path_metadata".to_string(),
                            message: err.to_string(),
                        });
                    }
                }
            }
        }
        Ok(rel)
    }

    fn run_git(canon_root: &Path, args: &[&str]) -> AppResult<std::process::Output> {
        Command::new("git")
            .args(args)
            .current_dir(canon_root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| AppError::Filesystem {
                operation: "exec_git".to_string(),
                message: format!("failed to execute git: {err}"),
            })
    }

    fn run_git_owned(canon_root: &Path, args: &[String]) -> AppResult<std::process::Output> {
        Command::new("git")
            .args(args)
            .current_dir(canon_root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| AppError::Filesystem {
                operation: "exec_git".to_string(),
                message: format!("failed to execute git: {err}"),
            })
    }
}

impl GitPort for LocalGitAdapter {
    fn inspect_repo(&self, canonical_root: &str) -> AppResult<GitRepoInfo> {
        let canon = Self::validate_root(canonical_root)?;
        let check = Self::run_git(&canon, &["rev-parse", "--is-inside-work-tree"])?;
        if !check.status.success() || String::from_utf8_lossy(&check.stdout).trim() != "true" {
            return Ok(GitRepoInfo {
                is_git_repo: false,
                canonical_root: canon.display().to_string(),
                current_branch: String::new(),
                head_sha: String::new(),
                is_dirty: false,
            });
        }

        // Verify git toplevel matches this project root (prevent reading parent git repo silently).
        let top_out = Self::run_git(&canon, &["rev-parse", "--show-toplevel"])?;
        if top_out.status.success() {
            let top_str = String::from_utf8_lossy(&top_out.stdout).trim().to_string();
            if let Ok(top_canon) = fs::canonicalize(Path::new(&top_str)) {
                if top_canon != canon {
                    return Ok(GitRepoInfo {
                        is_git_repo: false,
                        canonical_root: canon.display().to_string(),
                        current_branch: String::new(),
                        head_sha: String::new(),
                        is_dirty: false,
                    });
                }
            }
        }

        let branch_out = Self::run_git(&canon, &["symbolic-ref", "--short", "HEAD"])?;
        let current_branch = if branch_out.status.success() {
            String::from_utf8_lossy(&branch_out.stdout)
                .trim()
                .to_string()
        } else {
            "HEAD".to_string()
        };

        let head_out = Self::run_git(&canon, &["rev-parse", "HEAD"])?;
        let head_sha = if head_out.status.success() {
            String::from_utf8_lossy(&head_out.stdout).trim().to_string()
        } else {
            "UNBORN".to_string()
        };

        let st_out = Self::run_git(&canon, &["status", "--porcelain=v1", "-z"])?;
        let is_dirty = st_out.status.success() && !st_out.stdout.is_empty();

        Ok(GitRepoInfo {
            is_git_repo: true,
            canonical_root: canon.display().to_string(),
            current_branch,
            head_sha,
            is_dirty,
        })
    }

    fn status(&self, project_id: &ProjectId, canonical_root: &str) -> AppResult<GitStatusReport> {
        let canon = Self::validate_root(canonical_root)?;
        let repo = self.inspect_repo(canonical_root)?;
        if !repo.is_git_repo {
            return Err(AppError::ValidationFailed {
                message: format!("project '{project_id}' root is not a Git repository"),
                diagnostics: vec![],
            });
        }

        let out = Self::run_git(&canon, &["status", "--porcelain=v1", "-z"])?;
        if !out.status.success() {
            return Err(AppError::Filesystem {
                operation: "git_status".to_string(),
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let mut entries = Vec::new();
        let mut iter = out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty());
        while let Some(rec) = iter.next() {
            if rec.len() < 4 {
                continue;
            }
            let x = rec[0] as char;
            let y = rec[1] as char;
            let path = String::from_utf8_lossy(&rec[3..]).replace('\\', "/");
            if matches!(x, 'R' | 'C') {
                // Consume NUL-delimited original path on renames/copies.
                let _ = iter.next();
            }
            let untracked = x == '?' && y == '?';
            let staged = !untracked && x != ' ';
            let modified_in_worktree = untracked || y != ' ';
            entries.push(GitStatusEntry {
                path,
                index_status: x.to_string(),
                worktree_status: y.to_string(),
                staged,
                modified_in_worktree,
                untracked,
            });
        }

        Ok(GitStatusReport {
            project_id: project_id.clone(),
            repo,
            entries,
        })
    }

    fn diff(
        &self,
        project_id: &ProjectId,
        canonical_root: &str,
        staged: bool,
        files: &[String],
    ) -> AppResult<GitDiffReport> {
        let canon = Self::validate_root(canonical_root)?;
        let repo = self.inspect_repo(canonical_root)?;
        if !repo.is_git_repo {
            return Err(AppError::ValidationFailed {
                message: format!("project '{project_id}' root is not a Git repository"),
                diagnostics: vec![],
            });
        }

        let mut validated_files = Vec::with_capacity(files.len());
        for f in files {
            validated_files.push(Self::validate_explicit_relative_path(&canon, f)?);
        }

        let mut args = vec!["diff".to_string(), "--no-color".to_string()];
        if staged {
            args.push("--cached".to_string());
        }
        if !validated_files.is_empty() {
            args.push("--".to_string());
            args.extend(validated_files.clone());
        }

        let out = Self::run_git_owned(&canon, &args)?;
        if !out.status.success() {
            return Err(AppError::Filesystem {
                operation: "git_diff".to_string(),
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let diff_digest = format!("sha256:{}", sha256_bytes(&out.stdout));
        let diff_text = String::from_utf8_lossy(&out.stdout).to_string();

        Ok(GitDiffReport {
            project_id: project_id.clone(),
            head_sha: repo.head_sha,
            staged,
            selected_files: validated_files,
            diff_text,
            diff_digest,
        })
    }

    fn stage_files(
        &self,
        project_id: &ProjectId,
        canonical_root: &str,
        files: &[String],
    ) -> AppResult<(GitStatusReport, GitDiffReport)> {
        if files.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "must provide at least one explicit file path to stage".to_string(),
                diagnostics: vec![],
            });
        }
        let canon = Self::validate_root(canonical_root)?;
        let repo = self.inspect_repo(canonical_root)?;
        if !repo.is_git_repo {
            return Err(AppError::ValidationFailed {
                message: format!("project '{project_id}' root is not a Git repository"),
                diagnostics: vec![],
            });
        }

        let mut validated = Vec::with_capacity(files.len());
        for f in files {
            validated.push(Self::validate_explicit_relative_path(&canon, f)?);
        }

        let mut args = vec!["add".to_string(), "--".to_string()];
        args.extend(validated.clone());
        let out = Self::run_git_owned(&canon, &args)?;
        if !out.status.success() {
            return Err(AppError::Filesystem {
                operation: "git_add_explicit".to_string(),
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let status = self.status(project_id, canonical_root)?;
        let diff = self.diff(project_id, canonical_root, true, &validated)?;
        Ok((status, diff))
    }

    fn commit_staged(&self, canonical_root: &str, message: &str) -> AppResult<(String, String)> {
        let msg = message.trim();
        if msg.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "git commit message must not be empty".to_string(),
                diagnostics: vec![],
            });
        }
        let canon = Self::validate_root(canonical_root)?;
        let out = Self::run_git(&canon, &["commit", "-m", msg])?;
        if !out.status.success() {
            return Err(AppError::Filesystem {
                operation: "git_commit".to_string(),
                message: format!(
                    "git commit failed: {} {}",
                    String::from_utf8_lossy(&out.stderr).trim(),
                    String::from_utf8_lossy(&out.stdout).trim()
                ),
            });
        }
        let info = self.inspect_repo(canonical_root)?;
        Ok((info.branch_name_or_head(), info.head_sha))
    }
}

trait GitRepoInfoExt {
    fn branch_name_or_head(&self) -> String;
}

impl GitRepoInfoExt for GitRepoInfo {
    fn branch_name_or_head(&self) -> String {
        if self.current_branch.is_empty() {
            "HEAD".to_string()
        } else {
            self.current_branch.clone()
        }
    }
}
