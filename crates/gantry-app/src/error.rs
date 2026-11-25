use gantry_domain::DomainError;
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
    ValidationFailed { message: String },

    #[error("storage error ({operation}): {message}")]
    Storage { operation: String, message: String },

    #[error("configuration error: {message}")]
    Configuration { message: String },

    #[error("not found: {entity} ({id})")]
    NotFound { entity: String, id: String },
}

impl From<DomainError> for AppError {
    fn from(value: DomainError) -> Self {
        Self::Domain {
            message: value.to_string(),
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;
