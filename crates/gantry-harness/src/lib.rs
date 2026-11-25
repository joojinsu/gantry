//! Project Harness foundational contracts (Mission 01 scope).
//! Full Harness loading, Diff, Validation, and Atomic Apply belong to Mission 02+.

use gantry_domain::{ApprovalMode, ChangeOrigin, ChangeRequestId, ChangeRequestStatus, ProjectId};
use serde::{Deserialize, Serialize};

/// Canonical configuration format baseline ratified by OD-003.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HarnessConfigFormat {
    /// Harness Manifest, Policy, and Validator configuration.
    Toml,
    /// Skills and Reference Documents (Markdown + YAML Frontmatter).
    MarkdownWithYamlFrontmatter,
}

/// Foundational metadata descriptor for a Harness Change Request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequestDescriptor {
    pub change_id: ChangeRequestId,
    pub project_id: ProjectId,
    pub origin: ChangeOrigin,
    pub approval_mode: ApprovalMode,
    pub status: ChangeRequestStatus,
}

impl ChangeRequestDescriptor {
    pub fn new_requested(
        project_id: ProjectId,
        origin: ChangeOrigin,
        approval_mode: ApprovalMode,
    ) -> Self {
        Self {
            change_id: ChangeRequestId::new(),
            project_id,
            origin,
            approval_mode,
            status: ChangeRequestStatus::Requested,
        }
    }
}
