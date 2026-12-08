import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type {
  ApplyStatusSummary,
  ApprovalMode,
  ApprovalRequestRecord,
  AsyncJobOutputView,
  AsyncJobRecord,
  AuditEventRecord,
  ChangeOperationKind,
  ChangeOrigin,
  ChangePlanDiff,
  ChangeRequestDetail,
  ChangeRequestSummary,
  EngineStatusSnapshot,
  EventPollResult,
  GitCommitRecord,
  GitDiffReport,
  GitRepoInfo,
  GitStatusReport,
  GraphDefinitionDetail,
  GraphDefinitionSummary,
  GraphRecoveryInspection,
  GraphRunDetail,
  GraphRunSummary,
  GraphValidationResult,
  HarnessArtifactDetail,
  HarnessArtifactSummary,
  HarnessOnboardingReport,
  HarnessOverview,
  HarnessScanResult,
  HarnessSnapshotSummary,
  HarnessValidationResult,
  LoopEvaluationRecord,
  LoopStatusSummary,
  MissionDetail,
  MissionExecutionPolicy,
  MissionPlanValidationResult,
  MissionRecoveryInspection,
  MissionSummary,
  PlanOrigin,
  PlatformInfo,
  ProcessExecutionRecord,
  ProjectExecutionConfig,
  ProjectRecord,
  ProviderProfileRecord,
  ProviderValidationResult,
  RecoveryInspection,
  RetrySafetyInspection,
  SequentialTaskRunRecord,
  SourceApprovalRecord,
  StorageStatus,
  TaskAttemptRecord,
  TaskRecord,
  ToolAvailability,
  ToolRecord,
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
  getHarnessSnapshot?(snapshotId: string): Promise<HarnessSnapshotSummary>;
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
  // Mission 03: Graph Studio, Runtime, Tool Registry, Provider Profiles & Cursor Events
  listGraphDefinitions?(projectId: string): Promise<GraphDefinitionSummary[]>;
  getGraphDefinition?(projectId: string, relativePath: string): Promise<GraphDefinitionDetail>;
  validateGraphDefinition?(req: {
    project_id: string;
    relative_path?: string | null;
    raw_json?: string | null;
    enforce_catalog?: boolean;
  }): Promise<GraphValidationResult>;
  startGraphRun?(req: {
    project_id: string;
    task_id?: string | null;
    relative_path?: string | null;
    raw_json?: string | null;
    inputs: Record<string, unknown>;
    granted_permissions: string[];
  }): Promise<GraphRunDetail>;
  listGraphRuns?(projectId?: string): Promise<GraphRunSummary[]>;
  getGraphRun?(runId: string): Promise<GraphRunDetail>;
  cancelGraphRun?(runId: string): Promise<GraphRunDetail>;
  resumeGraphRun?(req: {
    run_id: string;
    granted_permissions: string[];
    intervention_resolution?: string | null;
  }): Promise<GraphRunDetail>;
  inspectGraphRecovery?(projectId?: string): Promise<GraphRecoveryInspection>;
  recoverGraphRun?(runId: string, grantedPermissions?: string[]): Promise<GraphRunDetail>;
  listTools?(projectId?: string): Promise<ToolRecord[]>;
  setToolAvailability?(req: {
    tool_id: string;
    version: string;
    project_id?: string | null;
    availability: ToolAvailability;
    rationale: string;
  }): Promise<ToolRecord>;
  listProviderProfiles?(projectId?: string): Promise<ProviderProfileRecord[]>;
  validateProviderProfile?(
    profileId: string,
    projectId?: string,
  ): Promise<ProviderValidationResult>;
  pollEvents?(projectId?: string, afterSeq?: number, limit?: number): Promise<EventPollResult>;
  // Mission 04: Engineering Loop, Mission & Task Orchestration
  createMission?(req: {
    project_id: string;
    snapshot_id?: string | null;
    title: string;
    goal: string;
    retry_budget?: number;
    default_validator_id?: string;
    plan_origin?: PlanOrigin;
    execution_policy?: MissionExecutionPolicy;
  }): Promise<MissionSummary>;
  listMissions?(projectId?: string): Promise<MissionSummary[]>;
  getMission?(missionId: string): Promise<MissionDetail>;
  validateMissionPlan?(missionId: string): Promise<MissionPlanValidationResult>;
  startMission?(missionId: string): Promise<MissionDetail>;
  advanceMission?(req: { mission_id: string; max_steps?: number | null }): Promise<MissionDetail>;
  pauseMission?(missionId: string): Promise<MissionSummary>;
  resumeMission?(missionId: string): Promise<MissionDetail>;
  cancelMission?(missionId: string): Promise<MissionDetail>;
  inspectMissionRecovery?(projectId?: string): Promise<MissionRecoveryInspection>;
  recoverMission?(missionId: string): Promise<MissionDetail>;
  createTask?(req: {
    mission_id: string;
    seq_no?: number | null;
    title: string;
    acceptance_criteria?: string;
    max_attempts?: number;
    validator_id?: string | null;
    validation_payload?: Record<string, unknown>;
    graph_relative_path?: string | null;
    graph_inputs?: Record<string, unknown>;
    granted_permissions?: string[];
  }): Promise<TaskRecord>;
  listTasks?(missionId: string): Promise<TaskRecord[]>;
  bindTaskGraph?(req: {
    task_id: string;
    expected_version: number;
    relative_path?: string | null;
    raw_json?: string | null;
    inputs?: Record<string, unknown>;
    granted_permissions?: string[];
    validator_id?: string | null;
  }): Promise<TaskRecord>;
  reorderTasks?(req: {
    mission_id: string;
    expected_mission_version: number;
    ordered_task_ids: string[];
  }): Promise<TaskRecord[]>;
  listTaskAttempts?(taskId: string): Promise<TaskAttemptRecord[]>;
  requestTaskRetry?(req: { task_id: string; rationale: string }): Promise<MissionDetail>;
  getLoopStatus?(missionId: string): Promise<LoopStatusSummary>;
  listLoopEvaluations?(missionId: string): Promise<LoopEvaluationRecord[]>;
  inspectRetrySafety?(taskId: string): Promise<RetrySafetyInspection>;
  // Personal MVP: Onboarding, Config, Source Approvals, Sequential Runs, Processes, Git, Async Jobs, Engine
  onboardProjectHarness?(projectId: string): Promise<HarnessOnboardingReport>;
  selectActiveProject?(projectId: string): Promise<ProjectExecutionConfig>;
  getActiveProject?(): Promise<ProjectRecord | null>;
  getProjectExecutionConfig?(projectId: string): Promise<ProjectExecutionConfig>;
  updateProjectExecutionConfig?(req: {
    project_id: string;
    agent_executable?: string | null;
    agent_args?: string[] | null;
    agent_timeout_secs?: number | null;
    test_executable?: string | null;
    test_args?: string[] | null;
    test_timeout_secs?: number | null;
    allow_self_approval?: boolean | null;
  }): Promise<ProjectExecutionConfig>;
  listSourceApprovals?(projectId?: string, missionId?: string): Promise<SourceApprovalRecord[]>;
  approveSourceOperation?(req: {
    approval_id: string;
    expected_digest: string;
    rationale: string;
  }): Promise<SourceApprovalRecord>;
  denySourceOperation?(req: {
    approval_id: string;
    rationale: string;
  }): Promise<SourceApprovalRecord>;
  listSequentialTaskRuns?(
    missionId?: string,
    taskId?: string,
  ): Promise<SequentialTaskRunRecord[]>;
  listProcessExecutions?(
    projectId?: string,
    missionId?: string,
    taskId?: string,
  ): Promise<ProcessExecutionRecord[]>;
  gitInspectRepo?(projectId: string): Promise<GitRepoInfo>;
  gitStatus?(projectId: string): Promise<GitStatusReport>;
  gitDiff?(projectId: string, staged?: boolean, files?: string[]): Promise<GitDiffReport>;
  gitStageFiles?(req: {
    project_id: string;
    files: string[];
  }): Promise<[GitStatusReport, GitDiffReport]>;
  requestGitCommitApproval?(req: {
    project_id: string;
    mission_id?: string | null;
    task_id?: string | null;
    exec_id?: string | null;
    selected_files: string[];
    commit_message: string;
  }): Promise<SourceApprovalRecord>;
  executeApprovedGitCommit?(req: {
    project_id: string;
    approval_id: string;
    commit_message: string;
  }): Promise<GitCommitRecord>;
  listGitCommits?(projectId: string): Promise<GitCommitRecord[]>;
  listAsyncJobs?(missionId?: string): Promise<AsyncJobRecord[]>;
  readAsyncJobOutput?(jobId: string): Promise<AsyncJobOutputView>;
  cancelAsyncJob?(jobId: string): Promise<AsyncJobRecord>;
  engineStatus?(): Promise<EngineStatusSnapshot | null>;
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
  getHarnessSnapshot: (snapshotId) =>
    invoke<HarnessSnapshotSummary>('get_harness_snapshot', { snapshotId }),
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
  listGraphDefinitions: (projectId) =>
    invoke<GraphDefinitionSummary[]>('list_graph_definitions', { projectId }),
  getGraphDefinition: (projectId, relativePath) =>
    invoke<GraphDefinitionDetail>('get_graph_definition', { projectId, relativePath }),
  validateGraphDefinition: (request) =>
    invoke<GraphValidationResult>('validate_graph_definition', { request }),
  startGraphRun: (request) => invoke<GraphRunDetail>('start_graph_run', { request }),
  listGraphRuns: (projectId) =>
    invoke<GraphRunSummary[]>('list_graph_runs', { projectId: projectId ?? null }),
  getGraphRun: (runId) => invoke<GraphRunDetail>('get_graph_run', { runId }),
  cancelGraphRun: (runId) => invoke<GraphRunDetail>('cancel_graph_run', { runId }),
  resumeGraphRun: (request) => invoke<GraphRunDetail>('resume_graph_run', { request }),
  inspectGraphRecovery: (projectId) =>
    invoke<GraphRecoveryInspection>('inspect_graph_recovery', { projectId: projectId ?? null }),
  recoverGraphRun: (runId, grantedPermissions) =>
    invoke<GraphRunDetail>('recover_graph_run', {
      runId,
      grantedPermissions: grantedPermissions ?? [],
    }),
  listTools: (projectId) =>
    invoke<ToolRecord[]>('list_tools', { projectId: projectId ?? null }),
  setToolAvailability: (request) =>
    invoke<ToolRecord>('set_tool_availability', { request }),
  listProviderProfiles: (projectId) =>
    invoke<ProviderProfileRecord[]>('list_provider_profiles', { projectId: projectId ?? null }),
  validateProviderProfile: (profileId, projectId) =>
    invoke<ProviderValidationResult>('validate_provider_profile', {
      profileId,
      projectId: projectId ?? null,
    }),
  pollEvents: (projectId, afterSeq, limit) =>
    invoke<EventPollResult>('poll_events', {
      projectId: projectId ?? null,
      afterSeq: afterSeq ?? 0,
      limit: limit ?? 100,
    }),
  createMission: (request) => invoke<MissionSummary>('create_mission', { request }),
  listMissions: (projectId) =>
    invoke<MissionSummary[]>('list_missions', { projectId: projectId ?? null }),
  getMission: (missionId) => invoke<MissionDetail>('get_mission', { missionId }),
  validateMissionPlan: (missionId) =>
    invoke<MissionPlanValidationResult>('validate_mission_plan', { missionId }),
  startMission: (missionId) => invoke<MissionDetail>('start_mission', { missionId }),
  advanceMission: (request) => invoke<MissionDetail>('advance_mission', { request }),
  pauseMission: (missionId) => invoke<MissionSummary>('pause_mission', { missionId }),
  resumeMission: (missionId) => invoke<MissionDetail>('resume_mission', { missionId }),
  cancelMission: (missionId) => invoke<MissionDetail>('cancel_mission', { missionId }),
  inspectMissionRecovery: (projectId) =>
    invoke<MissionRecoveryInspection>('inspect_mission_recovery', {
      projectId: projectId ?? null,
    }),
  recoverMission: (missionId) => invoke<MissionDetail>('recover_mission', { missionId }),
  createTask: (request) => invoke<TaskRecord>('create_task', { request }),
  listTasks: (missionId) => invoke<TaskRecord[]>('list_tasks', { missionId }),
  bindTaskGraph: (request) => invoke<TaskRecord>('bind_task_graph', { request }),
  reorderTasks: (request) => invoke<TaskRecord[]>('reorder_tasks', { request }),
  listTaskAttempts: (taskId) => invoke<TaskAttemptRecord[]>('list_task_attempts', { taskId }),
  requestTaskRetry: (request) => invoke<MissionDetail>('request_task_retry', { request }),
  getLoopStatus: (missionId) => invoke<LoopStatusSummary>('get_loop_status', { missionId }),
  listLoopEvaluations: (missionId) =>
    invoke<LoopEvaluationRecord[]>('list_loop_evaluations', { missionId }),
  inspectRetrySafety: (taskId) => invoke<RetrySafetyInspection>('inspect_retry_safety', { taskId }),
  onboardProjectHarness: (projectId) =>
    invoke<HarnessOnboardingReport>('onboard_project_harness', { projectId }),
  selectActiveProject: (projectId) =>
    invoke<ProjectExecutionConfig>('select_active_project', { projectId }),
  getActiveProject: () => invoke<ProjectRecord | null>('get_active_project'),
  getProjectExecutionConfig: (projectId) =>
    invoke<ProjectExecutionConfig>('get_project_execution_config', { projectId }),
  updateProjectExecutionConfig: (request) =>
    invoke<ProjectExecutionConfig>('update_project_execution_config', { request }),
  listSourceApprovals: (projectId, missionId) =>
    invoke<SourceApprovalRecord[]>('list_source_approvals', {
      projectId: projectId ?? null,
      missionId: missionId ?? null,
    }),
  approveSourceOperation: (request) =>
    invoke<SourceApprovalRecord>('approve_source_operation', { request }),
  denySourceOperation: (request) =>
    invoke<SourceApprovalRecord>('deny_source_operation', { request }),
  listSequentialTaskRuns: (missionId, taskId) =>
    invoke<SequentialTaskRunRecord[]>('list_sequential_task_runs', {
      missionId: missionId ?? null,
      taskId: taskId ?? null,
    }),
  listProcessExecutions: (projectId, missionId, taskId) =>
    invoke<ProcessExecutionRecord[]>('list_process_executions', {
      projectId: projectId ?? null,
      missionId: missionId ?? null,
      taskId: taskId ?? null,
    }),
  gitInspectRepo: (projectId) => invoke<GitRepoInfo>('git_inspect_repo', { projectId }),
  gitStatus: (projectId) => invoke<GitStatusReport>('git_status', { projectId }),
  gitDiff: (projectId, staged, files) =>
    invoke<GitDiffReport>('git_diff', {
      projectId,
      staged: staged ?? false,
      files: files ?? [],
    }),
  gitStageFiles: (request) =>
    invoke<[GitStatusReport, GitDiffReport]>('git_stage_files', { request }),
  requestGitCommitApproval: (request) =>
    invoke<SourceApprovalRecord>('request_git_commit_approval', { request }),
  executeApprovedGitCommit: (request) =>
    invoke<GitCommitRecord>('execute_approved_git_commit', { request }),
  listGitCommits: (projectId) => invoke<GitCommitRecord[]>('list_git_commits', { projectId }),
  listAsyncJobs: (missionId) =>
    invoke<AsyncJobRecord[]>('list_async_jobs', { missionId: missionId ?? null }),
  readAsyncJobOutput: (jobId) => invoke<AsyncJobOutputView>('read_async_job_output', { jobId }),
  cancelAsyncJob: (jobId) => invoke<AsyncJobRecord>('cancel_async_job', { jobId }),
  engineStatus: () => invoke<EngineStatusSnapshot | null>('engine_status'),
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
