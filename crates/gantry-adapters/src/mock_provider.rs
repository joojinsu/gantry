use gantry_graph::{
    AgentFinishReason, AgentProviderPort, AgentProviderProfile, AgentRequest, AgentResponse,
    AgentUsage, NormalizedProviderError, ProposedToolCall, ProviderAvailability,
    ProviderCapabilities, ProviderKind,
};
use serde_json::json;

/// Deterministic, offline mock implementation of `AgentProviderPort` (§3.9).
/// Makes ZERO external network calls and uses ZERO live vendor credentials or SDKs.
#[derive(Debug, Default, Clone)]
pub struct MockAgentProvider;

impl MockAgentProvider {
    pub fn new() -> Self {
        Self
    }

    /// Default provider profiles seeded into the catalog (offline mock + disabled example templates).
    pub fn default_provider_profiles() -> Vec<AgentProviderProfile> {
        vec![
            AgentProviderProfile {
                profile_id: "mock-default".to_string(),
                project_id: None,
                provider_id: "gantry-mock-provider".to_string(),
                provider_kind: ProviderKind::Mock,
                provider_version: "1.0.0".to_string(),
                model_id: "mock-deterministic-v1".to_string(),
                display_name: "Gantry Deterministic Mock Model".to_string(),
                secret_ref: None,
                capabilities: ProviderCapabilities {
                    supports_streaming: false,
                    supports_structured_output: true,
                    supports_tool_calling: true,
                    supports_multimodal: false,
                    max_context_tokens: 128_000,
                    max_output_tokens: 8_192,
                    rate_limit_rpm: None,
                },
                availability: ProviderAvailability::Enabled,
            },
            AgentProviderProfile {
                profile_id: "mock-no-tools".to_string(),
                project_id: None,
                provider_id: "gantry-mock-provider".to_string(),
                provider_kind: ProviderKind::Mock,
                provider_version: "1.0.0".to_string(),
                model_id: "mock-text-only-v1".to_string(),
                display_name: "Gantry Mock Model (No Tool Calling)".to_string(),
                secret_ref: Some("keychain://gantry/mock_reference_only".to_string()),
                capabilities: ProviderCapabilities {
                    supports_streaming: false,
                    supports_structured_output: true,
                    supports_tool_calling: false,
                    supports_multimodal: false,
                    max_context_tokens: 32_000,
                    max_output_tokens: 4_096,
                    rate_limit_rpm: Some(30),
                },
                availability: ProviderAvailability::Enabled,
            },
        ]
    }
}

impl AgentProviderPort for MockAgentProvider {
    fn invoke(&self, request: &AgentRequest) -> Result<AgentResponse, NormalizedProviderError> {
        if request.provider_id != "gantry-mock-provider" {
            return Err(NormalizedProviderError::Unavailable {
                message: format!(
                    "live vendor provider '{}' is not enabled in Mission 03 offline runtime",
                    request.provider_id
                ),
            });
        }

        let prompt = request
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        // Deterministic error simulation directives for conformance & error-normalization tests.
        if prompt.contains("[MOCK_ERROR:AUTH]") {
            return Err(NormalizedProviderError::Authentication {
                message: "simulated authentication failure".to_string(),
            });
        }
        if prompt.contains("[MOCK_ERROR:RATE_LIMIT]") {
            return Err(NormalizedProviderError::RateLimit {
                message: "simulated rate limit exceeded".to_string(),
            });
        }
        if prompt.contains("[MOCK_ERROR:TIMEOUT]") {
            return Err(NormalizedProviderError::Timeout {
                timeout_ms: request.timeout_ms,
            });
        }
        if prompt.contains("[MOCK_ERROR:TRANSPORT]") {
            return Err(NormalizedProviderError::TransientTransport {
                message: "simulated transient transport drop".to_string(),
            });
        }
        if prompt.contains("[MOCK_ERROR:INVALID_OUTPUT]") {
            return Ok(AgentResponse {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
                content: json!("unstructured_raw_string"),
                finish_reason: AgentFinishReason::Stop,
                usage: AgentUsage {
                    prompt_tokens: 20,
                    completion_tokens: 10,
                    total_tokens: 30,
                },
                proposed_tool_calls: Vec::new(),
                correlation_id: request.correlation_id.clone(),
            });
        }

        // Token budget test directive: `[MOCK_TOKENS:<N>]`
        let simulated_completion_tokens =
            extract_directive_u64(&prompt, "[MOCK_TOKENS:").unwrap_or(32);
        let prompt_tokens = ((prompt.len() / 4) as u64).max(16);
        let total_tokens = prompt_tokens.saturating_add(simulated_completion_tokens);

        // Tool call proposal directive: `[MOCK_PROPOSE_TOOL:<tool_id>@<version>]`
        let mut proposed_tool_calls = Vec::new();
        let mut finish_reason = AgentFinishReason::Stop;
        if let Some(spec) = extract_directive_str(&prompt, "[MOCK_PROPOSE_TOOL:") {
            let (tool_id, tool_version) = spec.split_once('@').unwrap_or((spec.as_str(), "1.0.0"));
            let args = if tool_id == "gantry.mock.workspace_write" {
                json!({ "target": "notes.txt", "content": "proposed-by-agent" })
            } else {
                json!({ "message": "proposed-by-agent" })
            };
            proposed_tool_calls.push(ProposedToolCall {
                call_id: format!("call_{}", request.node_exec_id),
                tool_id: tool_id.to_string(),
                tool_version: tool_version.to_string(),
                arguments: args,
            });
            finish_reason = AgentFinishReason::ToolCallProposed;
        }

        let summary = format!("mock_ok:{}", prompt.lines().next().unwrap_or("empty"));
        Ok(AgentResponse {
            provider_id: request.provider_id.clone(),
            model_id: request.model_id.clone(),
            content: json!({
                "summary": summary,
                "status": "ok",
                "model": request.model_id,
            }),
            finish_reason,
            usage: AgentUsage {
                prompt_tokens,
                completion_tokens: simulated_completion_tokens,
                total_tokens,
            },
            proposed_tool_calls,
            correlation_id: request.correlation_id.clone(),
        })
    }
}

fn extract_directive_str(prompt: &str, prefix: &str) -> Option<String> {
    let start = prompt.find(prefix)? + prefix.len();
    let end = prompt[start..].find(']')? + start;
    Some(prompt[start..end].trim().to_string())
}

fn extract_directive_u64(prompt: &str, prefix: &str) -> Option<u64> {
    extract_directive_str(prompt, prefix)?.parse::<u64>().ok()
}
