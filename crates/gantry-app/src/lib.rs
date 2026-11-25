pub mod commands;
pub mod dto;
pub mod error;
pub mod ports;
pub mod service;

pub use commands::{
    ActorRef, ApprovalCommand, DenyApprovalCommand, GrantApprovalCommand, RequestContext,
};
pub use dto::{
    ApplyStatusSummary, ApprovalDecisionRecord, ApprovalRequestRecord, ArtifactCounts,
    AuditEventRecord, ChangeItemRecord, ChangePlanDiff, ChangePlanOperationInput,
    ChangeRequestDetail, ChangeRequestSummary, CreateChangeRequestInput,
    CreateRollbackRequestInput, FileDiffEntry, HarnessArtifactDetail, HarnessArtifactSummary,
    HarnessOverview, HarnessScanResult, HarnessSnapshotSummary, HarnessValidationResult,
    JournalEntryRecord, ProjectRecord, RecoveryCandidate, RecoveryInspection,
    RegisterProjectRequest, SetChangePlanInput, UpdateProjectMetadataRequest,
};
pub use error::{AppError, AppResult};
pub use gantry_graph::{GraphNodeType, GraphRunDescriptor, GraphSerializationFormat};
pub use gantry_harness::{
    ChangePlannerInput, ChangePlannerPort, ChangeRequestDescriptor, HarnessConfigFormat,
    PlannedFileOp, PlannedProposal,
};
pub use gantry_loop::MissionDescriptor;
pub use ports::{
    AppliedMigrationInfo, ApplyFaultHook, ApplyFaultPoint, CanonicalProjectRoot, CommitScanPayload,
    FsApplyOperation, FsRollbackOperation, FsRollbackOutcome, HarnessFsPort, NewApprovalRequestRow,
    NewAuditEventRow, NewChangeRequestRow, NewChangeValidationRow, NewEventStreamRow,
    NewProjectRow, NoopFaultHook, PlatformInfo, ReplacePlanPayload, StoragePort, StorageStatus,
};
pub use service::{PlatformApi, PlatformApp, CANONICAL_TABLE_COUNT};
