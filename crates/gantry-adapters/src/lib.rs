//! Concrete local environment, filesystem, and deterministic tool/provider test adapters.

pub mod daemon_identity;
pub mod fs_adapter;
pub mod git_adapter;
pub mod mock_provider;
pub mod mock_tools;
pub mod os_singleton;
pub mod process_runner;

use std::env;
use std::path::PathBuf;

use gantry_app::{AppError, AppResult};

pub use daemon_identity::{compute_profile_identity_with_sid, ProfileIdentity};
pub use fs_adapter::{LocalFilesystemAdapter, MAX_SCAN_ENTRIES_VISITED};
pub use git_adapter::LocalGitAdapter;
pub use mock_provider::MockAgentProvider;
pub use mock_tools::BuiltinToolExecutor;
pub use os_singleton::{current_process_started_at_unix_ms, WindowsOsSingletonAdapter};
#[cfg(target_os = "windows")]
pub use os_singleton::{verify_runtime_directory, CurrentUserSecurityDescriptor};
pub use process_runner::{redact_secrets, LocalProcessExecutor};

/// Environment variable allowing explicit override of the local SQLite runtime DB path.
pub const GANTRY_DB_PATH_ENV: &str = "GANTRY_DB_PATH";

/// Single canonical local platform path resolver shared by CLI and Desktop composition roots.
pub struct LocalPathsAdapter;

impl LocalPathsAdapter {
    /// Resolves the SQLite database path with deterministic precedence:
    /// 1. Explicit caller override (e.g., CLI `--db <PATH>`).
    /// 2. `GANTRY_DB_PATH` environment variable (if set and non-empty).
    /// 3. User-local platform data directory (`%LOCALAPPDATA%\gantry\runtime.db` on Windows,
    ///    `$XDG_DATA_HOME/gantry/runtime.db` or `$HOME/.local/share/gantry/runtime.db` on Unix).
    pub fn resolve_database_path(explicit_override: Option<PathBuf>) -> AppResult<PathBuf> {
        if let Some(path) = explicit_override {
            if path.as_os_str().is_empty() {
                return Err(AppError::Configuration {
                    message: "explicit database path must not be empty".to_string(),
                });
            }
            return Ok(path);
        }

        if let Ok(raw) = env::var(GANTRY_DB_PATH_ENV) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed));
            }
        }

        Self::default_platform_db_path()
    }

    fn default_platform_db_path() -> AppResult<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
                if !local_app_data.trim().is_empty() {
                    return Ok(PathBuf::from(local_app_data)
                        .join("gantry")
                        .join("runtime.db"));
                }
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            if let Ok(xdg) = env::var("XDG_DATA_HOME") {
                if !xdg.trim().is_empty() {
                    return Ok(PathBuf::from(xdg).join("gantry").join("runtime.db"));
                }
            }
            if let Ok(home) = env::var("HOME") {
                if !home.trim().is_empty() {
                    return Ok(PathBuf::from(home)
                        .join(".local")
                        .join("share")
                        .join("gantry")
                        .join("runtime.db"));
                }
            }
        }

        let cwd = env::current_dir().map_err(|err| AppError::Configuration {
            message: format!("unable to resolve fallback working directory: {err}"),
        })?;
        Ok(cwd.join(".gantry").join("runtime.db"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::LocalPathsAdapter;

    #[test]
    fn explicit_override_wins_over_default() {
        let custom = PathBuf::from("custom/gantry-test.db");
        let resolved =
            LocalPathsAdapter::resolve_database_path(Some(custom.clone())).expect("resolve");
        assert_eq!(resolved, custom);
    }

    #[test]
    fn empty_override_is_rejected() {
        assert!(LocalPathsAdapter::resolve_database_path(Some(PathBuf::new())).is_err());
    }
}
