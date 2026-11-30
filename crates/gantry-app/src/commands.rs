use gantry_domain::{ApprovalMode, ApprovalRequestId, CorrelationId};
use serde::{Deserialize, Serialize};

/// Actor invoking an Application API operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id")]
pub enum ActorRef {
    CliUser,
    GuiUser,
    SystemRecovery,
}

/// Shared request metadata envelope (cli-gui-contract.md §2.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestContext {
    pub correlation_id: CorrelationId,
    pub actor: ActorRef,
    pub client_id: String,
    pub idempotency_key: Option<String>,
}

impl RequestContext {
    pub fn for_cli(client_id: impl Into<String>) -> Self {
        Self {
            correlation_id: CorrelationId::new(),
            actor: ActorRef::CliUser,
            client_id: client_id.into(),
            idempotency_key: None,
        }
    }

    pub fn for_gui(client_id: impl Into<String>) -> Self {
        Self {
            correlation_id: CorrelationId::new(),
            actor: ActorRef::GuiUser,
            client_id: client_id.into(),
            idempotency_key: None,
        }
    }

    pub fn for_system_recovery(client_id: impl Into<String>) -> Self {
        Self {
            correlation_id: CorrelationId::new(),
            actor: ActorRef::SystemRecovery,
            client_id: client_id.into(),
            idempotency_key: None,
        }
    }
}

/// REV-02: Single canonical command for granting any approval target
/// (HarnessChangeRequest, GraphRun, or GraphNodeExecution).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantApprovalCommand {
    pub approval_id: ApprovalRequestId,
    pub expected_bound_hash: String,
    pub approval_mode: ApprovalMode,
    pub rationale: String,
}

/// REV-02: Single canonical command for denying any approval target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DenyApprovalCommand {
    pub approval_id: ApprovalRequestId,
    pub expected_bound_hash: String,
    pub rationale: String,
}

/// REV-02: Canonical approval command union.
/// Competing names such as `ApproveChangeRequest` / `RejectChangeRequest` are intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", content = "payload")]
pub enum ApprovalCommand {
    GrantApproval(GrantApprovalCommand),
    DenyApproval(DenyApprovalCommand),
}

#[cfg(test)]
mod tests {
    use super::{ApprovalCommand, DenyApprovalCommand, GrantApprovalCommand};
    use gantry_domain::{ApprovalMode, ApprovalRequestId};

    #[test]
    fn approval_command_uses_canonical_rev02_names() {
        let grant = ApprovalCommand::GrantApproval(GrantApprovalCommand {
            approval_id: ApprovalRequestId::parse("apr_001").expect("valid id"),
            expected_bound_hash: "sha256:abc".to_string(),
            approval_mode: ApprovalMode::ExplicitGate,
            rationale: "Verified diff and checks".to_string(),
        });
        let grant_json = serde_json::to_string(&grant).expect("serialize grant");
        assert!(grant_json.contains("\"GrantApproval\""));
        assert!(!grant_json.contains("ApproveChangeRequest"));

        let deny = ApprovalCommand::DenyApproval(DenyApprovalCommand {
            approval_id: ApprovalRequestId::parse("apr_002").expect("valid id"),
            expected_bound_hash: "sha256:def".to_string(),
            rationale: "Protected policy change rejected".to_string(),
        });
        let deny_json = serde_json::to_string(&deny).expect("serialize deny");
        assert!(deny_json.contains("\"DenyApproval\""));
        assert!(!deny_json.contains("RejectChangeRequest"));

        // Competing legacy names must not deserialize as canonical commands.
        let legacy = r#"{"command":"ApproveChangeRequest","payload":{}}"#;
        assert!(serde_json::from_str::<ApprovalCommand>(legacy).is_err());
    }
}
