use std::env;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use gantry_app::{AppError, AppResult, ProfileIdentityRef};
use sha2::{Digest, Sha256};

use crate::GANTRY_DB_PATH_ENV;

const WINDOWS_RESERVED_PROFILE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileIdentity {
    pub profile_hash: String,
    pub canonical_db_path: PathBuf,
    pub canonical_db_key: String,
    pub runtime_dir: PathBuf,
    pub lock_file_path: PathBuf,
    pub mutex_name: String,
    pub pipe_name: String,
    pub db_path_sha256: String,
    pub user_sid: String,
}

impl ProfileIdentity {
    /// Resolves and canonicalizes profile identity using precedence:
    /// 1. `--db <PATH>`
    /// 2. `--profile <NAME>` (`%LOCALAPPDATA%\gantry\profiles\<name>\runtime.db`)
    /// 3. `GANTRY_DB_PATH` environment variable
    /// 4. Platform default (`%LOCALAPPDATA%\gantry\runtime.db`)
    pub fn resolve(db_override: Option<PathBuf>, profile_name: Option<&str>) -> AppResult<Self> {
        let env_db = env::var(GANTRY_DB_PATH_ENV)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let data_root = platform_data_root()?;
        let user_sid = current_user_sid()?;
        Self::resolve_with_inputs(
            db_override,
            profile_name,
            env_db.as_deref(),
            &data_root,
            &user_sid,
        )
    }

    /// Deterministic resolver helper taking explicit env/root/SID inputs (for unit testing).
    pub fn resolve_with_inputs(
        db_override: Option<PathBuf>,
        profile_name: Option<&str>,
        env_db_path: Option<&str>,
        data_root: &Path,
        user_sid: &str,
    ) -> AppResult<Self> {
        let raw_path = if let Some(path) = db_override {
            if path.as_os_str().is_empty() {
                return Err(AppError::Configuration {
                    message: "explicit --db database path must not be empty".to_string(),
                });
            }
            path
        } else if let Some(profile) = profile_name {
            validate_profile_name(profile)?;
            data_root.join("profiles").join(profile).join("runtime.db")
        } else if let Some(raw_env) = env_db_path {
            let trimmed = raw_env.trim();
            if trimmed.is_empty() {
                return Err(AppError::Configuration {
                    message: format!("{GANTRY_DB_PATH_ENV} must not be empty"),
                });
            }
            PathBuf::from(trimmed)
        } else {
            data_root.join("runtime.db")
        };

        compute_profile_identity_with_sid(&raw_path, user_sid)
    }

    pub fn as_ref_dto(&self) -> ProfileIdentityRef {
        ProfileIdentityRef {
            profile_hash: self.profile_hash.clone(),
            canonical_db_path: self.canonical_db_path.clone(),
            runtime_dir: self.runtime_dir.clone(),
            lock_file_path: self.lock_file_path.clone(),
            mutex_name: self.mutex_name.clone(),
            pipe_name: self.pipe_name.clone(),
            db_path_sha256: self.db_path_sha256.clone(),
        }
    }
}

pub fn validate_profile_name(raw: &str) -> AppResult<()> {
    if raw.is_empty() || raw.len() > 32 {
        return Err(AppError::Configuration {
            message: format!(
                "invalid profile name '{raw}': must be 1..=32 ASCII lowercase characters matching ^[a-z0-9][a-z0-9_-]{{0,31}}$"
            ),
        });
    }
    let bytes = raw.as_bytes();
    let first_ok = matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9');
    let rest_ok = bytes[1..]
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
    if !first_ok || !rest_ok {
        return Err(AppError::Configuration {
            message: format!(
                "invalid profile name '{raw}': must match ^[a-z0-9][a-z0-9_-]{{0,31}}$"
            ),
        });
    }
    let lower = raw.to_ascii_lowercase();
    if WINDOWS_RESERVED_PROFILE_NAMES.contains(&lower.as_str()) {
        return Err(AppError::Configuration {
            message: format!("invalid profile name '{raw}': Windows reserved device name rejected"),
        });
    }
    Ok(())
}

/// Computes canonical `ProfileIdentity` for `raw_db_path` and an explicit OS user SID,
/// enforcing symlink/reparse rejection and deterministic normalization even when the DB
/// file does not yet exist.
pub fn compute_profile_identity_with_sid(
    raw_db_path: &Path,
    user_sid: &str,
) -> AppResult<ProfileIdentity> {
    if user_sid.trim().is_empty() {
        return Err(AppError::Configuration {
            message: "Windows user SID must not be empty".to_string(),
        });
    }

    let (canonical_db_path, runtime_dir, canonical_db_key) =
        canonicalize_db_path_checked(raw_db_path)?;

    let sid_norm = user_sid.trim().to_ascii_lowercase();
    let mut profile_hasher = Sha256::new();
    profile_hasher.update(sid_norm.as_bytes());
    profile_hasher.update(b"\0");
    profile_hasher.update(canonical_db_key.as_bytes());
    let profile_digest = profile_hasher.finalize();
    let full_profile_hex = to_lower_hex(&profile_digest);
    // ADR-0007 L83 & ADR-0008 L74: 16-char lowercase hex prefix (64-bit).
    let profile_hash = full_profile_hex[..16].to_string();

    let mut db_hasher = Sha256::new();
    db_hasher.update(canonical_db_key.as_bytes());
    let db_path_sha256 = to_lower_hex(&db_hasher.finalize());

    let lock_file_path = runtime_dir.join(format!("engine-{profile_hash}.lock"));
    let mutex_name = format!(r"Local\GantryEngine-{profile_hash}");
    let pipe_name = format!(r"\\.\pipe\gantry-engine-{profile_hash}");

    Ok(ProfileIdentity {
        profile_hash,
        canonical_db_path,
        canonical_db_key,
        runtime_dir,
        lock_file_path,
        mutex_name,
        pipe_name,
        db_path_sha256,
        user_sid: sid_norm,
    })
}

fn canonicalize_db_path_checked(raw_db_path: &Path) -> AppResult<(PathBuf, PathBuf, String)> {
    let abs = if raw_db_path.is_absolute() {
        normalize_lexical_components(raw_db_path)?
    } else {
        let cwd = env::current_dir().map_err(|err| AppError::Configuration {
            message: format!("unable to resolve current working directory: {err}"),
        })?;
        normalize_lexical_components(&cwd.join(raw_db_path))?
    };

    // Walk every existing path prefix and reject symlinks or Windows reparse points.
    reject_reparse_along_existing_prefixes(&abs)?;

    // Split into deepest existing ancestor and non-existent suffix (e.g. uncreated runtime dir / runtime.db).
    let mut existing = abs.clone();
    let mut tail_rev = Vec::new();
    while !existing.exists() {
        if let Some(name) = existing.file_name() {
            tail_rev.push(name.to_os_string());
        } else {
            break;
        }
        if !existing.pop() {
            break;
        }
    }

    let canon_existing = if existing.as_os_str().is_empty() {
        abs.clone()
    } else {
        let meta = fs::symlink_metadata(&existing).map_err(|err| AppError::Filesystem {
            operation: "inspect_db_ancestor".to_string(),
            message: err.to_string(),
        })?;
        if is_symlink_or_reparse(&meta) {
            return Err(AppError::PolicyViolation {
                rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                message: format!(
                    "symlink or reparse point rejected along database path '{}'",
                    existing.display()
                ),
            });
        }
        let canon = fs::canonicalize(&existing).map_err(|err| AppError::Filesystem {
            operation: "canonicalize_db_ancestor".to_string(),
            message: format!("failed canonicalizing '{}': {err}", existing.display()),
        })?;
        strip_verbatim_path(&canon)
    };

    let mut canonical_db_path = canon_existing;
    for seg in tail_rev.into_iter().rev() {
        canonical_db_path.push(seg);
    }

    let runtime_dir = canonical_db_path
        .parent()
        .map(Path::to_path_buf)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| AppError::Configuration {
            message: format!(
                "database path '{}' must have a valid parent directory",
                canonical_db_path.display()
            ),
        })?;

    #[cfg(target_os = "windows")]
    let canonical_db_key = canonical_db_path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();

    #[cfg(not(target_os = "windows"))]
    let canonical_db_key = canonical_db_path.to_string_lossy().into_owned();

    Ok((canonical_db_path, runtime_dir, canonical_db_key))
}

fn normalize_lexical_components(path: &Path) -> AppResult<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(AppError::PolicyViolation {
                        rule: "PATH_TRAVERSAL".to_string(),
                        message: format!("path '{}' escapes filesystem root", path.display()),
                    });
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    Ok(out)
}

pub(crate) fn reject_reparse_along_existing_prefixes(path: &Path) -> AppResult<()> {
    let mut cursor = PathBuf::new();
    for comp in path.components() {
        cursor.push(comp.as_os_str());
        if matches!(comp, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(AppError::PolicyViolation {
                        rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                        message: format!(
                            "symlink or reparse point rejected along path '{}'",
                            cursor.display()
                        ),
                    });
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(AppError::Filesystem {
                    operation: "inspect_db_prefix".to_string(),
                    message: format!("failed inspecting '{}': {err}", cursor.display()),
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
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

fn strip_verbatim_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    #[cfg(target_os = "windows")]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn platform_data_root() -> AppResult<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
            if !local_app_data.trim().is_empty() {
                return Ok(PathBuf::from(local_app_data).join("gantry"));
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return Ok(PathBuf::from(xdg).join("gantry"));
            }
        }
        if let Ok(home) = env::var("HOME") {
            if !home.trim().is_empty() {
                return Ok(PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("gantry"));
            }
        }
    }

    let cwd = env::current_dir().map_err(|err| AppError::Configuration {
        message: format!("unable to resolve fallback data root: {err}"),
    })?;
    Ok(cwd.join(".gantry"))
}

fn to_lower_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

#[cfg(target_os = "windows")]
pub fn current_user_sid() -> AppResult<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    struct TokenGuard(HANDLE);
    impl Drop for TokenGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalFreePwstr(*mut u16);
    impl Drop for LocalFreePwstr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0 as _);
                }
            }
        }
    }

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(AppError::Configuration {
                message: format!("OpenProcessToken failed: {}", io::Error::last_os_error()),
            });
        }
        let _token_guard = TokenGuard(token);

        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            return Err(AppError::Configuration {
                message: format!(
                    "GetTokenInformation size query failed: {}",
                    io::Error::last_os_error()
                ),
            });
        }

        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            needed,
            &mut needed,
        ) == 0
        {
            return Err(AppError::Configuration {
                message: format!(
                    "GetTokenInformation(TokenUser) failed: {}",
                    io::Error::last_os_error()
                ),
            });
        }

        let token_user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut raw_str: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(token_user.User.Sid, &mut raw_str) == 0 {
            return Err(AppError::Configuration {
                message: format!(
                    "ConvertSidToStringSidW failed: {}",
                    io::Error::last_os_error()
                ),
            });
        }
        let _str_guard = LocalFreePwstr(raw_str);

        let mut len = 0usize;
        while *raw_str.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(raw_str, len);
        Ok(String::from_utf16_lossy(slice))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn current_user_sid() -> AppResult<String> {
    Ok(format!(
        "uid:{}",
        env::var("USER").unwrap_or_else(|_| "unknown".to_string())
    ))
}
