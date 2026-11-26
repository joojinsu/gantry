use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gantry_domain::SideEffectClass;
use gantry_graph::{
    SimpleSchema, ToolAvailability, ToolDefinition, ToolError, ToolExecutorPort,
    ToolInvocationRequest, ToolInvocationResponse, ValueType,
};
use serde_json::{json, Value};

/// Deterministic, narrowly scoped built-in & test tool executor (§3.8).
/// Intentionally provides NO unrestricted shell, script, filesystem writer, or network client.
pub struct BuiltinToolExecutor {
    flaky_counters: Mutex<HashMap<String, u32>>,
    workspace_write_count: Arc<AtomicU32>,
    workspace_write_log: Mutex<Vec<String>>,
}

impl Default for BuiltinToolExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl BuiltinToolExecutor {
    pub fn new() -> Self {
        Self {
            flaky_counters: Mutex::new(HashMap::new()),
            workspace_write_count: Arc::new(AtomicU32::new(0)),
            workspace_write_log: Mutex::new(Vec::new()),
        }
    }

    pub fn workspace_write_count(&self) -> u32 {
        self.workspace_write_count.load(Ordering::SeqCst)
    }

    pub fn workspace_write_log(&self) -> Vec<String> {
        self.workspace_write_log
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Canonical safe built-in tool catalog seeded into the Tool Registry on startup.
    pub fn builtin_tool_definitions() -> Vec<ToolDefinition> {
        let mut echo_props = BTreeMap::new();
        echo_props.insert("message".to_string(), ValueType::String);

        let mut echo_out_props = BTreeMap::new();
        echo_out_props.insert("echo".to_string(), ValueType::String);

        let mut write_props = BTreeMap::new();
        write_props.insert("target".to_string(), ValueType::String);
        write_props.insert("content".to_string(), ValueType::String);

        let mut write_out_props = BTreeMap::new();
        write_out_props.insert("written".to_string(), ValueType::Bool);
        write_out_props.insert("write_seq".to_string(), ValueType::Integer);

        let mut flaky_props = BTreeMap::new();
        flaky_props.insert("fail_times".to_string(), ValueType::Integer);

        let mut slow_props = BTreeMap::new();
        slow_props.insert("sleep_ms".to_string(), ValueType::Integer);

        vec![
            ToolDefinition {
                tool_id: "gantry.echo".to_string(),
                version: "1.0.0".to_string(),
                project_id: None,
                display_name: "Echo (Read-Only)".to_string(),
                description: "Deterministic read-only echo tool for graph verification.".to_string(),
                input_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["message".to_string()],
                    properties: echo_props,
                    max_bytes: Some(16_384),
                },
                output_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["echo".to_string()],
                    properties: echo_out_props,
                    max_bytes: Some(16_384),
                },
                capabilities: vec!["read_only".to_string(), "deterministic".to_string()],
                required_permissions: vec![],
                side_effect_class: SideEffectClass::ReadOnly,
                is_idempotent: true,
                timeout_ms: 5_000,
                max_output_bytes: 16_384,
                availability: ToolAvailability::Enabled,
            },
            ToolDefinition {
                tool_id: "gantry.harness.read_summary".to_string(),
                version: "1.0.0".to_string(),
                project_id: None,
                display_name: "Harness Read Summary".to_string(),
                description: "Narrowly scoped read-only summary helper returning project/run metadata.".to_string(),
                input_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec![],
                    properties: BTreeMap::new(),
                    max_bytes: Some(8_192),
                },
                output_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["project_id".to_string(), "summary".to_string()],
                    properties: BTreeMap::new(),
                    max_bytes: Some(16_384),
                },
                capabilities: vec!["harness_read".to_string(), "read_only".to_string()],
                required_permissions: vec!["harness:read".to_string()],
                side_effect_class: SideEffectClass::ReadOnly,
                is_idempotent: true,
                timeout_ms: 5_000,
                max_output_bytes: 16_384,
                availability: ToolAvailability::Enabled,
            },
            ToolDefinition {
                tool_id: "gantry.mock.workspace_write".to_string(),
                version: "1.0.0".to_string(),
                project_id: None,
                display_name: "Mock Workspace Write (Non-Idempotent Test Double)".to_string(),
                description: "In-memory non-idempotent test double for permission gating and crash recovery proof; does not touch real disk files.".to_string(),
                input_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["target".to_string(), "content".to_string()],
                    properties: write_props,
                    max_bytes: Some(16_384),
                },
                output_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["written".to_string(), "write_seq".to_string()],
                    properties: write_out_props,
                    max_bytes: Some(16_384),
                },
                capabilities: vec!["workspace_write_mock".to_string()],
                required_permissions: vec!["workspace:write".to_string()],
                side_effect_class: SideEffectClass::WorkspaceWrite,
                is_idempotent: false,
                timeout_ms: 5_000,
                max_output_bytes: 16_384,
                availability: ToolAvailability::Enabled,
            },
            ToolDefinition {
                tool_id: "gantry.mock.flaky".to_string(),
                version: "1.0.0".to_string(),
                project_id: None,
                display_name: "Mock Flaky Tool (Idempotent Retry Test Double)".to_string(),
                description: "Fails a deterministic number of attempts with a transient error before succeeding.".to_string(),
                input_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["fail_times".to_string()],
                    properties: flaky_props,
                    max_bytes: Some(8_192),
                },
                output_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["attempts".to_string()],
                    properties: BTreeMap::new(),
                    max_bytes: Some(8_192),
                },
                capabilities: vec!["read_only".to_string(), "retry_test".to_string()],
                required_permissions: vec![],
                side_effect_class: SideEffectClass::ReadOnly,
                is_idempotent: true,
                timeout_ms: 5_000,
                max_output_bytes: 8_192,
                availability: ToolAvailability::Enabled,
            },
            ToolDefinition {
                tool_id: "gantry.mock.slow".to_string(),
                version: "1.0.0".to_string(),
                project_id: None,
                display_name: "Mock Slow Tool (Timeout Test Double)".to_string(),
                description: "Sleeps a bounded duration to test per-node timeout enforcement.".to_string(),
                input_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["sleep_ms".to_string()],
                    properties: slow_props,
                    max_bytes: Some(8_192),
                },
                output_schema: SimpleSchema {
                    root_type: ValueType::Object,
                    required_fields: vec!["slept_ms".to_string()],
                    properties: BTreeMap::new(),
                    max_bytes: Some(8_192),
                },
                capabilities: vec!["read_only".to_string(), "timeout_test".to_string()],
                required_permissions: vec![],
                side_effect_class: SideEffectClass::ReadOnly,
                is_idempotent: true,
                timeout_ms: 5_000,
                max_output_bytes: 8_192,
                availability: ToolAvailability::Enabled,
            },
        ]
    }
}

impl ToolExecutorPort for BuiltinToolExecutor {
    fn invoke(&self, request: &ToolInvocationRequest) -> Result<ToolInvocationResponse, ToolError> {
        let started = Instant::now();
        match (request.tool_id.as_str(), request.tool_version.as_str()) {
            ("gantry.echo", "1.0.0") => {
                let msg = request
                    .input
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if request
                    .input
                    .get("bad_output_schema")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    // Deliberate malformed output for output schema validation testing.
                    return Ok(ToolInvocationResponse {
                        output: json!({ "wrong_field": 123 }),
                        exit_code: 0,
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                }
                Ok(ToolInvocationResponse {
                    output: json!({
                        "echo": msg,
                        "length": msg.len(),
                    }),
                    exit_code: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                })
            }
            ("gantry.harness.read_summary", "1.0.0") => Ok(ToolInvocationResponse {
                output: json!({
                    "project_id": request.project_id.as_str(),
                    "run_id": request.run_id.as_str(),
                    "summary": "read-only harness summary",
                }),
                exit_code: 0,
                duration_ms: started.elapsed().as_millis() as u64,
            }),
            ("gantry.mock.workspace_write", "1.0.0") => {
                let target = request
                    .input
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let seq = self.workspace_write_count.fetch_add(1, Ordering::SeqCst) + 1;
                if let Ok(mut log) = self.workspace_write_log.lock() {
                    log.push(format!("{}:{target}", request.run_id));
                }
                Ok(ToolInvocationResponse {
                    output: json!({
                        "written": true,
                        "target": target,
                        "write_seq": seq,
                    }),
                    exit_code: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                })
            }
            ("gantry.mock.flaky", "1.0.0") => {
                let fail_times = request
                    .input
                    .get("fail_times")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let key = if let Some(scope_key) =
                    request.input.get("scope_key").and_then(Value::as_str)
                {
                    format!("scope:{scope_key}")
                } else {
                    format!(
                        "{}:{}",
                        request.run_id,
                        request
                            .input
                            .get("key")
                            .and_then(Value::as_str)
                            .unwrap_or("default")
                    )
                };
                let attempt = {
                    let mut map = self.flaky_counters.lock().expect("flaky mutex");
                    let entry = map.entry(key).or_insert(0);
                    *entry += 1;
                    *entry
                };
                if attempt <= fail_times {
                    return Err(ToolError::Transient {
                        message: format!("simulated transient failure {attempt}/{fail_times}"),
                    });
                }
                Ok(ToolInvocationResponse {
                    output: json!({
                        "attempts": attempt,
                        "status": "recovered",
                    }),
                    exit_code: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                })
            }
            ("gantry.mock.slow", "1.0.0") => {
                let sleep_ms = request
                    .input
                    .get("sleep_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(10)
                    .min(2_000);
                if sleep_ms > request.timeout_ms {
                    thread::sleep(Duration::from_millis(request.timeout_ms.min(200)));
                    return Err(ToolError::Timeout {
                        timeout_ms: request.timeout_ms,
                    });
                }
                thread::sleep(Duration::from_millis(sleep_ms));
                Ok(ToolInvocationResponse {
                    output: json!({ "slept_ms": sleep_ms }),
                    exit_code: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                })
            }
            (id, ver) => Err(ToolError::NotRegistered {
                tool_id: id.to_string(),
                version: ver.to_string(),
            }),
        }
    }
}
