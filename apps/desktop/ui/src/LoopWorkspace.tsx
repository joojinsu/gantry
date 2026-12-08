import { useCallback, useEffect, useRef, useState } from 'react';
import { formatBackendError, type GantryApiClient } from './api';
import type {
  AsyncJobRecord,
  EventEnvelope,
  GitCommitRecord,
  GitDiffReport,
  GitStatusReport,
  GraphDefinitionSummary,
  LoopStatusSummary,
  MissionDetail,
  MissionRecoveryCandidate,
  MissionSummary,
  ProcessExecutionRecord,
  ProjectRecord,
  SequentialTaskRunRecord,
  SourceApprovalRecord,
} from './types';

interface LoopWorkspaceProps {
  client: GantryApiClient;
  selectedProject: ProjectRecord | null;
  onNotice: (msg: string) => void;
  onError: (msg: string) => void;
}

function statusBadgeClass(label: string): string {
  if (label === 'WaitingApproval') return 'badge badge-warn';
  if (label === 'NeedsIntervention' || label === 'BudgetExceeded' || label === 'Blocked') {
    return 'badge badge-danger';
  }
  if (label === 'Completed' || label === 'Succeeded' || label === 'Pass' || label === 'SafeToRetry') {
    return 'badge badge-ok';
  }
  if (label === 'Failed' || label === 'TerminalFailure' || label === 'Cancelled') {
    return 'badge badge-danger';
  }
  return 'badge';
}

export function LoopWorkspace({
  client,
  selectedProject,
  onNotice,
  onError,
}: LoopWorkspaceProps) {
  const [missions, setMissions] = useState<MissionSummary[]>([]);
  const [selectedMissionId, setSelectedMissionId] = useState<string | null>(null);
  const [missionDetail, setMissionDetail] = useState<MissionDetail | null>(null);
  const [loopStatus, setLoopStatus] = useState<LoopStatusSummary | null>(null);
  const [recoveryCandidates, setRecoveryCandidates] = useState<MissionRecoveryCandidate[]>([]);
  const [availableGraphs, setAvailableGraphs] = useState<GraphDefinitionSummary[]>([]);
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null);
  const [eventLog, setEventLog] = useState<EventEnvelope[]>([]);
  const eventCursorRef = useRef<number>(0);

  // Composer form
  const [missionTitle, setMissionTitle] = useState('');
  const [missionGoal, setMissionGoal] = useState('');
  const [retryBudget, setRetryBudget] = useState(2);
  const [defaultValidator, setDefaultValidator] = useState('harness_bundle');

  // Task planner form
  const [taskTitle, setTaskTitle] = useState('');
  const [taskCriteria, setTaskCriteria] = useState('');
  const [taskMaxAttempts, setTaskMaxAttempts] = useState(2);
  const [taskGraphPath, setTaskGraphPath] = useState('');
  const [taskInputsJson, setTaskInputsJson] = useState('{}');
  const [taskPermissionsCsv, setTaskPermissionsCsv] = useState('');
  const [bindGraphPath, setBindGraphPath] = useState('');

  // Control Center confirmations
  const [confirmAction, setConfirmAction] = useState<'cancel' | 'retry' | null>(null);
  const [retryRationale, setRetryRationale] = useState('Safe retry authorized by operator');
  const [planValidationMsg, setPlanValidationMsg] = useState<string | null>(null);

  // Personal MVP: Sequential runs, Approvals, Processes, Jobs & Git Review
  const [sourceApprovals, setSourceApprovals] = useState<SourceApprovalRecord[]>([]);
  const [sequentialRuns, setSequentialRuns] = useState<SequentialTaskRunRecord[]>([]);
  const [processExecs, setProcessExecs] = useState<ProcessExecutionRecord[]>([]);
  const [asyncJobs, setAsyncJobs] = useState<AsyncJobRecord[]>([]);
  const [gitStatusReport, setGitStatusReport] = useState<GitStatusReport | null>(null);
  const [gitDiffReport, setGitDiffReport] = useState<GitDiffReport | null>(null);
  const [gitDiffStaged, setGitDiffStaged] = useState<boolean>(false);
  const [gitSelectedFiles, setGitSelectedFiles] = useState<string[]>([]);
  const [gitCommitMsg, setGitCommitMsg] = useState('');
  const [gitCommits, setGitCommits] = useState<GitCommitRecord[]>([]);
  const [approvalRationale, setApprovalRationale] = useState('Reviewed source operation in Desktop');

  const projectId = selectedProject?.project_id ?? null;

  const pollNewEvents = useCallback(
    async (pid: string) => {
      if (!client.pollEvents) return;
      try {
        const res = await client.pollEvents(pid, eventCursorRef.current, 100);
        if (res.resync_required) {
          eventCursorRef.current = res.latest_seq;
          setEventLog(res.events);
        } else if (res.events.length > 0) {
          setEventLog((prev) => {
            const seen = new Set(prev.map((e) => e.event_seq));
            const merged = [...prev];
            for (const ev of res.events) {
              if (!seen.has(ev.event_seq)) merged.push(ev);
            }
            return merged;
          });
          eventCursorRef.current = res.latest_seq;
        } else if (res.latest_seq > eventCursorRef.current) {
          eventCursorRef.current = res.latest_seq;
        }
      } catch {
        // Keep last cursor on transient disconnect; next catch-up resumes seamlessly.
      }
    },
    [client],
  );

  const loadMvpPanels = useCallback(
    async (pid: string, mid: string | null) => {
      try {
        const [approvals, runs, procs, jobs, gStatus, gDiff, commits] = await Promise.all([
          client.listSourceApprovals
            ? client.listSourceApprovals(pid, mid ?? undefined).catch(() => [])
            : Promise.resolve([]),
          client.listSequentialTaskRuns && mid
            ? client.listSequentialTaskRuns(mid).catch(() => [])
            : Promise.resolve([]),
          client.listProcessExecutions
            ? client.listProcessExecutions(pid, mid ?? undefined).catch(() => [])
            : Promise.resolve([]),
          client.listAsyncJobs
            ? client.listAsyncJobs(mid ?? undefined).catch(() => [])
            : Promise.resolve([]),
          client.gitStatus ? client.gitStatus(pid).catch(() => null) : Promise.resolve(null),
          client.gitDiff
            ? client.gitDiff(pid, gitDiffStaged).catch(() => null)
            : Promise.resolve(null),
          client.listGitCommits ? client.listGitCommits(pid).catch(() => []) : Promise.resolve([]),
        ]);
        setSourceApprovals(approvals);
        setSequentialRuns(runs);
        setProcessExecs(procs);
        setAsyncJobs(jobs);
        setGitStatusReport(gStatus);
        setGitDiffReport(gDiff);
        setGitCommits(commits);
      } catch {
        // Keep panel non-blocking for non-Git or uninitialized projects.
      }
    },
    [client, gitDiffStaged],
  );

  const loadMissionData = useCallback(
    async (mid: string) => {
      if (!client.getMission || !client.getLoopStatus) return;
      try {
        const [detail, st] = await Promise.all([
          client.getMission(mid),
          client.getLoopStatus(mid),
        ]);
        setMissionDetail(detail);
        setLoopStatus(st);
        setSelectedTaskId((prev) =>
          prev && detail.tasks.some((t) => t.task_id === prev)
            ? prev
            : (st.active_task?.task_id ?? detail.tasks[0]?.task_id ?? null),
        );
        if (projectId) {
          await loadMvpPanels(projectId, mid);
        }
      } catch (err) {
        onError(formatBackendError(err));
      }
    },
    [client, loadMvpPanels, onError, projectId],
  );

  const refreshWorkspace = useCallback(async () => {
    if (!projectId || !client.listMissions) {
      setMissions([]);
      setMissionDetail(null);
      setLoopStatus(null);
      setRecoveryCandidates([]);
      setAvailableGraphs([]);
      setEventLog([]);
      eventCursorRef.current = 0;
      return;
    }
    try {
      const [mList, rec, graphs] = await Promise.all([
        client.listMissions(projectId),
        client.inspectMissionRecovery
          ? client.inspectMissionRecovery(projectId)
          : Promise.resolve({ candidates: [] }),
        client.listGraphDefinitions
          ? client.listGraphDefinitions(projectId)
          : Promise.resolve([]),
      ]);
      setMissions(mList);
      setRecoveryCandidates(rec.candidates);
      setAvailableGraphs(graphs);
      const nextId =
        selectedMissionId && mList.some((m) => m.mission_id === selectedMissionId)
          ? selectedMissionId
          : (mList[0]?.mission_id ?? null);
      setSelectedMissionId(nextId);
      if (nextId) {
        await loadMissionData(nextId);
      } else {
        setMissionDetail(null);
        setLoopStatus(null);
        await loadMvpPanels(projectId, null);
      }
      await pollNewEvents(projectId);
    } catch (err) {
      onError(formatBackendError(err));
    }
  }, [client, loadMissionData, onError, pollNewEvents, projectId, selectedMissionId]);

  useEffect(() => {
    eventCursorRef.current = 0;
    setEventLog([]);
    void refreshWorkspace();
  }, [projectId]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (selectedMissionId) {
      void loadMissionData(selectedMissionId);
    }
  }, [selectedMissionId, loadMissionData]);

  const handleCreateMission = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!projectId || !client.createMission) return;
    try {
      const created = await client.createMission({
        project_id: projectId,
        snapshot_id: selectedProject?.last_snapshot_id ?? null,
        title: missionTitle,
        goal: missionGoal,
        retry_budget: Number(retryBudget),
        default_validator_id: defaultValidator,
        plan_origin: 'Manual',
      });
      setMissionTitle('');
      setMissionGoal('');
      setSelectedMissionId(created.mission_id);
      onNotice(`Created Mission ${created.mission_id} pinned to ${created.snapshot_id}`);
      await refreshWorkspace();
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleCreateTask = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedMissionId || !client.createTask) return;
    try {
      const parsedInputs = JSON.parse(taskInputsJson || '{}') as Record<string, unknown>;
      const perms = taskPermissionsCsv
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
      const created = await client.createTask({
        mission_id: selectedMissionId,
        title: taskTitle,
        acceptance_criteria: taskCriteria,
        max_attempts: Number(taskMaxAttempts),
        graph_relative_path: taskGraphPath.trim() ? taskGraphPath.trim() : null,
        graph_inputs: parsedInputs,
        granted_permissions: perms,
      });
      setTaskTitle('');
      setTaskCriteria('');
      setSelectedTaskId(created.task_id);
      onNotice(`Added Task #${created.seq_no}: ${created.title}`);
      await loadMissionData(selectedMissionId);
      if (projectId) await pollNewEvents(projectId);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const selectedTask =
    missionDetail?.tasks.find((t) => t.task_id === selectedTaskId) ?? null;

  const handleBindTaskGraph = async () => {
    if (!selectedTask || !client.bindTaskGraph || !bindGraphPath.trim()) return;
    try {
      await client.bindTaskGraph({
        task_id: selectedTask.task_id,
        expected_version: selectedTask.version,
        relative_path: bindGraphPath.trim(),
        inputs: {},
        granted_permissions: [],
      });
      onNotice(`Bound graph '${bindGraphPath.trim()}' to Task ${selectedTask.task_id}`);
      await loadMissionData(selectedTask.mission_id);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleMoveTask = async (idx: number, delta: -1 | 1) => {
    if (!missionDetail || !client.reorderTasks) return;
    const ids = missionDetail.tasks.map((t) => t.task_id);
    const swapIdx = idx + delta;
    if (swapIdx < 0 || swapIdx >= ids.length) return;
    [ids[idx], ids[swapIdx]] = [ids[swapIdx], ids[idx]];
    try {
      await client.reorderTasks({
        mission_id: missionDetail.mission.mission_id,
        expected_mission_version: missionDetail.mission.version,
        ordered_task_ids: ids,
      });
      onNotice('Reordered Mission tasks cleanly');
      await loadMissionData(missionDetail.mission.mission_id);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleValidatePlan = async () => {
    if (!selectedMissionId || !client.validateMissionPlan) return;
    try {
      const res = await client.validateMissionPlan(selectedMissionId);
      setPlanValidationMsg(
        `Plan ${res.status}: hash=${res.plan_hash.slice(0, 18)}..., tasks=${res.ordered_task_ids.length}, diagnostics=${res.diagnostics.length}`,
      );
      if (res.status === 'Fail') {
        onError(res.diagnostics.map((d) => `[${d.code}] ${d.message}`).join('; '));
      } else {
        onNotice(`Mission plan validated: ${res.status}`);
      }
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const runMissionAction = async (
    label: string,
    fn: () => Promise<unknown>,
  ) => {
    try {
      await fn();
      onNotice(label);
      setConfirmAction(null);
      await refreshWorkspace();
      if (projectId) await loadMvpPanels(projectId, selectedMissionId);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleToggleGitFile = (path: string) => {
    setGitSelectedFiles((prev) =>
      prev.includes(path) ? prev.filter((p) => p !== path) : [...prev, path],
    );
  };

  const handleStageSelectedFiles = async () => {
    if (!projectId || !client.gitStageFiles || gitSelectedFiles.length === 0) return;
    try {
      const [st, diff] = await client.gitStageFiles({
        project_id: projectId,
        files: gitSelectedFiles,
      });
      setGitStatusReport(st);
      setGitDiffReport(diff);
      setGitDiffStaged(true);
      onNotice(`Staged ${gitSelectedFiles.length} file(s); staged digest ${diff.diff_digest.slice(0, 18)}...`);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleRequestCommitApproval = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!projectId || !client.requestGitCommitApproval) return;
    try {
      const stagedPaths = (gitStatusReport?.entries ?? [])
        .filter((entry) => entry.staged)
        .map((entry) => entry.path);
      const files = stagedPaths.length > 0 ? stagedPaths : gitSelectedFiles;
      const rec = await client.requestGitCommitApproval({
        project_id: projectId,
        mission_id: selectedMissionId,
        task_id: selectedTaskId,
        selected_files: files,
        commit_message: gitCommitMsg,
      });
      onNotice(`Created GitCommit approval ${rec.approval_id}`);
      await loadMvpPanels(projectId, selectedMissionId);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleExecuteCommit = async (approvalId: string) => {
    if (!projectId || !client.executeApprovedGitCommit) return;
    try {
      const rec = await client.executeApprovedGitCommit({
        project_id: projectId,
        approval_id: approvalId,
        commit_message: gitCommitMsg || 'Approved local commit',
      });
      setGitCommitMsg('');
      onNotice(`Created local commit ${rec.commit_sha} on ${rec.branch_name} (Push Disabled)`);
      await loadMvpPanels(projectId, selectedMissionId);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const mission = missionDetail?.mission ?? null;
  const activeRunStatus = loopStatus?.latest_graph_run?.status ?? null;
  const activeErrorCode = loopStatus?.latest_graph_run?.error_code ?? mission?.last_error_code ?? null;
  const retrySafety = loopStatus?.latest_retry_safety ?? null;
  const canExecuteRetry =
    Boolean(selectedTask) &&
    Boolean(retrySafety) &&
    retrySafety?.task_id === selectedTask?.task_id &&
    retrySafety?.assessment.decision === 'SafeToRetry' &&
    (retrySafety?.remaining_task_attempts ?? 0) > 0 &&
    (retrySafety?.remaining_mission_retry_budget ?? 0) > 0 &&
    !mission?.status.match(/^(Completed|Failed|Cancelled)$/);

  const isLockedOrder = Boolean(mission && (mission.status !== 'Requested' || mission.plan_frozen_at));

  if (!selectedProject) {
    return (
      <main className="card">
        <h2>Engineering Loop Workspace</h2>
        <p className="muted">Select or register a Project above to compose and run Missions.</p>
      </main>
    );
  }

  return (
    <main className="loop-workspace">
      <div className="grid-2">
        {/* 1 & 2. Mission Dashboard + Mission Composer */}
        <section className="card">
          <div className="row-between">
            <h2>1. Mission Dashboard &amp; 2. Composer</h2>
            <button type="button" onClick={() => void refreshWorkspace()}>
              Refresh Loop
            </button>
          </div>
          <p className="small muted">
            Project: <strong>{selectedProject.name}</strong> · Latest Snapshot:{' '}
            <span className="mono">{selectedProject.last_snapshot_id ?? 'None (scan Harness)'}</span>
          </p>

          <ul className="list">
            {missions.map((m) => (
              <li
                key={m.mission_id}
                className={m.mission_id === selectedMissionId ? 'list-item selected' : 'list-item'}
              >
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => setSelectedMissionId(m.mission_id)}
                >
                  <strong>{m.title}</strong>
                  <span className={statusBadgeClass(m.status)}>{m.status}</span>
                  <span className="badge">
                    retries {m.retries_used}/{m.retry_budget}
                  </span>
                </button>
                <div className="small mono muted">
                  {m.mission_id} · snapshot={m.snapshot_id} · active_task={m.active_task_id ?? 'none'}
                </div>
              </li>
            ))}
          </ul>

          <hr />
          <h3>Create Mission (Pinned to Harness Snapshot)</h3>
          <form onSubmit={(e) => void handleCreateMission(e)} className="form">
            <label>
              Mission Title
              <input
                value={missionTitle}
                onChange={(e) => setMissionTitle(e.target.value)}
                placeholder="Implement bounded Loop feature"
                required
              />
            </label>
            <label>
              Mission Goal
              <textarea
                rows={2}
                value={missionGoal}
                onChange={(e) => setMissionGoal(e.target.value)}
                placeholder="Describe acceptance objective..."
              />
            </label>
            <div className="grid-2-compact">
              <label>
                Retry Budget
                <input
                  type="number"
                  min={0}
                  max={20}
                  value={retryBudget}
                  onChange={(e) => setRetryBudget(Number(e.target.value))}
                />
              </label>
              <label>
                Default Validator ID
                <input
                  value={defaultValidator}
                  onChange={(e) => setDefaultValidator(e.target.value)}
                  required
                />
              </label>
            </div>
            <button type="submit">Create Mission</button>
          </form>
        </section>

        {/* 4. Loop Monitor & 6. Control Center */}
        <section className="card">
          <h2>4. Loop Monitor &amp; 6. Control Center</h2>
          {!mission || !missionDetail ? (
            <p className="muted">Select or create a Mission to inspect Loop phase and controls.</p>
          ) : (
            <div>
              <dl className="kv">
                <dt>Mission Status</dt>
                <dd>
                  <span className={statusBadgeClass(mission.status)}>{mission.status}</span>
                  {activeErrorCode === 'BudgetExceeded' && (
                    <span className={statusBadgeClass('BudgetExceeded')}>BudgetExceeded</span>
                  )}
                  {activeRunStatus === 'WaitingApproval' && (
                    <span className={statusBadgeClass('WaitingApproval')}>WaitingApproval</span>
                  )}
                  {activeRunStatus === 'NeedsIntervention' && (
                    <span className={statusBadgeClass('NeedsIntervention')}>NeedsIntervention</span>
                  )}
                </dd>
                <dt>Pinned Snapshot</dt>
                <dd className="mono">{mission.snapshot_id}</dd>
                <dt>Plan Hash</dt>
                <dd className="mono">{mission.plan_hash ?? 'Unfrozen (Requested)'}</dd>
                <dt>Active Task / Run</dt>
                <dd className="mono">
                  task={loopStatus?.active_task?.task_id ?? 'none'} · run=
                  {loopStatus?.latest_graph_run?.run_id ?? 'none'} ({activeRunStatus ?? 'n/a'})
                </dd>
                <dt>Retry Budget</dt>
                <dd>
                  used {mission.retries_used} / {mission.retry_budget}
                </dd>
                <dt>Last Error / Block</dt>
                <dd className="small">
                  {mission.blocked_reason ?? mission.last_error_message ?? 'None'}
                </dd>
              </dl>

              <div className="actions">
                <button type="button" onClick={() => void handleValidatePlan()}>
                  Validate Plan
                </button>
                <button
                  type="button"
                  disabled={mission.status !== 'Requested'}
                  onClick={() =>
                    void runMissionAction(`Started Mission ${mission.mission_id}`, () =>
                      client.startMission!(mission.mission_id),
                    )
                  }
                >
                  Start Mission
                </button>
                <button
                  type="button"
                  disabled={['Requested', 'Paused', 'Blocked', 'Completed', 'Failed', 'Cancelled'].includes(mission.status)}
                  onClick={() =>
                    void runMissionAction(`Advanced Mission ${mission.mission_id}`, () =>
                      client.advanceMission!({ mission_id: mission.mission_id, max_steps: 10 }),
                    )
                  }
                >
                  Advance
                </button>
                <button
                  type="button"
                  disabled={['Paused', 'Completed', 'Failed', 'Cancelled'].includes(mission.status)}
                  onClick={() =>
                    void runMissionAction(`Pause requested for ${mission.mission_id}`, () =>
                      client.pauseMission!(mission.mission_id),
                    )
                  }
                >
                  Pause Mission
                </button>
                <button
                  type="button"
                  disabled={['Requested', 'Completed', 'Failed', 'Cancelled'].includes(mission.status)}
                  onClick={() =>
                    void runMissionAction(`Resumed Mission ${mission.mission_id}`, () =>
                      client.resumeMission!(mission.mission_id),
                    )
                  }
                >
                  Resume Mission
                </button>
                <button
                  type="button"
                  disabled={['Completed', 'Failed', 'Cancelled'].includes(mission.status)}
                  onClick={() => setConfirmAction('cancel')}
                >
                  Cancel Mission
                </button>
                <button
                  type="button"
                  disabled={mission.status === 'Requested' || ['Completed', 'Failed', 'Cancelled'].includes(mission.status)}
                  onClick={() =>
                    void runMissionAction(`Recovered Mission ${mission.mission_id}`, () =>
                      client.recoverMission!(mission.mission_id),
                    )
                  }
                >
                  Recover Mission
                </button>
                <button
                  type="button"
                  disabled={!canExecuteRetry}
                  title={retrySafety?.assessment.reason ?? 'Retry disabled unless SafeToRetry'}
                  onClick={() => setConfirmAction('retry')}
                >
                  Explicit Retry Task
                </button>
              </div>

              {planValidationMsg && <div className="diag-box small mono">{planValidationMsg}</div>}

              {confirmAction === 'cancel' && (
                <div className="confirm-box" role="region" aria-label="Cancel Confirmation">
                  <p>Propagate cancellation to active GraphRun and mark Mission Cancelled?</p>
                  <button
                    type="button"
                    onClick={() =>
                      void runMissionAction(`Cancelled Mission ${mission.mission_id}`, () =>
                        client.cancelMission!(mission.mission_id),
                      )
                    }
                  >
                    Confirm Cancel Mission
                  </button>
                  <button type="button" onClick={() => setConfirmAction(null)}>
                    Dismiss
                  </button>
                </div>
              )}

              {confirmAction === 'retry' && selectedTask && (
                <div className="confirm-box" role="region" aria-label="Retry Confirmation">
                  <p>
                    Schedule explicit retry for Task <strong>{selectedTask.title}</strong> (
                    {retrySafety?.assessment.reason_code})?
                  </p>
                  <input
                    value={retryRationale}
                    onChange={(e) => setRetryRationale(e.target.value)}
                  />
                  <div className="actions">
                    <button
                      type="button"
                      disabled={!canExecuteRetry}
                      onClick={() =>
                        void runMissionAction(
                          `Scheduled safe retry for ${selectedTask.task_id}`,
                          () =>
                            client.requestTaskRetry!({
                              task_id: selectedTask.task_id,
                              rationale: retryRationale,
                            }),
                        )
                      }
                    >
                      Confirm Explicit Retry
                    </button>
                    <button type="button" onClick={() => setConfirmAction(null)}>
                      Dismiss
                    </button>
                  </div>
                </div>
              )}

              {recoveryCandidates.length > 0 && (
                <div className="diag-box">
                  <h4>Mission Recovery Candidates ({recoveryCandidates.length})</h4>
                  {recoveryCandidates.map((c) => (
                    <div key={c.mission_id} className="recovery-row small">
                      <span>
                        <span className={statusBadgeClass(c.classification)}>
                          {c.classification}
                        </span>{' '}
                        <span className="mono">{c.mission_id}</span> — {c.reason}
                      </span>
                      <button
                        type="button"
                        onClick={() =>
                          void runMissionAction(`Recovered Mission ${c.mission_id}`, () =>
                            client.recoverMission!(c.mission_id),
                          )
                        }
                      >
                        Recover
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </section>
      </div>

      {mission && missionDetail && (
        <div className="grid-2">
          {/* 3. Task Planner */}
          <section className="card">
            <h2>3. Task Planner ({missionDetail.tasks.length} Tasks)</h2>
            <ul className="list">
              {missionDetail.tasks.map((t, idx) => (
                <li
                  key={t.task_id}
                  className={t.task_id === selectedTaskId ? 'list-item selected' : 'list-item'}
                >
                  <div className="row-between">
                    <button
                      type="button"
                      className="link-btn"
                      onClick={() => {
                        setSelectedTaskId(t.task_id);
                        setBindGraphPath(t.graph_path ?? availableGraphs[0]?.relative_path ?? '');
                      }}
                    >
                      <strong>
                        #{t.seq_no} {t.title}
                      </strong>
                      <span className={statusBadgeClass(t.status)}>{t.status}</span>
                    </button>
                    <div className="actions-inline">
                      <button
                        type="button"
                        disabled={isLockedOrder || idx === 0}
                        onClick={() => void handleMoveTask(idx, -1)}
                      >
                        Up
                      </button>
                      <button
                        type="button"
                        disabled={isLockedOrder || idx === missionDetail.tasks.length - 1}
                        onClick={() => void handleMoveTask(idx, 1)}
                      >
                        Down
                      </button>
                    </div>
                  </div>
                  <div className="small mono muted">
                    {t.task_id} · graph={t.assigned_graph_ref ?? 'UNBOUND'} · att={t.attempt_count}/
                    {t.max_attempts} · validator={t.validator_id}
                  </div>
                </li>
              ))}
            </ul>

            {selectedTask && (
              <div className="diag-box">
                <h4>Task Detail &amp; Graph Binding</h4>
                <div className="small mono">
                  digest={selectedTask.graph_definition_digest ?? 'none'} · latest_run=
                  {selectedTask.latest_run_id ?? 'none'}
                </div>
                {!isLockedOrder && (
                  <div className="actions">
                    <input
                      aria-label="Bind Graph Path"
                      placeholder=".gantry/graphs/task.json"
                      value={bindGraphPath}
                      onChange={(e) => setBindGraphPath(e.target.value)}
                    />
                    <button type="button" onClick={() => void handleBindTaskGraph()}>
                      Bind Graph
                    </button>
                  </div>
                )}
              </div>
            )}

            {!isLockedOrder && (
              <>
                <hr />
                <h3>Add Task (Pre-Start · Blank Graph = Sequential Mode)</h3>
                <form onSubmit={(e) => void handleCreateTask(e)} className="form">
                  <label>
                    Task Title
                    <input
                      value={taskTitle}
                      onChange={(e) => setTaskTitle(e.target.value)}
                      placeholder="Step 1: Verify Harness"
                      required
                    />
                  </label>
                  <label>
                    Acceptance Criteria
                    <input
                      value={taskCriteria}
                      onChange={(e) => setTaskCriteria(e.target.value)}
                    />
                  </label>
                  <div className="grid-2-compact">
                    <label>
                      Optional Graph Path (Legacy)
                      <input
                        value={taskGraphPath}
                        onChange={(e) => setTaskGraphPath(e.target.value)}
                        placeholder="Leave empty for Sequential Mode"
                      />
                    </label>
                    <label>
                      Max Attempts
                      <input
                        type="number"
                        min={1}
                        max={10}
                        value={taskMaxAttempts}
                        onChange={(e) => setTaskMaxAttempts(Number(e.target.value))}
                      />
                    </label>
                  </div>
                  <div className="grid-2-compact">
                    <label>
                      Inputs JSON
                      <input
                        value={taskInputsJson}
                        onChange={(e) => setTaskInputsJson(e.target.value)}
                      />
                    </label>
                    <label>
                      Permissions (comma-separated)
                      <input
                        value={taskPermissionsCsv}
                        onChange={(e) => setTaskPermissionsCsv(e.target.value)}
                        placeholder="workspace:write"
                      />
                    </label>
                  </div>
                  <button type="submit">Add Task</button>
                </form>
              </>
            )}
          </section>

          {/* 5. Evaluation & Retry Review + 7. History & Event Cursor */}
          <section className="card">
            <h2>5. Evaluation &amp; Retry Review · 7. History</h2>
            {retrySafety && (
              <div className="diag-box">
                <h4>
                  RetrySafetyAssessment:{' '}
                  <span className={statusBadgeClass(retrySafety.assessment.decision)}>
                    {retrySafety.assessment.decision}
                  </span>
                </h4>
                <div className="small mono">
                  code={retrySafety.assessment.reason_code} · task_remaining=
                  {retrySafety.remaining_task_attempts} · mission_remaining=
                  {retrySafety.remaining_mission_retry_budget}
                </div>
                <p className="small">{retrySafety.assessment.reason}</p>
              </div>
            )}

            <h3>Evaluations ({missionDetail.evaluations.length})</h3>
            <ul className="list small">
              {missionDetail.evaluations.map((ev) => (
                <li key={ev.evaluation_id} className="list-item">
                  <span className={statusBadgeClass(ev.verdict)}>{ev.verdict}</span>{' '}
                  <span className={statusBadgeClass(ev.retry_safety_decision)}>
                    {ev.retry_safety_decision}
                  </span>{' '}
                  <span className="mono">
                    att={ev.attempt_no} · {ev.reason_code} · retry={String(ev.retry_allowed)}
                  </span>
                  <div className="muted">{ev.summary}</div>
                </li>
              ))}
            </ul>

            <h3>Attempts &amp; Linked GraphRuns ({missionDetail.attempts.length})</h3>
            <ul className="list small">
              {missionDetail.attempts.map((a) => (
                <li key={a.attempt_id} className="list-item mono">
                  #{a.attempt_no} {a.status} · run={a.run_id} · val={a.validation_status ?? 'none'} ·
                  safety={a.retry_safety_decision ?? 'pending'}
                </li>
              ))}
            </ul>

            <h3>Validation Reports ({missionDetail.validation_reports.length})</h3>
            <ul className="list small">
              {missionDetail.validation_reports.map((vr) => (
                <li key={vr.report_id} className="list-item mono">
                  <span className={statusBadgeClass(vr.status)}>{vr.status}</span> {vr.validator_id}{' '}
                  · {vr.report_digest.slice(0, 18)}
                </li>
              ))}
            </ul>

            <div className="row-between">
              <h3>Cursor Events ({eventLog.length})</h3>
              <button
                type="button"
                onClick={() => projectId && void pollNewEvents(projectId)}
              >
                Catch Up Events (seq {eventCursorRef.current})
              </button>
            </div>
            <ul className="list small">
              {eventLog.map((ev) => (
                <li key={ev.event_seq} className="list-item mono">
                  #{ev.event_seq} [{ev.category}] {ev.event_type} · {ev.entity_ref}
                </li>
              ))}
            </ul>
          </section>
        </div>
      )}

      {(client.listSourceApprovals || client.gitStatus) && (
        <div className="grid-2">
          {/* 6A. Source Approvals & Supervised Execution */}
          <section className="card">
            <div className="row-between">
              <h2>6A. Source Approvals &amp; Supervised Processes</h2>
              <button
                type="button"
                onClick={() => projectId && void loadMvpPanels(projectId, selectedMissionId)}
              >
                Refresh Runs
              </button>
            </div>
            <label className="small">
              Approval Rationale
              <input
                value={approvalRationale}
                onChange={(e) => setApprovalRationale(e.target.value)}
              />
            </label>

            <h3>Source Approvals ({sourceApprovals.length})</h3>
            {sourceApprovals.length === 0 ? (
              <p className="small muted">No pending or decided source approvals.</p>
            ) : (
              <ul className="list small">
                {sourceApprovals.map((ap) => (
                  <li key={ap.approval_id} className="list-item">
                    <div>
                      <span className={statusBadgeClass(ap.status)}>{ap.status}</span>{' '}
                      <span className="badge">{ap.approval_kind}</span>{' '}
                      <strong>{ap.summary}</strong>
                    </div>
                    <div className="mono muted">
                      {ap.approval_id} · digest={ap.diff_or_op_digest.slice(0, 18)}... · files=
                      {ap.selected_files.join(', ') || 'task-scope'}
                    </div>
                    {ap.status === 'Pending' && client.approveSourceOperation && client.denySourceOperation && (
                      <div className="actions-inline">
                        <button
                          type="button"
                          onClick={() =>
                            void runMissionAction(`Approved ${ap.approval_id}`, () =>
                              client.approveSourceOperation!({
                                approval_id: ap.approval_id,
                                expected_digest: ap.diff_or_op_digest,
                                rationale: approvalRationale,
                              }),
                            )
                          }
                        >
                          Approve
                        </button>
                        <button
                          type="button"
                          onClick={() =>
                            void runMissionAction(`Denied ${ap.approval_id}`, () =>
                              client.denySourceOperation!({
                                approval_id: ap.approval_id,
                                rationale: approvalRationale,
                              }),
                            )
                          }
                        >
                          Deny
                        </button>
                      </div>
                    )}
                    {ap.status === 'Approved' && ap.approval_kind === 'GitCommit' && client.executeApprovedGitCommit && (
                      <button
                        type="button"
                        onClick={() => void handleExecuteCommit(ap.approval_id)}
                      >
                        Execute Local Commit
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            )}

            <h3>Sequential Task Runs ({sequentialRuns.length})</h3>
            <ul className="list small">
              {sequentialRuns.map((sr) => (
                <li key={sr.exec_id} className="list-item mono">
                  <span className={statusBadgeClass(sr.status)}>{sr.status}</span> #{sr.attempt_no}{' '}
                  {sr.exec_id} · agent={sr.agent_exec_id ?? 'none'} · test={sr.test_exec_id ?? 'none'}
                </li>
              ))}
            </ul>

            <h3>Process Executions ({processExecs.length})</h3>
            <ul className="list small">
              {processExecs.map((p) => (
                <li key={p.proc_id} className="list-item">
                  <div className="mono">
                    <span className={statusBadgeClass(p.status)}>{p.status}</span> {p.kind} ·{' '}
                    {p.executable} (exit={p.exit_code ?? 'null'})
                  </div>
                  {(p.stdout_redacted || p.stderr_redacted) && (
                    <pre className="small mono">
                      {[p.stdout_redacted, p.stderr_redacted].filter(Boolean).join('\n')}
                    </pre>
                  )}
                </li>
              ))}
            </ul>

            {asyncJobs.length > 0 && (
              <>
                <h3>Daemon Async Jobs ({asyncJobs.length})</h3>
                <ul className="list small">
                  {asyncJobs.map((j) => (
                    <li key={j.job_id} className="list-item mono row-between">
                      <span>
                        <span className={statusBadgeClass(j.status)}>{j.status}</span> {j.operation} ·{' '}
                        {j.job_id}
                      </span>
                      {(j.status === 'Queued' || j.status === 'Running') && client.cancelAsyncJob && (
                        <button
                          type="button"
                          onClick={() =>
                            void runMissionAction(`Cancelled job ${j.job_id}`, () =>
                              client.cancelAsyncJob!(j.job_id),
                            )
                          }
                        >
                          Cancel Job
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
              </>
            )}
          </section>

          {/* 6B. Git Review & Local Commit (Push Disabled) */}
          <section className="card">
            <div className="row-between">
              <h2>6B. Git Review &amp; Local Commit</h2>
              <span className="badge badge-warn">Push Disabled (Local Only)</span>
            </div>
            {!gitStatusReport || !gitStatusReport.repo.is_git_repo ? (
              <p className="small muted">
                Selected project is not a Git repository (Git commit workflow unavailable; Harness &amp; sequential Tasks still run normally).
              </p>
            ) : (
              <div>
                <p className="small mono">
                  Branch: <strong>{gitStatusReport.repo.current_branch}</strong> · HEAD:{' '}
                  {gitStatusReport.repo.head_sha.slice(0, 12)} · entries={gitStatusReport.entries.length}
                </p>

                <ul className="list small">
                  {gitStatusReport.entries.map((entry) => (
                    <li key={entry.path} className="list-item mono">
                      <label>
                        <input
                          type="checkbox"
                          checked={gitSelectedFiles.includes(entry.path)}
                          onChange={() => handleToggleGitFile(entry.path)}
                        />{' '}
                        [{entry.index_status}
                        {entry.worktree_status}] {entry.path}
                        {entry.staged ? ' (staged)' : ''}
                      </label>
                    </li>
                  ))}
                </ul>

                <div className="actions">
                  <button
                    type="button"
                    disabled={gitSelectedFiles.length === 0}
                    onClick={() => void handleStageSelectedFiles()}
                  >
                    Stage Selected Files ({gitSelectedFiles.length})
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      const next = !gitDiffStaged;
                      setGitDiffStaged(next);
                      if (projectId && client.gitDiff) {
                        void client.gitDiff(projectId, next).then(setGitDiffReport).catch(() => {});
                      }
                    }}
                  >
                    Viewing: {gitDiffStaged ? 'Staged Diff' : 'Worktree Diff'}
                  </button>
                </div>

                {gitDiffReport && (
                  <div className="diag-box">
                    <div className="small mono muted">
                      diff_digest={gitDiffReport.diff_digest}
                    </div>
                    <pre className="small mono">{gitDiffReport.diff_text || '(no diff)'}</pre>
                  </div>
                )}

                <form onSubmit={(e) => void handleRequestCommitApproval(e)} className="form">
                  <label>
                    Commit Message (requires explicit approval; never pushes)
                    <input
                      value={gitCommitMsg}
                      onChange={(e) => setGitCommitMsg(e.target.value)}
                      placeholder="feat: implement sequential task changes"
                      required
                    />
                  </label>
                  <button type="submit">Request Commit Approval</button>
                </form>

                {gitCommits.length > 0 && (
                  <>
                    <h3>Recorded Local Commits ({gitCommits.length})</h3>
                    <ul className="list small">
                      {gitCommits.map((c) => (
                        <li key={c.commit_record_id} className="list-item mono">
                          {c.branch_name} · {c.commit_sha.slice(0, 12)} · {c.commit_message}
                        </li>
                      ))}
                    </ul>
                  </>
                )}
              </div>
            )}
          </section>
        </div>
      )}
    </main>
  );
}
