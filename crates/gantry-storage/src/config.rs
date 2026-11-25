use std::path::{Path, PathBuf};

/// Default SQLite busy timeout (5 seconds) per docs/architecture/domain-and-data-model.md §5.
pub const DEFAULT_BUSY_TIMEOUT_MS: u32 = 5_000;

/// Single explicit configuration for the local Gantry SQLite runtime database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub path: PathBuf,
    pub busy_timeout_ms: u32,
    pub enable_wal: bool,
}

impl DatabaseConfig {
    pub fn for_path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            busy_timeout_ms: DEFAULT_BUSY_TIMEOUT_MS,
            enable_wal: true,
        }
    }

    pub fn with_busy_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.busy_timeout_ms = timeout_ms;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}
