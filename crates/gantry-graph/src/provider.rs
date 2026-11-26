use gantry_domain::{CorrelationId, GraphRunId, NodeExecutionId, ProjectId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::schema::SimpleSchema;

/// Provider-neutral kind enum; live vendor SDKs are intentionally excluded in Mission 03.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    Mock,
    OpenAiCompatible,
    AnthropicCompatible,
    GeminiCompatible,
    LocalOllama,
}

impl ProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mock => "Mock",
            Self::OpenAiCompatible => "OpenAiCompatible",
            Self::AnthropicCompatible => "AnthropicCompatible",
            Self::GeminiCompatible => "GeminiCompatible",
            Self::LocalOllama => "LocalOllama",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Mock" => Some(Self::Mock),
            "OpenAiCompatible" => Some(Self::OpenAiCompatible),
            "AnthropicCompatible" => Some(Self::AnthropicCompatible),
            "GeminiCompatible" => Some(Self::GeminiCompatible),
            "LocalOllama" => Some(Self::LocalOllama),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderAvailability {
    Enabled,
    Disabled,
}

impl ProviderAvailability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Enabled" => Some(Self::Enabled),
            "Disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

/// Capabilities advertised by an Agent Provider / Model Profile (§3.9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub supports_streaming: bool,
    pub supports_structured_output: bool,
    pub supports_tool_calling: bool,
    pub supports_multimodal: bool,
    pub max_context_tokens: u64,
    pub max_output_tokens: u64,
    pub rate_limit_rpm: Option<u32>,
}

impl Default for ProviderCapabilities {
    fn default() -> Self {
        Self {
            supports_streaming: false,
            supports_structured_output: true,
            supports_tool_calling: true,
            supports_multimodal: false,
            max_context_tokens: 128_000,
            max_output_tokens: 8_192,
            rate_limit_rpm: Some(60),
        }
    }
}

/// Provider & Model Profile stored in the registry.
/// Secret values are NEVER stored; only opaque `secret_ref` (`keychain://...` or `env://...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProviderProfile {
    pub profile_id: String,
    pub project_id: Option<ProjectId>,
    pub provider_id: String,
    pub provider_kind: ProviderKind,
    pub provider_version: String,
    pub model_id: String,
    pub display_name: String,
    pub secret_ref: Option<String>,
    pub capabilities: ProviderCapabilities,
    pub availability: ProviderAvailability,
}

/// Validates an opaque secret reference without resolving it.
/// Rejects raw secrets/tokens or unsupported schemes.
pub fn validate_secret_ref(secret_ref: &str) -> Result<(), String> {
    let trimmed = secret_ref.trim();
    if trimmed.is_empty() {
        return Err("secret_ref must not be empty".to_string());
    }
    if trimmed != secret_ref || trimmed.chars().any(char::is_whitespace) {
        return Err("secret_ref must not contain whitespace".to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("keychain://") {
        if rest.is_empty()
            || rest.len() > 128
            || !rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
        {
            return Err("keychain:// secret_ref contains invalid characters".to_string());
        }
        return Ok(());
    }
    if let Some(rest) = trimmed.strip_prefix("env://") {
        if rest.is_empty()
            || rest.len() > 128
            || !rest
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(
                "env:// secret_ref must reference an uppercase environment variable name"
                    .to_string(),
            );
        }
        return Ok(());
    }
    Err(
        "secret_ref must use approved scheme 'keychain://' or 'env://' (raw secrets are forbidden)"
            .to_string(),
    )
}

/// Masks a secret reference for safe display in CLI/GUI without ever exposing secret values.
pub fn mask_secret_ref(secret_ref: Option<&str>) -> Option<String> {
    let raw = secret_ref?;
    if let Some(rest) = raw.strip_prefix("keychain://") {
        let tail = rest.rsplit('/').next().unwrap_or("configured");
        let suffix = if tail.len() > 4 {
            &tail[tail.len() - 4..]
        } else {
            tail
        };
        Some(format!("keychain://***{suffix}"))
    } else if let Some(rest) = raw.strip_prefix("env://") {
        let suffix = if rest.len() > 4 {
            &rest[rest.len() - 4..]
        } else {
            rest
        };
        Some(format!("env://***{suffix}"))
    } else {
        Some("[INVALID_SECRET_REF]".to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub role: String,
    pub content: String,
}

/// Untrusted tool call proposal returned by an Agent Provider.
/// Must be independently resolved and authorized by `gantry-app` before execution (§6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposedToolCall {
    pub call_id: String,
    pub tool_id: String,
    pub tool_version: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentFinishReason {
    Stop,
    ToolCallProposed,
    LengthLimit,
}

/// Provider-neutral request sent by `gantry-app` to an `AgentProviderPort`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRequest {
    pub profile_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub project_id: ProjectId,
    pub run_id: GraphRunId,
    pub node_exec_id: NodeExecutionId,
    pub correlation_id: CorrelationId,
    pub messages: Vec<AgentMessage>,
    pub available_tools: Vec<String>,
    pub output_schema: Option<SimpleSchema>,
    pub max_tokens: u64,
    pub timeout_ms: u64,
}

/// Provider-neutral response returned by an `AgentProviderPort`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResponse {
    pub provider_id: String,
    pub model_id: String,
    pub content: Value,
    pub finish_reason: AgentFinishReason,
    pub usage: AgentUsage,
    pub proposed_tool_calls: Vec<ProposedToolCall>,
    pub correlation_id: CorrelationId,
}

/// Normalized provider errors decoupled from vendor SDKs (§3.9).
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "code", content = "details")]
pub enum NormalizedProviderError {
    #[error("provider authentication failed: {message}")]
    Authentication { message: String },
    #[error("provider configuration invalid: {message}")]
    Configuration { message: String },
    #[error("provider rate limited: {message}")]
    RateLimit { message: String },
    #[error("provider request timed out after {timeout_ms}ms")]
    Timeout { timeout_ms: u64 },
    #[error("provider transient transport failure: {message}")]
    TransientTransport { message: String },
    #[error("invalid provider request: {message}")]
    InvalidRequest { message: String },
    #[error("provider output contract violation: {message}")]
    OutputContractFailure { message: String },
    #[error("provider unavailable: {message}")]
    Unavailable { message: String },
}

impl NormalizedProviderError {
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::RateLimit { .. } | Self::Timeout { .. } | Self::TransientTransport { .. }
        )
    }
}

/// Provider-neutral Agent invocation port. Concrete implementations belong in `gantry-adapters`.
pub trait AgentProviderPort: Send + Sync {
    fn invoke(&self, request: &AgentRequest) -> Result<AgentResponse, NormalizedProviderError>;
}
