use gantry_domain::{CorrelationId, GraphRunId, NodeExecutionId, ProjectId, SideEffectClass};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::schema::SimpleSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolAvailability {
    Enabled,
    Disabled,
    Deprecated,
}

impl ToolAvailability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
            Self::Deprecated => "Deprecated",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "Enabled" => Some(Self::Enabled),
            "Disabled" => Some(Self::Disabled),
            "Deprecated" => Some(Self::Deprecated),
            _ => None,
        }
    }
}

/// Typed Tool definition registered in the Tool Registry (§3.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub tool_id: String,
    pub version: String,
    pub project_id: Option<ProjectId>,
    pub display_name: String,
    pub description: String,
    pub input_schema: SimpleSchema,
    pub output_schema: SimpleSchema,
    pub capabilities: Vec<String>,
    pub required_permissions: Vec<String>,
    pub side_effect_class: SideEffectClass,
    pub is_idempotent: bool,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub availability: ToolAvailability,
}

impl ToolDefinition {
    pub fn pinned_ref(&self) -> String {
        format!("{}@{}", self.tool_id, self.version)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocationRequest {
    pub tool_id: String,
    pub tool_version: String,
    pub project_id: ProjectId,
    pub run_id: GraphRunId,
    pub node_exec_id: NodeExecutionId,
    pub correlation_id: CorrelationId,
    pub idempotency_key: Option<String>,
    pub granted_permissions: Vec<String>,
    pub timeout_ms: u64,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocationResponse {
    pub output: Value,
    pub exit_code: i32,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "code", content = "details")]
pub enum ToolError {
    #[error("tool not registered: {tool_id}@{version}")]
    NotRegistered { tool_id: String, version: String },

    #[error("tool execution timed out after {timeout_ms}ms")]
    Timeout { timeout_ms: u64 },

    #[error("transient tool failure: {message}")]
    Transient { message: String },

    #[error("permanent tool failure: {message}")]
    ExecutionFailed { message: String },
}

impl ToolError {
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Transient { .. } | Self::Timeout { .. })
    }
}

/// Execution boundary port for tools; concrete implementations live in `gantry-adapters`.
pub trait ToolExecutorPort: Send + Sync {
    fn invoke(&self, request: &ToolInvocationRequest) -> Result<ToolInvocationResponse, ToolError>;
}

/// Validates a JSON value against a `SimpleSchema` deterministically.
pub fn validate_value_against_schema(
    value: &Value,
    schema: &SimpleSchema,
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if !schema.root_type.matches_value(value) {
        errors.push(format!(
            "expected root value type {:?}, got {}",
            schema.root_type,
            json_kind(value)
        ));
    }

    if let Some(max_bytes) = schema.max_bytes {
        let serialized_len = value.to_string().len();
        if serialized_len > max_bytes {
            errors.push(format!(
                "payload size {serialized_len} exceeds schema limit {max_bytes} bytes"
            ));
        }
    }

    if let Value::Object(obj) = value {
        for req in &schema.required_fields {
            if !obj.contains_key(req) || obj.get(req).is_some_and(Value::is_null) {
                errors.push(format!("missing required field '{req}'"));
            }
        }
        for (prop, expected_ty) in &schema.properties {
            if let Some(prop_val) = obj.get(prop) {
                if !expected_ty.matches_value(prop_val) {
                    errors.push(format!(
                        "field '{prop}' expected type {:?}, got {}",
                        expected_ty,
                        json_kind(prop_val)
                    ));
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "Null",
        Value::Bool(_) => "Bool",
        Value::Number(_) => "Number",
        Value::String(_) => "String",
        Value::Array(_) => "Array",
        Value::Object(_) => "Object",
    }
}

const SENSITIVE_KEY_FRAGMENTS: &[&str] = &[
    "secret",
    "token",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "credential",
    "authorization",
    "private_key",
];

/// Recursively redacts sensitive fields before persisting invocation arguments or diagnostics.
pub fn redact_sensitive_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if SENSITIVE_KEY_FRAGMENTS
                    .iter()
                    .any(|frag| lower.contains(frag))
                {
                    out.insert(k.clone(), Value::String("[REDACTED]".to_string()));
                } else {
                    out.insert(k.clone(), redact_sensitive_json(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_sensitive_json).collect()),
        Value::String(s) => Value::String(redact_inline_secret_patterns(s)),
        other => other.clone(),
    }
}

/// Redacts common bearer/key patterns from free-form strings/error messages.
pub fn redact_inline_secret_patterns(raw: &str) -> String {
    let mut out = raw.to_string();
    for prefix in ["Bearer ", "sk-", "ghp_", "AIza"] {
        while let Some(idx) = out.find(prefix) {
            let value_start = idx + prefix.len();
            let end = out[value_start..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}'))
                .map(|rel| value_start + rel)
                .unwrap_or(out.len());
            out.replace_range(idx..end, "[REDACTED]");
        }
    }
    out
}
