use gantry_domain::{DomainError, HarnessDiagnostic};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Shared application error contract returned across CLI and Desktop GUI boundaries.
/// Never leaks raw SQLite, OS, or Tauri error types.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "code", content = "details")]
pub enum AppError {
    #[error("domain error: {message}")]
    Domain { message: String },

    #[error("validation failed: {message}")]
    ValidationFailed {
        message: String,
        #[serde(default)]
        diagnostics: Vec<HarnessDiagnostic>,
    },

    #[error("policy violation ({rule}): {message}")]
    PolicyViolation { rule: String, message: String },

    #[error("approval required or denied: {message}")]
    ApprovalError { message: String },

    #[error("conflict ({kind}): {message}")]
    Conflict { kind: String, message: String },

    #[error("storage error ({operation}): {message}")]
    Storage { operation: String, message: String },

    #[error("filesystem error ({operation}): {message}")]
    Filesystem { operation: String, message: String },

    #[error("configuration error: {message}")]
    Configuration { message: String },

    #[error("not found: {entity} ({id})")]
    NotFound { entity: String, id: String },
}

impl AppError {
    /// Deterministic CLI exit code mapping (§12.4):
    /// - 2: validation failures
    /// - 3: policy / approval denials
    /// - 4: conflicts (duplicate root, stale hash, lock conflict)
    /// - 1: operational / storage / not-found errors
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::ValidationFailed { .. } => 2,
            Self::PolicyViolation { .. } | Self::ApprovalError { .. } => 3,
            Self::Conflict { .. } => 4,
            Self::Domain { .. }
            | Self::Storage { .. }
            | Self::Filesystem { .. }
            | Self::Configuration { .. }
            | Self::NotFound { .. } => 1,
        }
    }
}

impl From<DomainError> for AppError {
    fn from(value: DomainError) -> Self {
        Self::Domain {
            message: value.to_string(),
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;
