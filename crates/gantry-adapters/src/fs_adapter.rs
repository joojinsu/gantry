use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use gantry_app::{
    AppError, AppResult, CanonicalProjectRoot, FsApplyOperation, FsRollbackOperation,
    FsRollbackOutcome, HarnessFsPort,
};
use gantry_domain::{ChangeOperationKind, HarnessOnboardingAction};
use gantry_harness::{
    is_forbidden_relative_path, normalize_project_relative_path, sha256_bytes, HarnessSourceFile,
    HARNESS_ROOT_DIR, INTERNAL_BACKUP_DIR, INTERNAL_STAGING_DIR, MAX_ARTIFACT_FILE_BYTES,
    MAX_SCAN_ARTIFACTS, MAX_SCAN_DEPTH,
};

const MAX_WINDOWS_SHARING_RETRIES: usize = 5;
const INITIAL_BACKOFF_MS: u64 = 15;
/// Hard ceiling on total directory entries visited during a single harness scan
/// (counted eagerly before filtering skipped/forbidden paths or recursing).
pub const MAX_SCAN_ENTRIES_VISITED: usize = 2_000;

/// Safe local filesystem adapter implementing `HarnessFsPort` with Windows-aware
/// canonicalization, reparse/symlink containment, bounded scanning, same-volume staging,
/// Win32 `MoveFileExW` atomic replacement with bounded sharing-violation backoff, and
/// verified reverse-order rollback (REV-08).
#[derive(Debug, Default, Clone)]
pub struct LocalFilesystemAdapter;

impl LocalFilesystemAdapter {
    pub fn new() -> Self {
        Self
    }

    fn strip_verbatim_prefix(path: &Path) -> String {
        let s = path.to_string_lossy();
        #[cfg(target_os = "windows")]
        {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return format!(r"\\{rest}");
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return rest.to_string();
            }
        }
        s.into_owned()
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

    /// Resolves a normalized project-relative path inside `root`, rejecting any symlink or
    /// Windows reparse point along existing path components.
    fn resolve_contained_path(root: &Path, norm_rel: &str) -> AppResult<PathBuf> {
        let mut cursor = root.to_path_buf();
        for segment in norm_rel.split('/') {
            cursor.push(segment);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) => {
                    if Self::is_symlink_or_reparse(&meta) {
                        return Err(AppError::PolicyViolation {
                            rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                            message: format!(
                                "symlink or reparse point rejected along path '{norm_rel}'"
                            ),
                        });
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    // Non-existent suffix is allowed for Create / staging creation.
                }
                Err(err) => {
                    return Err(AppError::Filesystem {
                        operation: "inspect_path".to_string(),
                        message: format!("failed inspecting '{norm_rel}': {err}"),
                    });
                }
            }
        }
        Ok(cursor)
    }

    fn resolve_internal_path(root: &Path, internal_rel: &str) -> AppResult<PathBuf> {
        let norm = normalize_project_relative_path(internal_rel)?;
        if !norm.starts_with(".gantry/.gantry-staging/")
            && !norm.starts_with(".gantry/.gantry-backups/")
        {
            return Err(AppError::PolicyViolation {
                rule: "INTERNAL_STORAGE_BOUNDARY".to_string(),
                message: format!("invalid internal storage path '{norm}'"),
            });
        }
        Self::resolve_contained_path(root, &norm)
    }

    fn is_transient_sharing_error(err: &io::Error) -> bool {
        if err.kind() == io::ErrorKind::PermissionDenied {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            if matches!(err.raw_os_error(), Some(32) | Some(33) | Some(5)) {
                return true;
            }
        }
        false
    }

    fn retry_bounded<T, F>(operation: &str, mut f: F) -> AppResult<T>
    where
        F: FnMut() -> io::Result<T>,
    {
        let mut delay_ms = INITIAL_BACKOFF_MS;
        for attempt in 0..=MAX_WINDOWS_SHARING_RETRIES {
            match f() {
                Ok(val) => return Ok(val),
                Err(err)
                    if attempt < MAX_WINDOWS_SHARING_RETRIES
                        && Self::is_transient_sharing_error(&err) =>
                {
                    thread::sleep(Duration::from_millis(delay_ms));
                    delay_ms = (delay_ms * 2).min(240);
                }
                Err(err) => {
                    return Err(AppError::Filesystem {
                        operation: operation.to_string(),
                        message: err.to_string(),
                    });
                }
            }
        }
        unreachable!("retry loop always returns")
    }

    /// Writes bytes to a file and flushes with `sync_all()`.
    fn write_and_sync(path: &Path, bytes: &[u8]) -> AppResult<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| AppError::Filesystem {
                operation: "create_parent_dir".to_string(),
                message: err.to_string(),
            })?;
        }
        Self::retry_bounded("write_and_sync", || {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })
    }

    /// Replaces `dest` with `src` on the same volume.
    /// On Windows uses Win32 `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`.
    fn atomic_replace_file(src: &Path, dest: &Path) -> AppResult<()> {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|err| AppError::Filesystem {
                operation: "create_dest_dir".to_string(),
                message: err.to_string(),
            })?;
        }

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{
                MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
            };

            let src_wide: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
            let dest_wide: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();

            Self::retry_bounded("windows_move_file_ex", || {
                // SAFETY: Both pointers are valid NUL-terminated UTF-16 buffers for the call duration.
                let ok = unsafe {
                    MoveFileExW(
                        src_wide.as_ptr(),
                        dest_wide.as_ptr(),
                        MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                    )
                };
                if ok == 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            })
        }

        #[cfg(not(target_os = "windows"))]
        {
            Self::retry_bounded("posix_rename", || fs::rename(src, dest))
        }
    }

    fn walk_harness_dir(
        root: &Path,
        dir: &Path,
        depth: usize,
        visited_entries: &mut usize,
        out: &mut Vec<HarnessSourceFile>,
    ) -> AppResult<()> {
        if depth > MAX_SCAN_DEPTH {
            return Err(AppError::PolicyViolation {
                rule: "SCAN_DEPTH_EXCEEDED".to_string(),
                message: format!("Harness scan exceeded max depth ({MAX_SCAN_DEPTH})"),
            });
        }

        let dir_iter = fs::read_dir(dir).map_err(|err| AppError::Filesystem {
            operation: "read_dir".to_string(),
            message: err.to_string(),
        })?;
        let mut entries: Vec<fs::DirEntry> = Vec::new();
        for item in dir_iter {
            *visited_entries = visited_entries.saturating_add(1);
            if *visited_entries > MAX_SCAN_ENTRIES_VISITED {
                return Err(AppError::PolicyViolation {
                    rule: "SCAN_ENTRY_LIMIT".to_string(),
                    message: format!(
                        "Harness scan exceeded maximum visited entries ({MAX_SCAN_ENTRIES_VISITED})"
                    ),
                });
            }
            let entry = item.map_err(|err| AppError::Filesystem {
                operation: "read_dir_entry".to_string(),
                message: err.to_string(),
            })?;
            entries.push(entry);
        }
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|err| AppError::Filesystem {
                operation: "symlink_metadata".to_string(),
                message: err.to_string(),
            })?;
            if Self::is_symlink_or_reparse(&meta) {
                return Err(AppError::PolicyViolation {
                    rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                    message: format!(
                        "symlink or reparse point rejected inside Harness directory: '{}'",
                        entry.file_name().to_string_lossy()
                    ),
                });
            }

            let rel = path
                .strip_prefix(root)
                .map_err(|err| AppError::Filesystem {
                    operation: "strip_prefix".to_string(),
                    message: err.to_string(),
                })?
                .to_string_lossy()
                .replace('\\', "/");

            if is_forbidden_relative_path(&rel) {
                continue;
            }

            if meta.is_dir() {
                Self::walk_harness_dir(root, &path, depth + 1, visited_entries, out)?;
            } else if meta.is_file() {
                if out.len() >= MAX_SCAN_ARTIFACTS {
                    return Err(AppError::PolicyViolation {
                        rule: "SCAN_ARTIFACT_LIMIT".to_string(),
                        message: format!(
                            "Harness scan exceeded maximum artifact count ({MAX_SCAN_ARTIFACTS})"
                        ),
                    });
                }
                if meta.len() as usize > MAX_ARTIFACT_FILE_BYTES {
                    return Err(AppError::PolicyViolation {
                        rule: "ARTIFACT_SIZE_LIMIT".to_string(),
                        message: format!(
                            "file '{rel}' exceeds maximum Harness artifact size ({MAX_ARTIFACT_FILE_BYTES} bytes)"
                        ),
                    });
                }
                let bytes = fs::read(&path).map_err(|err| AppError::Filesystem {
                    operation: "read_artifact".to_string(),
                    message: format!("failed reading '{rel}': {err}"),
                })?;
                out.push(HarnessSourceFile {
                    relative_path: rel,
                    bytes,
                });
            }
        }
        Ok(())
    }
}

impl HarnessFsPort for LocalFilesystemAdapter {
    fn canonicalize_project_root(&self, raw_path: &str) -> AppResult<CanonicalProjectRoot> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "project root path must not be empty".to_string(),
                diagnostics: vec![],
            });
        }
        if trimmed.bytes().any(|b| b == 0 || b < 0x20) {
            return Err(AppError::PolicyViolation {
                rule: "INVALID_ROOT_PATH".to_string(),
                message: "project root path contains control characters".to_string(),
            });
        }
        #[cfg(target_os = "windows")]
        {
            if trimmed.starts_with(r"\\") && !trimmed.starts_with(r"\\?\") {
                return Err(AppError::PolicyViolation {
                    rule: "UNC_ROOT_FORBIDDEN".to_string(),
                    message: "UNC network paths are not permitted as local project roots"
                        .to_string(),
                });
            }
        }

        let input_path = Path::new(trimmed);
        let lmeta = fs::symlink_metadata(input_path).map_err(|err| AppError::ValidationFailed {
            message: format!("project root '{}' cannot be accessed: {err}", trimmed),
            diagnostics: vec![],
        })?;
        if Self::is_symlink_or_reparse(&lmeta) {
            return Err(AppError::PolicyViolation {
                rule: "ROOT_SYMLINK_FORBIDDEN".to_string(),
                message: format!(
                    "project root '{}' is a symlink or reparse point; register the real target directory directly",
                    trimmed
                ),
            });
        }
        if !lmeta.is_dir() {
            return Err(AppError::ValidationFailed {
                message: format!("project root '{}' is not a directory", trimmed),
                diagnostics: vec![],
            });
        }

        let canonical = fs::canonicalize(input_path).map_err(|err| AppError::Filesystem {
            operation: "canonicalize_root".to_string(),
            message: format!("failed to canonicalize '{}': {err}", trimmed),
        })?;
        let display_root_path = Self::strip_verbatim_prefix(&canonical);

        #[cfg(target_os = "windows")]
        let canonical_root_key = display_root_path.replace('\\', "/").to_ascii_lowercase();
        #[cfg(not(target_os = "windows"))]
        let canonical_root_key = display_root_path.clone();

        Ok(CanonicalProjectRoot {
            storage_root_path: display_root_path.clone(),
            display_root_path,
            canonical_root_key,
        })
    }

    fn is_root_available(&self, root_path: &str) -> bool {
        fs::symlink_metadata(root_path)
            .map(|m| m.is_dir() && !Self::is_symlink_or_reparse(&m))
            .unwrap_or(false)
    }

    fn scan_harness_files(&self, root_path: &str) -> AppResult<Vec<HarnessSourceFile>> {
        let root = Path::new(root_path);
        if !self.is_root_available(root_path) {
            return Err(AppError::Filesystem {
                operation: "scan_harness_files".to_string(),
                message: "project root directory is unavailable or invalid".to_string(),
            });
        }
        let harness_dir = root.join(HARNESS_ROOT_DIR);
        match fs::symlink_metadata(&harness_dir) {
            Ok(meta) => {
                if Self::is_symlink_or_reparse(&meta) {
                    return Err(AppError::PolicyViolation {
                        rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                        message: "'.gantry' directory must not be a symlink or reparse point"
                            .to_string(),
                    });
                }
                if !meta.is_dir() {
                    return Err(AppError::ValidationFailed {
                        message: "'.gantry' exists but is not a directory".to_string(),
                        diagnostics: vec![],
                    });
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(err) => {
                return Err(AppError::Filesystem {
                    operation: "inspect_harness_dir".to_string(),
                    message: err.to_string(),
                });
            }
        }

        let mut files = Vec::new();
        let mut visited_entries = 0usize;
        Self::walk_harness_dir(root, &harness_dir, 0, &mut visited_entries, &mut files)?;
        files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(files)
    }

    fn read_project_file(
        &self,
        root_path: &str,
        relative_path: &str,
    ) -> AppResult<Option<Vec<u8>>> {
        let norm = normalize_project_relative_path(relative_path)?;
        if is_forbidden_relative_path(&norm) {
            return Err(AppError::PolicyViolation {
                rule: "FORBIDDEN_PATH".to_string(),
                message: format!("reading forbidden path '{norm}' is blocked"),
            });
        }
        let root = Path::new(root_path);
        let full = Self::resolve_contained_path(root, &norm)?;
        match fs::symlink_metadata(&full) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err(AppError::ValidationFailed {
                        message: format!("path '{norm}' is not a regular file"),
                        diagnostics: vec![],
                    });
                }
                if meta.len() as usize > MAX_ARTIFACT_FILE_BYTES {
                    return Err(AppError::PolicyViolation {
                        rule: "ARTIFACT_SIZE_LIMIT".to_string(),
                        message: format!(
                            "file '{norm}' exceeds maximum size ({MAX_ARTIFACT_FILE_BYTES} bytes)"
                        ),
                    });
                }
                let bytes = Self::retry_bounded("read_project_file", || fs::read(&full))?;
                Ok(Some(bytes))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(AppError::Filesystem {
                operation: "read_project_file".to_string(),
                message: err.to_string(),
            }),
        }
    }

    fn stage_proposed_bytes(
        &self,
        root_path: &str,
        change_id: &str,
        seq_order: u32,
        bytes: &[u8],
    ) -> AppResult<String> {
        let rel = format!("{INTERNAL_STAGING_DIR}/{change_id}/op_{seq_order:04}.staged");
        let root = Path::new(root_path);
        let full = Self::resolve_internal_path(root, &rel)?;
        Self::write_and_sync(&full, bytes)?;
        Ok(rel)
    }

    fn read_internal_file(&self, root_path: &str, rel_path: &str) -> AppResult<Vec<u8>> {
        let root = Path::new(root_path);
        let full = Self::resolve_internal_path(root, rel_path)?;
        Self::retry_bounded("read_internal_file", || fs::read(&full))
    }

    fn create_pre_image_backup(
        &self,
        root_path: &str,
        change_id: &str,
        seq_order: u32,
        relative_path: &str,
        expected_sha256: &str,
    ) -> AppResult<String> {
        let bytes = self
            .read_project_file(root_path, relative_path)?
            .ok_or_else(|| AppError::Conflict {
                kind: "BACKUP_SOURCE_MISSING".to_string(),
                message: format!("cannot back up missing file '{relative_path}'"),
            })?;
        let actual = sha256_bytes(&bytes);
        if actual != expected_sha256 {
            return Err(AppError::Conflict {
                kind: "STALE_HASH_CONFLICT".to_string(),
                message: format!(
                    "backup hash mismatch for '{relative_path}' (expected {expected_sha256}, actual {actual})"
                ),
            });
        }
        let rel = format!("{INTERNAL_BACKUP_DIR}/{change_id}/op_{seq_order:04}.bak");
        let root = Path::new(root_path);
        let full = Self::resolve_internal_path(root, &rel)?;
        Self::write_and_sync(&full, &bytes)?;
        Ok(rel)
    }

    fn apply_operation(&self, root_path: &str, op: &FsApplyOperation) -> AppResult<Option<String>> {
        let norm = normalize_project_relative_path(&op.relative_path)?;
        if is_forbidden_relative_path(&norm) {
            return Err(AppError::PolicyViolation {
                rule: "FORBIDDEN_PATH".to_string(),
                message: format!("apply blocked for forbidden path '{norm}'"),
            });
        }
        let root = Path::new(root_path);
        let dest = Self::resolve_contained_path(root, &norm)?;

        match op.operation {
            ChangeOperationKind::Create => {
                if dest.exists() {
                    return Err(AppError::Conflict {
                        kind: "CREATE_TARGET_EXISTS".to_string(),
                        message: format!("Create target '{norm}' already exists"),
                    });
                }
                let staged_rel =
                    op.staged_rel_path
                        .as_deref()
                        .ok_or_else(|| AppError::Filesystem {
                            operation: "apply_create".to_string(),
                            message: "missing staged_rel_path".to_string(),
                        })?;
                let bytes = self.read_internal_file(root_path, staged_rel)?;
                // Stage sibling temp file on same volume, fsync, then move into destination.
                let tmp = dest.with_extension("gantry-tmp");
                Self::write_and_sync(&tmp, &bytes)?;
                Self::atomic_replace_file(&tmp, &dest)?;

                let verify = fs::read(&dest).map_err(|err| AppError::Filesystem {
                    operation: "verify_create_post".to_string(),
                    message: err.to_string(),
                })?;
                let post_sha = sha256_bytes(&verify);
                if Some(post_sha.as_str()) != op.expected_post_sha256.as_deref() {
                    return Err(AppError::Filesystem {
                        operation: "verify_create_post".to_string(),
                        message: "post-image hash verification failed after Create".to_string(),
                    });
                }
                Ok(Some(post_sha))
            }
            ChangeOperationKind::Modify => {
                let staged_rel =
                    op.staged_rel_path
                        .as_deref()
                        .ok_or_else(|| AppError::Filesystem {
                            operation: "apply_modify".to_string(),
                            message: "missing staged_rel_path".to_string(),
                        })?;
                let bytes = self.read_internal_file(root_path, staged_rel)?;
                let tmp = dest.with_extension("gantry-tmp");
                Self::write_and_sync(&tmp, &bytes)?;
                Self::atomic_replace_file(&tmp, &dest)?;

                let verify = fs::read(&dest).map_err(|err| AppError::Filesystem {
                    operation: "verify_modify_post".to_string(),
                    message: err.to_string(),
                })?;
                let post_sha = sha256_bytes(&verify);
                if Some(post_sha.as_str()) != op.expected_post_sha256.as_deref() {
                    return Err(AppError::Filesystem {
                        operation: "verify_modify_post".to_string(),
                        message: "post-image hash verification failed after Modify".to_string(),
                    });
                }
                Ok(Some(post_sha))
            }
            ChangeOperationKind::Delete => {
                Self::retry_bounded("delete_file", || fs::remove_file(&dest))?;
                Ok(None)
            }
        }
    }

    fn rollback_operation(
        &self,
        root_path: &str,
        op: &FsRollbackOperation,
    ) -> AppResult<FsRollbackOutcome> {
        let norm = normalize_project_relative_path(&op.relative_path)?;
        let root = Path::new(root_path);
        let dest = Self::resolve_contained_path(root, &norm)?;

        match op.operation {
            ChangeOperationKind::Create => {
                let current = self.read_project_file(root_path, &norm)?;
                let Some(bytes) = current else {
                    return Ok(FsRollbackOutcome::RolledBack);
                };
                let live_sha = sha256_bytes(&bytes);
                if Some(live_sha.as_str()) != op.expected_post_sha256.as_deref() {
                    return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                        "created file '{norm}' was modified externally; refusing unsafe delete"
                    )));
                }
                Self::retry_bounded("rollback_create_delete", || fs::remove_file(&dest))?;
                Ok(FsRollbackOutcome::RolledBack)
            }
            ChangeOperationKind::Modify => {
                let Some(backup_rel) = op.backup_rel_path.as_deref() else {
                    return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                        "missing backup path for modified file '{norm}'"
                    )));
                };
                let backup_bytes = match self.read_internal_file(root_path, backup_rel) {
                    Ok(b) => b,
                    Err(err) => {
                        return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                            "cannot read backup for '{norm}': {err}"
                        )));
                    }
                };
                let backup_sha = sha256_bytes(&backup_bytes);
                if Some(backup_sha.as_str()) != op.expected_pre_sha256.as_deref() {
                    return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                        "backup integrity mismatch for '{norm}'"
                    )));
                }

                let current = self.read_project_file(root_path, &norm)?;
                if let Some(live_bytes) = current {
                    let live_sha = sha256_bytes(&live_bytes);
                    if live_sha == backup_sha {
                        return Ok(FsRollbackOutcome::RolledBack);
                    }
                    if Some(live_sha.as_str()) != op.expected_post_sha256.as_deref() {
                        return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                            "modified file '{norm}' changed externally after apply; preserving backup"
                        )));
                    }
                }

                let tmp = dest.with_extension("gantry-rb-tmp");
                Self::write_and_sync(&tmp, &backup_bytes)?;
                Self::atomic_replace_file(&tmp, &dest)?;
                Ok(FsRollbackOutcome::RolledBack)
            }
            ChangeOperationKind::Delete => {
                let current = self.read_project_file(root_path, &norm)?;
                if let Some(live_bytes) = current {
                    let live_sha = sha256_bytes(&live_bytes);
                    if Some(live_sha.as_str()) == op.expected_pre_sha256.as_deref() {
                        return Ok(FsRollbackOutcome::RolledBack);
                    }
                    return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                        "deleted file '{norm}' was recreated externally with different content; preserving backup"
                    )));
                }

                let Some(backup_rel) = op.backup_rel_path.as_deref() else {
                    return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                        "missing backup path for deleted file '{norm}'"
                    )));
                };
                let backup_bytes = match self.read_internal_file(root_path, backup_rel) {
                    Ok(b) => b,
                    Err(err) => {
                        return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                            "cannot read backup for deleted '{norm}': {err}"
                        )));
                    }
                };
                if Some(sha256_bytes(&backup_bytes).as_str()) != op.expected_pre_sha256.as_deref() {
                    return Ok(FsRollbackOutcome::NeedsIntervention(format!(
                        "backup integrity mismatch for deleted '{norm}'"
                    )));
                }

                let tmp = dest.with_extension("gantry-rb-tmp");
                Self::write_and_sync(&tmp, &backup_bytes)?;
                Self::atomic_replace_file(&tmp, &dest)?;
                // Verify file is readable on disk.
                let _ = File::open(&dest).map_err(|err| AppError::Filesystem {
                    operation: "verify_rollback_delete".to_string(),
                    message: err.to_string(),
                })?;
                Ok(FsRollbackOutcome::RolledBack)
            }
        }
    }

    fn write_bootstrap_harness_files(
        &self,
        root_path: &str,
        project_name: &str,
        adapter_profile: &str,
    ) -> AppResult<(HarnessOnboardingAction, Vec<String>)> {
        let root = Path::new(root_path);
        let gantry_dir = root.join(".gantry");

        // Never overwrite or reset pre-existing `.gantry` metadata.
        match fs::symlink_metadata(&gantry_dir) {
            Ok(meta) => {
                if Self::is_symlink_or_reparse(&meta) {
                    return Err(AppError::PolicyViolation {
                        rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                        message: format!(
                            "refusing onboarding through symlink or reparse '.gantry' directory in '{}'",
                            root.display()
                        ),
                    });
                }
                if !meta.is_dir() {
                    return Err(AppError::Conflict {
                        kind: "INVALID_GANTRY_ENTRY".to_string(),
                        message: format!(
                            "'.gantry' exists in '{}' as a non-directory entry",
                            root.display()
                        ),
                    });
                }
                return Ok((HarnessOnboardingAction::AdoptedExisting, Vec::new()));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(AppError::Filesystem {
                    operation: "check_bootstrap_harness".to_string(),
                    message: err.to_string(),
                });
            }
        }

        let safe_id = project_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        let manifest_id = if safe_id.is_empty() {
            "gantry-project".to_string()
        } else {
            format!("{safe_id}-harness")
        };
        let manifest_name = if project_name.trim().is_empty() {
            "Gantry Project"
        } else {
            project_name.trim()
        };
        let profile = if adapter_profile.trim().is_empty() {
            "generic"
        } else {
            adapter_profile.trim()
        };

        let manifest_toml = format!(
            "schema_version = 1\nid = \"{manifest_id}\"\nname = \"{}\"\nversion = \"1.0.0\"\nadapter_profile = \"{profile}\"\nprotected_paths = [\".gantry/harness.toml\", \".gantry/policies/**\"]\nsecret_refs = []\n",
            manifest_name.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let policy_toml = "\
schema_version = 1
id = \"core-policy\"
version = \"1.0.0\"

[[path_rules]]
pattern = \".gantry/policies/**\"
level = \"Protected\"
rationale = \"Policies require explicit approval\"

[approval]
require_explicit_gate_for_ai = true
require_explicit_gate_for_protected = true
allow_self_approval = false
approval_ttl_minutes = 60
";
        let validator_toml = "\
schema_version = 1
id = \"schema-check\"
version = \"1.0.0\"
kind = \"schema_check\"
enabled = true
";

        fs::create_dir_all(gantry_dir.join("policies")).map_err(|err| AppError::Filesystem {
            operation: "create_bootstrap_policies_dir".to_string(),
            message: err.to_string(),
        })?;
        fs::create_dir_all(gantry_dir.join("validators")).map_err(|err| AppError::Filesystem {
            operation: "create_bootstrap_validators_dir".to_string(),
            message: err.to_string(),
        })?;

        let files = [
            (".gantry/harness.toml", manifest_toml.as_bytes()),
            (".gantry/policies/default.toml", policy_toml.as_bytes()),
            (".gantry/validators/default.toml", validator_toml.as_bytes()),
        ];
        let mut created = Vec::with_capacity(files.len());
        for (rel, bytes) in files {
            let dest = root.join(rel);
            let tmp = dest.with_extension("gantry-init-tmp");
            Self::write_and_sync(&tmp, bytes)?;
            Self::atomic_replace_file(&tmp, &dest)?;
            created.push(rel.to_string());
        }

        Ok((HarnessOnboardingAction::InitializedNew, created))
    }
}

#[cfg(test)]
mod tests {
    use super::LocalFilesystemAdapter;
    use gantry_app::{FsApplyOperation, FsRollbackOperation, FsRollbackOutcome, HarnessFsPort};
    use gantry_domain::ChangeOperationKind;
    use gantry_harness::sha256_bytes;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn canonicalize_rejects_missing_or_file_and_handles_unicode_paths() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        let unicode_root = dir.path().join("프로젝트_ユニコード");
        fs::create_dir_all(&unicode_root).expect("mkdir");

        let c = adapter
            .canonicalize_project_root(unicode_root.to_str().expect("utf8"))
            .expect("canonicalize unicode");
        assert!(adapter.is_root_available(&c.storage_root_path));

        let file_path = unicode_root.join("not_a_dir.txt");
        fs::write(&file_path, b"hi").expect("write");
        assert!(adapter
            .canonicalize_project_root(file_path.to_str().expect("utf8"))
            .is_err());
        assert!(adapter
            .canonicalize_project_root(dir.path().join("missing").to_str().expect("utf8"))
            .is_err());
    }

    #[test]
    fn create_modify_delete_and_verified_rollback_work_end_to_end() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path().to_str().expect("utf8");
        fs::create_dir_all(dir.path().join(".gantry/docs")).expect("mkdir");

        // 1. Create
        let created_bytes = b"# Created Doc\n";
        let created_sha = sha256_bytes(created_bytes);
        let staged_create = adapter
            .stage_proposed_bytes(root, "chg_1", 1, created_bytes)
            .expect("stage create");
        let post_create = adapter
            .apply_operation(
                root,
                &FsApplyOperation {
                    relative_path: ".gantry/docs/new.md".into(),
                    operation: ChangeOperationKind::Create,
                    expected_pre_sha256: None,
                    expected_post_sha256: Some(created_sha.clone()),
                    staged_rel_path: Some(staged_create),
                },
            )
            .expect("apply create");
        assert_eq!(post_create.as_deref(), Some(created_sha.as_str()));

        // 2. Modify + Backup + Rollback
        let modified_bytes = b"# Modified Doc\n";
        let modified_sha = sha256_bytes(modified_bytes);
        let bak_mod = adapter
            .create_pre_image_backup(root, "chg_2", 1, ".gantry/docs/new.md", &created_sha)
            .expect("backup");
        let staged_mod = adapter
            .stage_proposed_bytes(root, "chg_2", 1, modified_bytes)
            .expect("stage modify");
        adapter
            .apply_operation(
                root,
                &FsApplyOperation {
                    relative_path: ".gantry/docs/new.md".into(),
                    operation: ChangeOperationKind::Modify,
                    expected_pre_sha256: Some(created_sha.clone()),
                    expected_post_sha256: Some(modified_sha.clone()),
                    staged_rel_path: Some(staged_mod),
                },
            )
            .expect("apply modify");

        // External edit makes rollback refuse unsafe overwrite -> NeedsIntervention.
        fs::write(dir.path().join(".gantry/docs/new.md"), b"external edit").expect("ext edit");
        let outcome = adapter
            .rollback_operation(
                root,
                &FsRollbackOperation {
                    relative_path: ".gantry/docs/new.md".into(),
                    operation: ChangeOperationKind::Modify,
                    expected_pre_sha256: Some(created_sha.clone()),
                    expected_post_sha256: Some(modified_sha.clone()),
                    backup_rel_path: Some(bak_mod.clone()),
                },
            )
            .expect("rollback check");
        assert!(matches!(outcome, FsRollbackOutcome::NeedsIntervention(_)));

        // Restore expected post-image and confirm clean rollback restores original bytes.
        fs::write(dir.path().join(".gantry/docs/new.md"), modified_bytes).expect("restore post");
        let outcome2 = adapter
            .rollback_operation(
                root,
                &FsRollbackOperation {
                    relative_path: ".gantry/docs/new.md".into(),
                    operation: ChangeOperationKind::Modify,
                    expected_pre_sha256: Some(created_sha.clone()),
                    expected_post_sha256: Some(modified_sha),
                    backup_rel_path: Some(bak_mod),
                },
            )
            .expect("clean rollback");
        assert_eq!(outcome2, FsRollbackOutcome::RolledBack);
        assert_eq!(
            fs::read(dir.path().join(".gantry/docs/new.md")).expect("read"),
            created_bytes
        );

        // 3. Delete + Rollback
        let bak_del = adapter
            .create_pre_image_backup(root, "chg_3", 1, ".gantry/docs/new.md", &created_sha)
            .expect("backup del");
        adapter
            .apply_operation(
                root,
                &FsApplyOperation {
                    relative_path: ".gantry/docs/new.md".into(),
                    operation: ChangeOperationKind::Delete,
                    expected_pre_sha256: Some(created_sha.clone()),
                    expected_post_sha256: None,
                    staged_rel_path: None,
                },
            )
            .expect("apply delete");
        assert!(!dir.path().join(".gantry/docs/new.md").exists());

        let rb_del = adapter
            .rollback_operation(
                root,
                &FsRollbackOperation {
                    relative_path: ".gantry/docs/new.md".into(),
                    operation: ChangeOperationKind::Delete,
                    expected_pre_sha256: Some(created_sha),
                    expected_post_sha256: None,
                    backup_rel_path: Some(bak_del),
                },
            )
            .expect("rollback delete");
        assert_eq!(rb_del, FsRollbackOutcome::RolledBack);
        assert_eq!(
            fs::read(dir.path().join(".gantry/docs/new.md")).expect("read"),
            created_bytes
        );
    }

    #[test]
    fn scanner_rejects_symlink_or_ignores_internal_dirs() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        fs::create_dir_all(dir.path().join(".gantry/.gantry-staging/chg_1")).expect("mkdir");
        fs::create_dir_all(dir.path().join(".gantry/.gantry-backups/chg_1")).expect("mkdir");
        fs::write(
            dir.path()
                .join(".gantry/.gantry-staging/chg_1/op_0001.staged"),
            b"internal",
        )
        .expect("write");
        fs::write(
            dir.path().join(".gantry/harness.toml"),
            b"schema_version = 1\n",
        )
        .expect("write");

        let scanned = adapter
            .scan_harness_files(dir.path().to_str().expect("utf8"))
            .expect("scan");
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].relative_path, ".gantry/harness.toml");
    }

    #[test]
    fn walk_harness_dir_succeeds_at_exact_2000_visited_entries() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        // Create 4 subdirectories (counted as 4 entries) + 1_996 `.env` skipped files => 2_000 visited, 0 collected.
        // Mix in 100 valid artifacts (still well below MAX_SCAN_ARTIFACTS = 500) + 1_896 skipped = 2_000 exact.
        let harness = dir.path().join(".gantry");
        fs::create_dir_all(&harness).expect("mkdir");
        for d in 0..4 {
            let sub = harness.join(format!("sub_{d}"));
            fs::create_dir_all(&sub).expect("sub mkdir");
            for f in 0..499 {
                if d == 0 && f < 100 {
                    fs::write(sub.join(format!("a_{f:04}.md")), b"ok").expect("write");
                } else {
                    fs::write(sub.join(format!("s_{f:04}.key")), b"skip").expect("write");
                }
            }
        }
        let scanned = adapter
            .scan_harness_files(dir.path().to_str().expect("utf8"))
            .expect("exact 2000 visited entries must succeed");
        assert_eq!(scanned.len(), 100);
    }

    #[test]
    fn walk_harness_dir_fails_closed_on_2001st_visited_entry() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        let harness = dir.path().join(".gantry");
        fs::create_dir_all(&harness).expect("mkdir");
        for i in 0..=super::MAX_SCAN_ENTRIES_VISITED {
            fs::write(harness.join(format!("f_{i:04}.md")), b"x").expect("write");
        }
        let err = adapter
            .scan_harness_files(dir.path().to_str().expect("utf8"))
            .expect_err("2001st entry must fail closed");
        assert!(matches!(
            err,
            gantry_app::AppError::PolicyViolation { ref rule, .. } if rule == "SCAN_ENTRY_LIMIT"
        ));
    }

    #[test]
    fn walk_harness_dir_counts_forbidden_skipped_entries_toward_2001_cap() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        let harness = dir.path().join(".gantry");
        fs::create_dir_all(&harness).expect("mkdir");
        for i in 0..=super::MAX_SCAN_ENTRIES_VISITED {
            let ext = if i % 2 == 0 { "pem" } else { "key" };
            fs::write(harness.join(format!("secret_{i:04}.{ext}")), b"skip").expect("write");
        }
        let err = adapter
            .scan_harness_files(dir.path().to_str().expect("utf8"))
            .expect_err("2001 skipped forbidden entries must fail with SCAN_ENTRY_LIMIT");
        assert!(matches!(
            err,
            gantry_app::AppError::PolicyViolation { ref rule, .. } if rule == "SCAN_ENTRY_LIMIT"
        ));
    }

    #[test]
    fn walk_harness_dir_counts_nested_directories_across_depths_0_to_8() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        let mut cursor = dir.path().join(".gantry");
        fs::create_dir_all(&cursor).expect("mkdir");
        // Depth 0..=8 => 8 nested subdirectories + 1_993 forbidden files across levels = 2_001 entries.
        let mut dirs = vec![cursor.clone()];
        for lvl in 1..=8 {
            cursor = cursor.join(format!("lvl_{lvl}"));
            fs::create_dir_all(&cursor).expect("mkdir lvl");
            dirs.push(cursor.clone());
        }
        let needed_files = super::MAX_SCAN_ENTRIES_VISITED + 1 - 8;
        for i in 0..needed_files {
            let target_dir = &dirs[i % dirs.len()];
            fs::write(target_dir.join(format!("n_{i:04}.key")), b"x").expect("write");
        }
        let err = adapter
            .scan_harness_files(dir.path().to_str().expect("utf8"))
            .expect_err("nested depth 0..=8 hitting 2001 must fail SCAN_ENTRY_LIMIT");
        assert!(matches!(
            err,
            gantry_app::AppError::PolicyViolation { ref rule, .. } if rule == "SCAN_ENTRY_LIMIT"
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn walk_harness_dir_preserves_reparse_escape_rejection_within_visit_cap() {
        let adapter = LocalFilesystemAdapter::new();
        let dir = TempDir::new().expect("temp dir");
        let outside = dir.path().join("outside_target");
        let harness = dir.path().join(".gantry");
        fs::create_dir_all(&outside).expect("mkdir outside");
        fs::create_dir_all(&harness).expect("mkdir");
        fs::write(outside.join("leak.md"), b"outside").expect("write outside");

        let junction = harness.join("escape_link");
        let mklink = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .expect("invoke mklink /J");
        assert!(
            mklink.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&mklink.stderr)
        );

        let err = adapter
            .scan_harness_files(dir.path().to_str().expect("utf8"))
            .expect_err("junction inside .gantry must fail SYMLINK_REPARSE_ESCAPE");
        assert!(matches!(
            err,
            gantry_app::AppError::PolicyViolation { ref rule, .. } if rule == "SYMLINK_REPARSE_ESCAPE"
        ));
    }

    #[test]
    fn walk_harness_dir_bounded_error_propagation_on_missing_or_deep_dir() {
        let dir = TempDir::new().expect("temp dir");
        let mut out = Vec::new();
        let mut visited = 0usize;
        let missing = dir.path().join(".gantry/missing");
        let err = LocalFilesystemAdapter::walk_harness_dir(
            dir.path(),
            &missing,
            0,
            &mut visited,
            &mut out,
        )
        .expect_err("missing dir must map to Filesystem read_dir");
        assert!(matches!(
            err,
            gantry_app::AppError::Filesystem { ref operation, .. } if operation == "read_dir"
        ));

        let deep = dir.path().join(".gantry/too_deep");
        fs::create_dir_all(&deep).expect("mkdir deep");
        let depth_err = LocalFilesystemAdapter::walk_harness_dir(
            dir.path(),
            &deep,
            gantry_harness::MAX_SCAN_DEPTH + 1,
            &mut visited,
            &mut out,
        )
        .expect_err("exceeding max depth must fail with SCAN_DEPTH_EXCEEDED");
        assert!(matches!(
            depth_err,
            gantry_app::AppError::PolicyViolation { ref rule, .. } if rule == "SCAN_DEPTH_EXCEEDED"
        ));
    }
}
