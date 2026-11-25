import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type {
  ApplyStatusSummary,
  ApprovalMode,
  ApprovalRequestRecord,
  AuditEventRecord,
  ChangeOperationKind,
  ChangeOrigin,
  ChangePlanDiff,
  ChangeRequestDetail,
  ChangeRequestSummary,
  HarnessArtifactDetail,
  HarnessArtifactSummary,
  HarnessOverview,
  HarnessScanResult,
  HarnessValidationResult,
  PlanOrigin,
  PlatformInfo,
  ProjectRecord,
  RecoveryInspection,
  StorageStatus,
} from './types';

export interface GantryApiClient {
  getPlatformInfo(): Promise<PlatformInfo>;
  getStorageStatus(): Promise<StorageStatus>;
  listProjects(): Promise<ProjectRecord[]>;
  registerProject(req: {
    name: string;
    root_path: string;
    adapter_profile: string;
    description: string;
  }): Promise<ProjectRecord>;
  updateProjectMetadata(req: {
    project_id: string;
    name?: string;
    adapter_profile?: string;
    description?: string;
  }): Promise<ProjectRecord>;
  archiveProject(projectId: string): Promise<ProjectRecord>;
  reactivateProject(projectId: string): Promise<ProjectRecord>;
  scanProjectHarness(projectId: string): Promise<HarnessScanResult>;
  getHarnessOverview(projectId: string): Promise<HarnessOverview>;
  listHarnessArtifacts(projectId: string): Promise<HarnessArtifactSummary[]>;
  getHarnessArtifact(projectId: string, relativePath: string): Promise<HarnessArtifactDetail>;
  validateHarness(projectId: string): Promise<HarnessValidationResult>;
  listHarnessChangeRequests(projectId?: string): Promise<ChangeRequestSummary[]>;
  getHarnessChangeRequest(changeId: string): Promise<ChangeRequestDetail>;
  createHarnessChangeRequest(req: {
    project_id: string;
    prompt_or_summary: string;
    origin: ChangeOrigin;
  }): Promise<ChangeRequestSummary>;
  setChangePlan(req: {
    change_id: string;
    plan_origin: PlanOrigin;
    operations: Array<{
      relative_path: string;
      operation: ChangeOperationKind;
      proposed_content: string | null;
      rationale: string;
    }>;
  }): Promise<ChangeRequestDetail>;
  getChangePlanDiff(changeId: string): Promise<ChangePlanDiff>;
  validateHarnessChangeRequest(changeId: string): Promise<HarnessValidationResult>;
  grantApproval(cmd: {
    approval_id: string;
    expected_bound_hash: string;
    approval_mode: ApprovalMode;
    rationale: string;
  }): Promise<ApprovalRequestRecord>;
  denyApproval(cmd: {
    approval_id: string;
    expected_bound_hash: string;
    rationale: string;
  }): Promise<ApprovalRequestRecord>;
  applyApprovedHarnessChange(changeId: string): Promise<ApplyStatusSummary>;
  createRollbackChangeRequest(req: {
    source_change_id: string;
    rationale: string;
  }): Promise<ChangeRequestDetail>;
  inspectHarnessRecovery(projectId?: string): Promise<RecoveryInspection>;
  recoverHarnessChange(changeId: string): Promise<ApplyStatusSummary>;
  listAuditEvents(projectId?: string, limit?: number): Promise<AuditEventRecord[]>;
  subscribeEvents(onEvent: (eventType: string) => void): Promise<() => void>;
}

/** Thin Tauri IPC adapter — zero direct SQLite or filesystem access in React. */
export const tauriApiClient: GantryApiClient = {
  getPlatformInfo: () => invoke<PlatformInfo>('get_platform_info'),
  getStorageStatus: () => invoke<StorageStatus>('get_storage_status'),
  listProjects: () => invoke<ProjectRecord[]>('list_projects'),
  registerProject: (request) => invoke<ProjectRecord>('register_project', { request }),
  updateProjectMetadata: (request) =>
    invoke<ProjectRecord>('update_project_metadata', { request }),
  archiveProject: (projectId) => invoke<ProjectRecord>('archive_project', { projectId }),
  reactivateProject: (projectId) => invoke<ProjectRecord>('reactivate_project', { projectId }),
  scanProjectHarness: (projectId) =>
    invoke<HarnessScanResult>('scan_project_harness', { projectId }),
  getHarnessOverview: (projectId) =>
    invoke<HarnessOverview>('get_harness_overview', { projectId }),
  listHarnessArtifacts: (projectId) =>
    invoke<HarnessArtifactSummary[]>('list_harness_artifacts', { projectId }),
  getHarnessArtifact: (projectId, relativePath) =>
    invoke<HarnessArtifactDetail>('get_harness_artifact', { projectId, relativePath }),
  validateHarness: (projectId) => invoke<HarnessValidationResult>('validate_harness', { projectId }),
  listHarnessChangeRequests: (projectId) =>
    invoke<ChangeRequestSummary[]>('list_harness_change_requests', { projectId: projectId ?? null }),
  getHarnessChangeRequest: (changeId) =>
    invoke<ChangeRequestDetail>('get_harness_change_request', { changeId }),
  createHarnessChangeRequest: (request) =>
    invoke<ChangeRequestSummary>('create_harness_change_request', { request }),
  setChangePlan: (request) => invoke<ChangeRequestDetail>('set_change_plan', { request }),
  getChangePlanDiff: (changeId) => invoke<ChangePlanDiff>('get_change_plan_diff', { changeId }),
  validateHarnessChangeRequest: (changeId) =>
    invoke<HarnessValidationResult>('validate_harness_change_request', { changeId }),
  grantApproval: (command) => invoke<ApprovalRequestRecord>('grant_approval', { command }),
  denyApproval: (command) => invoke<ApprovalRequestRecord>('deny_approval', { command }),
  applyApprovedHarnessChange: (changeId) =>
    invoke<ApplyStatusSummary>('apply_approved_harness_change', { changeId }),
  createRollbackChangeRequest: (request) =>
    invoke<ChangeRequestDetail>('create_rollback_change_request', { request }),
  inspectHarnessRecovery: (projectId) =>
    invoke<RecoveryInspection>('inspect_harness_recovery', { projectId: projectId ?? null }),
  recoverHarnessChange: (changeId) =>
    invoke<ApplyStatusSummary>('recover_harness_change', { changeId }),
  listAuditEvents: (projectId, limit) =>
    invoke<AuditEventRecord[]>('list_audit_events', {
      projectId: projectId ?? null,
      limit: limit ?? 100,
    }),
  subscribeEvents: async (onEvent) => {
    try {
      const unlisten = await listen<{ event_type: string }>('gantry://event', (ev) => {
        onEvent(ev.payload.event_type);
      });
      return unlisten;
    } catch {
      return () => {};
    }
  },
};

export function formatBackendError(err: unknown): string {
  if (typeof err === 'string') return err;
  if (err instanceof Error) return err.message;
  if (err && typeof err === 'object') {
    const obj = err as { code?: string; details?: { message?: string } };
    if (obj.code && obj.details?.message) {
      return `[${obj.code}] ${obj.details.message}`;
    }
    return JSON.stringify(err);
  }
  return String(err);
}
