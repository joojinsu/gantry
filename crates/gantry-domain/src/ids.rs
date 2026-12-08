use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

use crate::error::{DomainError, DomainResult};

fn validate_non_empty_id(kind: &'static str, raw: &str) -> DomainResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidIdentifier {
            kind,
            value: raw.to_string(),
            reason: "identifier must not be empty",
        });
    }
    if trimmed != raw {
        return Err(DomainError::InvalidIdentifier {
            kind,
            value: raw.to_string(),
            reason: "identifier must not have leading or trailing whitespace",
        });
    }
    if raw.len() > 128 {
        return Err(DomainError::InvalidIdentifier {
            kind,
            value: raw.to_string(),
            reason: "identifier exceeds 128 characters",
        });
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(DomainError::InvalidIdentifier {
            kind,
            value: raw.to_string(),
            reason: "identifier contains unsupported characters",
        });
    }
    Ok(raw.to_string())
}

macro_rules! define_typed_id {
    ($name:ident, $prefix:literal, $kind:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new() -> Self {
                Self(format!("{}_{}", $prefix, Uuid::new_v4()))
            }

            pub fn parse(raw: impl AsRef<str>) -> DomainResult<Self> {
                Ok(Self(validate_non_empty_id($kind, raw.as_ref())?))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = DomainError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s)
            }
        }

        impl Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer)?;
                Self::parse(raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

define_typed_id!(ProjectId, "prj", "ProjectId");
define_typed_id!(HarnessSnapshotId, "hsn", "HarnessSnapshotId");
define_typed_id!(HarnessArtifactId, "har", "HarnessArtifactId");
define_typed_id!(ScanId, "scn", "ScanId");
define_typed_id!(ChangeRequestId, "chg", "ChangeRequestId");
define_typed_id!(ChangeItemId, "cit", "ChangeItemId");
define_typed_id!(ValidationReportId, "val", "ValidationReportId");
define_typed_id!(MissionId, "msn", "MissionId");
define_typed_id!(TaskId, "tsk", "TaskId");
define_typed_id!(TaskAttemptId, "att", "TaskAttemptId");
define_typed_id!(EvaluationId, "evl", "EvaluationId");
define_typed_id!(SequentialExecId, "seq", "SequentialExecId");
define_typed_id!(ProcessExecutionId, "prc", "ProcessExecutionId");
define_typed_id!(GitCommitRecordId, "gcm", "GitCommitRecordId");
define_typed_id!(AsyncJobId, "job", "AsyncJobId");
define_typed_id!(GraphDefinitionId, "grp", "GraphDefinitionId");
define_typed_id!(GraphRunId, "run", "GraphRunId");
define_typed_id!(NodeExecutionId, "nex", "NodeExecutionId");
define_typed_id!(CheckpointId, "chk", "CheckpointId");
define_typed_id!(ToolInvocationId, "tin", "ToolInvocationId");
define_typed_id!(ApprovalRequestId, "apr", "ApprovalRequestId");
define_typed_id!(ApprovalDecisionId, "apd", "ApprovalDecisionId");
define_typed_id!(CorrelationId, "cor", "CorrelationId");

/// Monotonic journal sequence identifier stored in `execution_journal.journal_seq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JournalSequence(i64);

impl JournalSequence {
    pub fn new(seq: i64) -> DomainResult<Self> {
        if seq < 1 {
            return Err(DomainError::InvalidIdentifier {
                kind: "JournalSequence",
                value: seq.to_string(),
                reason: "sequence must be >= 1",
            });
        }
        Ok(Self(seq))
    }

    pub fn value(&self) -> i64 {
        self.0
    }
}

/// REV-07: Explicit journal scope distinguishing Graph execution vs Harness change application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JournalScope {
    GraphRun,
    HarnessChange,
}

impl JournalScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GraphRun => "GraphRun",
            Self::HarnessChange => "HarnessChange",
        }
    }
}

impl fmt::Display for JournalScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::{ApprovalRequestId, ChangeRequestId, GraphRunId, JournalSequence, ProjectId};

    #[test]
    fn typed_id_parses_and_serializes() {
        let id = ProjectId::parse("prj_alpha-01").expect("valid id");
        assert_eq!(id.as_str(), "prj_alpha-01");

        let json = serde_json::to_string(&id).expect("serialize");
        assert_eq!(json, "\"prj_alpha-01\"");

        let back: ProjectId = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, id);
    }

    #[test]
    fn typed_id_rejects_empty_and_whitespace() {
        assert!(ProjectId::parse("").is_err());
        assert!(ProjectId::parse("   ").is_err());
        assert!(GraphRunId::parse(" run_1").is_err());
        assert!(ChangeRequestId::parse("chg/bad").is_err());
        assert!(serde_json::from_str::<ApprovalRequestId>("\"\"").is_err());
    }

    #[test]
    fn journal_sequence_must_be_positive() {
        assert!(JournalSequence::new(0).is_err());
        assert!(JournalSequence::new(-5).is_err());
        assert_eq!(JournalSequence::new(1).expect("valid").value(), 1);
    }
}
