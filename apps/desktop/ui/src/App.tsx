import { useCallback, useEffect, useState } from 'react';
import { formatBackendError, tauriApiClient, type GantryApiClient } from './api';
import { CatalogWorkspace } from './CatalogWorkspace';
import { GraphStudioWorkspace } from './GraphStudioWorkspace';
import { LoopWorkspace } from './LoopWorkspace';
import type {
  ApplyStatusSummary,
  AuditEventRecord,
  ChangeOperationKind,
  ChangePlanDiff,
  ChangeRequestDetail,
  ChangeRequestSummary,
  EngineStatusSnapshot,
  HarnessArtifactDetail,
  HarnessArtifactSummary,
  HarnessOverview,
  PlatformInfo,
  ProjectExecutionConfig,
  ProjectRecord,
  RecoveryInspection,
  StorageStatus,
} from './types';

type TabKey = 'projects' | 'harness' | 'changes' | 'loop' | 'graphs' | 'catalog';

interface AppProps {
  client?: GantryApiClient;
}

export function App({ client = tauriApiClient }: AppProps) {
  const [activeTab, setActiveTab] = useState<TabKey>('projects');
  const [info, setInfo] = useState<PlatformInfo | null>(null);
  const [storage, setStorage] = useState<StorageStatus | null>(null);
  const [projects, setProjects] = useState<ProjectRecord[]>([]);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [bannerNotice, setBannerNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState<boolean>(true);

  // Project registration form
  const [regName, setRegName] = useState('');
  const [regRoot, setRegRoot] = useState('');
  const [regAdapter, setRegAdapter] = useState('rust-sqlite');
  const [regDesc, setRegDesc] = useState('');
  const [confirmArchiveId, setConfirmArchiveId] = useState<string | null>(null);
  const [engineSnap, setEngineSnap] = useState<EngineStatusSnapshot | null>(null);
  const [execConfig, setExecConfig] = useState<ProjectExecutionConfig | null>(null);
  const [agentExeDraft, setAgentExeDraft] = useState('');
  const [agentArgsDraft, setAgentArgsDraft] = useState('');
  const [agentTimeoutDraft, setAgentTimeoutDraft] = useState(300);
  const [testExeDraft, setTestExeDraft] = useState('');
  const [testArgsDraft, setTestArgsDraft] = useState('');
  const [testTimeoutDraft, setTestTimeoutDraft] = useState(300);

  // Harness state
  const [overview, setOverview] = useState<HarnessOverview | null>(null);
  const [artifacts, setArtifacts] = useState<HarnessArtifactSummary[]>([]);
  const [selectedArtifact, setSelectedArtifact] = useState<HarnessArtifactDetail | null>(null);
  const [editDraft, setEditDraft] = useState<string>('');

  // Change Governance state
  const [changes, setChanges] = useState<ChangeRequestSummary[]>([]);
  const [selectedChange, setSelectedChange] = useState<ChangeRequestDetail | null>(null);
  const [selectedDiff, setSelectedDiff] = useState<ChangePlanDiff | null>(null);
  const [lastApply, setLastApply] = useState<ApplyStatusSummary | null>(null);
  const [recovery, setRecovery] = useState<RecoveryInspection | null>(null);
  const [auditEvents, setAuditEvents] = useState<AuditEventRecord[]>([]);

  // Change intake & manual plan form
  const [nlPrompt, setNlPrompt] = useState('');
  const [planPath, setPlanPath] = useState('.gantry/docs/notes.md');
  const [planOp, setPlanOp] = useState<ChangeOperationKind>('Create');
  const [planContent, setPlanContent] = useState('# Notes\n');
  const [planRationale, setPlanRationale] = useState('Manual Harness update');
  const [approvalRationale, setApprovalRationale] = useState('Reviewed diff and validation report');
  const [rollbackRationale, setRollbackRationale] = useState('Revert applied Harness change');

  const selectedProject = projects.find((p) => p.project_id === selectedProjectId) ?? null;

  const refreshCore = useCallback(async () => {
    setLoading(true);
    setBannerError(null);
    try {
      const [pi, st, prjList, activeProj, eng] = await Promise.all([
        client.getPlatformInfo(),
        client.getStorageStatus(),
        client.listProjects(),
        client.getActiveProject ? client.getActiveProject().catch(() => null) : Promise.resolve(null),
        client.engineStatus ? client.engineStatus().catch(() => null) : Promise.resolve(null),
      ]);
      setInfo(pi);
      setStorage(st);
      setProjects(prjList);
      setEngineSnap(eng);
      setSelectedProjectId((prev) =>
        prev && prjList.some((p) => p.project_id === prev)
          ? prev
          : (activeProj?.project_id ?? prjList[0]?.project_id ?? null),
      );
    } catch (err) {
      setBannerError(
        `Unable to reach Gantry Rust backend (run inside Tauri desktop shell): ${formatBackendError(err)}`,
      );
    } finally {
      setLoading(false);
    }
  }, [client]);

  const refreshProjectDetails = useCallback(
    async (projectId: string) => {
      try {
        const [ov, arts, chgs, rec, aud, cfg] = await Promise.all([
          client.getHarnessOverview(projectId),
          client.listHarnessArtifacts(projectId),
          client.listHarnessChangeRequests(projectId),
          client.inspectHarnessRecovery(projectId),
          client.listAuditEvents(projectId, 50),
          client.getProjectExecutionConfig
            ? client.getProjectExecutionConfig(projectId).catch(() => null)
            : Promise.resolve(null),
        ]);
        setOverview(ov);
        setArtifacts(arts);
        setChanges(chgs);
        setRecovery(rec);
        setAuditEvents(aud);
        setExecConfig(cfg);
        if (cfg) {
          setAgentExeDraft(cfg.agent_executable ?? '');
          setAgentArgsDraft(cfg.agent_args.join(' '));
          setAgentTimeoutDraft(cfg.agent_timeout_secs);
          setTestExeDraft(cfg.test_executable ?? '');
          setTestArgsDraft(cfg.test_args.join(' '));
          setTestTimeoutDraft(cfg.test_timeout_secs);
        }
      } catch (err) {
        setBannerError(formatBackendError(err));
      }
    },
    [client],
  );

  useEffect(() => {
    void refreshCore();
    let cleanup: (() => void) | undefined;
    void client.subscribeEvents(() => {
      void refreshCore();
    }).then((fn) => {
      cleanup = fn;
    });
    return () => {
      cleanup?.();
    };
  }, [client, refreshCore]);

  useEffect(() => {
    if (selectedProjectId) {
      void refreshProjectDetails(selectedProjectId);
    } else {
      setOverview(null);
      setArtifacts([]);
      setSelectedArtifact(null);
      setChanges([]);
      setSelectedChange(null);
      setSelectedDiff(null);
    }
  }, [selectedProjectId, refreshProjectDetails]);

  const handleRegisterProject = async (e: React.FormEvent) => {
    e.preventDefault();
    setBannerError(null);
    setBannerNotice(null);
    try {
      const created = await client.registerProject({
        name: regName,
        root_path: regRoot,
        adapter_profile: regAdapter,
        description: regDesc,
      });
      setRegName('');
      setRegRoot('');
      setRegDesc('');
      setBannerNotice(`Registered project ${created.name} (${created.project_id})`);
      await refreshCore();
      setSelectedProjectId(created.project_id);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleScanHarness = async (projectId: string) => {
    setBannerError(null);
    setBannerNotice(null);
    try {
      const scan = await client.scanProjectHarness(projectId);
      setBannerNotice(
        `Scan ${scan.status}: ${scan.artifact_count} artifact(s), ${scan.warning_count} warning(s), ${scan.error_count} error(s)`,
      );
      await refreshCore();
      await refreshProjectDetails(projectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleOnboardHarness = async (projectId: string) => {
    if (!client.onboardProjectHarness) return;
    setBannerError(null);
    setBannerNotice(null);
    try {
      const rep = await client.onboardProjectHarness(projectId);
      setBannerNotice(
        `Harness onboarded (${rep.action}): validation=${rep.validation.status}, snapshot=${rep.baseline_snapshot_id ?? 'none'}`,
      );
      await refreshCore();
      await refreshProjectDetails(projectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleSelectActiveProject = async (projectId: string) => {
    if (!client.selectActiveProject) return;
    setBannerError(null);
    try {
      const cfg = await client.selectActiveProject(projectId);
      setExecConfig(cfg);
      setBannerNotice(`Selected active Personal MVP project: ${projectId}`);
      await refreshCore();
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleSaveExecConfig = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedProjectId || !client.updateProjectExecutionConfig) return;
    setBannerError(null);
    try {
      const parseArgs = (raw: string) =>
        raw
          .split(/\s+/)
          .map((s) => s.trim())
          .filter(Boolean);
      const updated = await client.updateProjectExecutionConfig({
        project_id: selectedProjectId,
        agent_executable: agentExeDraft.trim() || null,
        agent_args: parseArgs(agentArgsDraft),
        agent_timeout_secs: Number(agentTimeoutDraft),
        test_executable: testExeDraft.trim() || null,
        test_args: parseArgs(testArgsDraft),
        test_timeout_secs: Number(testTimeoutDraft),
      });
      setExecConfig(updated);
      setBannerNotice(`Saved Agent & Test execution config for ${selectedProjectId}`);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleArchiveProject = async (projectId: string) => {
    setBannerError(null);
    try {
      await client.archiveProject(projectId);
      setConfirmArchiveId(null);
      setBannerNotice(`Archived project ${projectId} (all history preserved)`);
      await refreshCore();
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleReactivateProject = async (projectId: string) => {
    setBannerError(null);
    try {
      await client.reactivateProject(projectId);
      setBannerNotice(`Reactivated project ${projectId}`);
      await refreshCore();
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleSelectArtifact = async (projectId: string, relPath: string) => {
    setBannerError(null);
    try {
      const detail = await client.getHarnessArtifact(projectId, relPath);
      setSelectedArtifact(detail);
      setEditDraft(detail.source_text);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleProposeArtifactEdit = async () => {
    if (!selectedProjectId || !selectedArtifact) return;
    setBannerError(null);
    try {
      const req = await client.createHarnessChangeRequest({
        project_id: selectedProjectId,
        prompt_or_summary: `Direct governed edit to ${selectedArtifact.summary.relative_path}`,
        origin: 'DirectEdit',
      });
      const detail = await client.setChangePlan({
        change_id: req.change_id,
        plan_origin: 'Manual',
        operations: [
          {
            relative_path: selectedArtifact.summary.relative_path,
            operation: 'Modify',
            proposed_content: editDraft,
            rationale: 'Edited via Harness Workspace (governed ChangeRequest)',
          },
        ],
      });
      const diff = await client.getChangePlanDiff(req.change_id);
      setSelectedChange(detail);
      setSelectedDiff(diff);
      setActiveTab('changes');
      setBannerNotice(`Created governed ChangeRequest ${req.change_id} — validate & approve before apply`);
      await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleSelectChange = async (changeId: string) => {
    setBannerError(null);
    try {
      const detail = await client.getHarnessChangeRequest(changeId);
      setSelectedChange(detail);
      if (detail.summary.plan_hash) {
        const diff = await client.getChangePlanDiff(changeId);
        setSelectedDiff(diff);
      } else {
        setSelectedDiff(null);
      }
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleCreateNlRequest = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedProjectId) return;
    setBannerError(null);
    try {
      const created = await client.createHarnessChangeRequest({
        project_id: selectedProjectId,
        prompt_or_summary: nlPrompt,
        origin: 'AiNaturalLanguage',
      });
      setNlPrompt('');
      setBannerNotice(
        `Created request ${created.change_id}. Attach a Manual/Imported plan below (AI planner runtime arrives in a later mission).`,
      );
      await refreshProjectDetails(selectedProjectId);
      await handleSelectChange(created.change_id);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleAttachManualPlan = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedChange) return;
    setBannerError(null);
    try {
      const detail = await client.setChangePlan({
        change_id: selectedChange.summary.change_id,
        plan_origin: 'Manual',
        operations: [
          {
            relative_path: planPath,
            operation: planOp,
            proposed_content: planOp === 'Delete' ? null : planContent,
            rationale: planRationale,
          },
        ],
      });
      const diff = await client.getChangePlanDiff(selectedChange.summary.change_id);
      setSelectedChange(detail);
      setSelectedDiff(diff);
      setBannerNotice(`Manual plan v${detail.summary.plan_version} attached (hash bound)`);
      if (selectedProjectId) await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleValidateChange = async () => {
    if (!selectedChange) return;
    setBannerError(null);
    try {
      const res = await client.validateHarnessChangeRequest(selectedChange.summary.change_id);
      setBannerNotice(`Change validation: ${res.status} (${res.diagnostics.length} diagnostic(s))`);
      await handleSelectChange(selectedChange.summary.change_id);
      if (selectedProjectId) await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const pendingApproval =
    selectedChange?.approvals.find((a) => a.status === 'Pending') ?? null;

  const canGrantApproval =
    Boolean(pendingApproval) &&
    selectedChange?.summary.status === 'PendingApproval' &&
    selectedChange?.summary.validation_status !== 'Fail' &&
    Boolean(selectedChange?.summary.plan_hash);

  const canApplyChange =
    selectedChange?.summary.status === 'Approved' &&
    !selectedChange?.summary.requires_intervention;

  const handleGrantApproval = async () => {
    if (!pendingApproval || !selectedChange?.summary.plan_hash) return;
    setBannerError(null);
    try {
      await client.grantApproval({
        approval_id: pendingApproval.approval_id,
        expected_bound_hash: selectedChange.summary.plan_hash,
        approval_mode: pendingApproval.approval_mode,
        rationale: approvalRationale,
      });
      setBannerNotice(`Approval granted for ${selectedChange.summary.change_id}`);
      await handleSelectChange(selectedChange.summary.change_id);
      if (selectedProjectId) await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleDenyApproval = async () => {
    if (!pendingApproval || !selectedChange?.summary.plan_hash) return;
    setBannerError(null);
    try {
      await client.denyApproval({
        approval_id: pendingApproval.approval_id,
        expected_bound_hash: selectedChange.summary.plan_hash,
        rationale: approvalRationale,
      });
      setBannerNotice(`Approval denied for ${selectedChange.summary.change_id}`);
      await handleSelectChange(selectedChange.summary.change_id);
      if (selectedProjectId) await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleApplyChange = async () => {
    if (!selectedChange) return;
    setBannerError(null);
    try {
      const result = await client.applyApprovedHarnessChange(selectedChange.summary.change_id);
      setLastApply(result);
      setBannerNotice(
        `Applied ${result.change_id}: status=${result.status} (${result.applied_count} item(s))`,
      );
      await handleSelectChange(selectedChange.summary.change_id);
      if (selectedProjectId) await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleCreateRollback = async () => {
    if (!selectedChange) return;
    setBannerError(null);
    try {
      const rb = await client.createRollbackChangeRequest({
        source_change_id: selectedChange.summary.change_id,
        rationale: rollbackRationale,
      });
      setSelectedChange(rb);
      const diff = await client.getChangePlanDiff(rb.summary.change_id);
      setSelectedDiff(diff);
      setBannerNotice(
        `Created governed Rollback ChangeRequest ${rb.summary.change_id} — validate & approve before apply`,
      );
      if (selectedProjectId) await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  const handleRecoverChange = async (changeId: string) => {
    setBannerError(null);
    try {
      const res = await client.recoverHarnessChange(changeId);
      setLastApply(res);
      setBannerNotice(`Recovery finished for ${changeId}: status=${res.status}`);
      if (selectedProjectId) await refreshProjectDetails(selectedProjectId);
    } catch (err) {
      setBannerError(formatBackendError(err));
    }
  };

  return (
    <div className="app-root">
      <header className="topbar">
        <div>
          <h1>{info?.product_name ?? 'Gantry Engineering Platform'}</h1>
          <p className="subtitle">
            v{info?.version ?? '0.1.0'} · SQLite{' '}
            {storage ? `${storage.journal_mode.toUpperCase()} (${storage.canonical_tables_present}/${storage.canonical_tables_expected} tables)` : 'connecting...'}
            {engineSnap ? ` · Daemon PID ${engineSnap.pid} (${engineSnap.daemon_state})` : ''}
          </p>
        </div>

        <div className="topbar-controls">
          <label htmlFor="project-switcher" className="sr-only">
            Active Project
          </label>
          <select
            id="project-switcher"
            aria-label="Active Project"
            value={selectedProjectId ?? ''}
            onChange={(e) => setSelectedProjectId(e.target.value || null)}
          >
            <option value="">-- Select Project --</option>
            {projects.map((p) => (
              <option key={p.project_id} value={p.project_id}>
                {p.name} ({p.status})
              </option>
            ))}
          </select>
          <button type="button" onClick={() => void refreshCore()}>
            Refresh
          </button>
        </div>
      </header>

      <nav className="tabs" role="tablist" aria-label="Primary Workspaces">
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'projects'}
          className={activeTab === 'projects' ? 'tab active' : 'tab'}
          onClick={() => setActiveTab('projects')}
        >
          Projects ({projects.length})
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'harness'}
          className={activeTab === 'harness' ? 'tab active' : 'tab'}
          onClick={() => setActiveTab('harness')}
        >
          Harness Workspace ({artifacts.length})
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'changes'}
          className={activeTab === 'changes' ? 'tab active' : 'tab'}
          onClick={() => setActiveTab('changes')}
        >
          Change Governance ({changes.length})
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'loop'}
          className={activeTab === 'loop' ? 'tab active' : 'tab'}
          onClick={() => setActiveTab('loop')}
        >
          Engineering Loop
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'graphs'}
          className={activeTab === 'graphs' ? 'tab active' : 'tab'}
          onClick={() => setActiveTab('graphs')}
        >
          Graph Studio
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'catalog'}
          className={activeTab === 'catalog' ? 'tab active' : 'tab'}
          onClick={() => setActiveTab('catalog')}
        >
          Tools &amp; Providers
        </button>
      </nav>

      {bannerError && (
        <div className="banner error" role="alert">
          {bannerError}
        </div>
      )}
      {bannerNotice && (
        <div className="banner notice" role="status">
          {bannerNotice}
        </div>
      )}
      {loading && <p className="muted">Loading platform state...</p>}

      {activeTab === 'projects' && (
        <main className="grid-2">
          <section className="card">
            <h2>Registered Projects</h2>
            {projects.length === 0 ? (
              <p className="muted">No registered projects yet.</p>
            ) : (
              <ul className="list">
                {projects.map((p) => (
                  <li
                    key={p.project_id}
                    className={p.project_id === selectedProjectId ? 'list-item selected' : 'list-item'}
                  >
                    <button
                      type="button"
                      className="link-btn"
                      onClick={() => setSelectedProjectId(p.project_id)}
                    >
                      <strong>{p.name}</strong>
                      <span className="badge">{p.status}</span>
                      {p.harness_health && <span className="badge">{p.harness_health}</span>}
                    </button>
                    <div className="mono small">{p.display_root_path}</div>
                    <div className="small muted">
                      Root: {p.root_available ? 'Available' : 'Unavailable'} · Last Scan:{' '}
                      {p.last_scan_status ?? 'Never'}
                    </div>
                  </li>
                ))}
              </ul>
            )}

            <hr />
            <h3>Register Local Project</h3>
            <form onSubmit={(e) => void handleRegisterProject(e)} className="form">
              <label>
                Project Name
                <input
                  value={regName}
                  onChange={(e) => setRegName(e.target.value)}
                  placeholder="My Service"
                  required
                />
              </label>
              <label>
                Local Root Path
                <input
                  value={regRoot}
                  onChange={(e) => setRegRoot(e.target.value)}
                  placeholder="C:\projects\sample"
                  required
                />
              </label>
              <label>
                Adapter Profile
                <select value={regAdapter} onChange={(e) => setRegAdapter(e.target.value)}>
                  <option value="rust-sqlite">rust-sqlite</option>
                  <option value="rust-tauri">rust-tauri</option>
                  <option value="rust">rust</option>
                  <option value="typescript">typescript</option>
                  <option value="generic">generic</option>
                </select>
              </label>
              <label>
                Description
                <input
                  value={regDesc}
                  onChange={(e) => setRegDesc(e.target.value)}
                  placeholder="Optional description"
                />
              </label>
              <button type="submit">Register Project</button>
            </form>
          </section>

          <section className="card">
            <h2>Project Detail</h2>
            {!selectedProject ? (
              <p className="muted">Select a project to inspect metadata and scan its Harness.</p>
            ) : (
              <div>
                <dl className="kv">
                  <dt>Project ID</dt>
                  <dd className="mono">{selectedProject.project_id}</dd>
                  <dt>Root Path</dt>
                  <dd className="mono">{selectedProject.display_root_path}</dd>
                  <dt>Availability</dt>
                  <dd>{selectedProject.root_available ? 'Available' : 'Unavailable (record preserved)'}</dd>
                  <dt>Adapter Profile</dt>
                  <dd>{selectedProject.adapter_profile}</dd>
                  <dt>Capabilities</dt>
                  <dd>{selectedProject.adapter_capabilities.join(', ') || 'None detected'}</dd>
                  <dt>Opaque Secret Refs</dt>
                  <dd className="mono">
                    {selectedProject.secret_refs.length > 0
                      ? selectedProject.secret_refs.join(', ')
                      : 'None configured (secret management deferred)'}
                  </dd>
                </dl>

                <div className="actions">
                  {client.onboardProjectHarness && (
                    <button
                      type="button"
                      onClick={() => void handleOnboardHarness(selectedProject.project_id)}
                    >
                      Onboard Harness
                    </button>
                  )}
                  {client.selectActiveProject && (
                    <button
                      type="button"
                      onClick={() => void handleSelectActiveProject(selectedProject.project_id)}
                    >
                      {execConfig?.is_active_selected ? 'Active Project ✓' : 'Set Active Project'}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => void handleScanHarness(selectedProject.project_id)}
                  >
                    Scan Harness
                  </button>
                  {selectedProject.status === 'Active' ? (
                    <button
                      type="button"
                      onClick={() => setConfirmArchiveId(selectedProject.project_id)}
                    >
                      Archive Project
                    </button>
                  ) : (
                    <button
                      type="button"
                      onClick={() => void handleReactivateProject(selectedProject.project_id)}
                    >
                      Reactivate Project
                    </button>
                  )}
                </div>

                {client.updateProjectExecutionConfig && (
                  <>
                    <hr />
                    <h3>Execution Config (Personal MVP Local CLI &amp; Test Runner)</h3>
                    <p className="small muted">
                      Git Repo: {execConfig?.is_git_repo ? `Yes (${execConfig.git_default_branch ?? 'HEAD'})` : 'Non-Git'} · Push: Disabled (Local Commit Only)
                    </p>
                    <form onSubmit={(e) => void handleSaveExecConfig(e)} className="form">
                      <label>
                        Agent CLI Executable (e.g. agy or path to local CLI)
                        <input
                          value={agentExeDraft}
                          onChange={(e) => setAgentExeDraft(e.target.value)}
                          placeholder="agy"
                        />
                      </label>
                      <div className="grid-2-compact">
                        <label>
                          Agent Args (space-separated)
                          <input
                            value={agentArgsDraft}
                            onChange={(e) => setAgentArgsDraft(e.target.value)}
                            placeholder="run --non-interactive"
                          />
                        </label>
                        <label>
                          Agent Timeout (secs)
                          <input
                            type="number"
                            min={1}
                            max={3600}
                            value={agentTimeoutDraft}
                            onChange={(e) => setAgentTimeoutDraft(Number(e.target.value))}
                          />
                        </label>
                      </div>
                      <label>
                        Test Runner Executable (e.g. cargo, npm, pytest)
                        <input
                          value={testExeDraft}
                          onChange={(e) => setTestExeDraft(e.target.value)}
                          placeholder="cargo"
                        />
                      </label>
                      <div className="grid-2-compact">
                        <label>
                          Test Args (space-separated)
                          <input
                            value={testArgsDraft}
                            onChange={(e) => setTestArgsDraft(e.target.value)}
                            placeholder="test --locked --offline"
                          />
                        </label>
                        <label>
                          Test Timeout (secs)
                          <input
                            type="number"
                            min={1}
                            max={3600}
                            value={testTimeoutDraft}
                            onChange={(e) => setTestTimeoutDraft(Number(e.target.value))}
                          />
                        </label>
                      </div>
                      <button type="submit">Save Execution Config</button>
                    </form>
                  </>
                )}

                {confirmArchiveId === selectedProject.project_id && (
                  <div className="confirm-box" role="region" aria-label="Archive Confirmation">
                    <p>
                      Archiving disables new changes while preserving all snapshots, approvals, and
                      audit history. Proceed?
                    </p>
                    <button
                      type="button"
                      onClick={() => void handleArchiveProject(selectedProject.project_id)}
                    >
                      Confirm Archive
                    </button>
                    <button type="button" onClick={() => setConfirmArchiveId(null)}>
                      Cancel
                    </button>
                  </div>
                )}
              </div>
            )}
          </section>
        </main>
      )}

      {activeTab === 'harness' && (
        <main className="grid-2">
          <section className="card">
            <div className="row-between">
              <h2>Harness Overview & Artifacts</h2>
              {selectedProjectId && (
                <div className="actions">
                  <button type="button" onClick={() => void handleScanHarness(selectedProjectId)}>
                    Scan
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      void client
                        .validateHarness(selectedProjectId)
                        .then((v) => {
                          setBannerNotice(`Baseline validation: ${v.status}`);
                          return refreshProjectDetails(selectedProjectId);
                        })
                        .catch((e) => setBannerError(formatBackendError(e)))
                    }
                  >
                    Validate
                  </button>
                </div>
              )}
            </div>

            {overview && (
              <div className="small muted">
                Manifest: {overview.manifest_present ? `v${overview.manifest_version}` : 'Missing'} ·
                Validation: <strong>{overview.latest_validation_status ?? 'Not Run'}</strong> · Total:{' '}
                {overview.artifact_counts.total} (Policy {overview.artifact_counts.policy}, Validator{' '}
                {overview.artifact_counts.validator}, Skill {overview.artifact_counts.skill}, Doc{' '}
                {overview.artifact_counts.reference_doc})
              </div>
            )}

            {overview && overview.diagnostics.length > 0 && (
              <div className="diag-box">
                <h3>Diagnostics</h3>
                <ul>
                  {overview.diagnostics.map((d, idx) => (
                    <li key={`${d.code}-${idx}`}>
                      <strong>[{d.severity}] {d.code}</strong>{' '}
                      {d.path ? `(${d.path}${d.line ? `:${d.line}` : ''}) ` : ''}
                      {d.message}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            <ul className="list">
              {artifacts.map((a) => (
                <li key={a.artifact_id} className="list-item">
                  <button
                    type="button"
                    className="link-btn"
                    onClick={() =>
                      selectedProjectId && void handleSelectArtifact(selectedProjectId, a.relative_path)
                    }
                  >
                    <span className="badge">{a.kind}</span>
                    <span className="badge">{a.protection_level}</span>
                    <span className="mono">{a.relative_path}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>

          <section className="card">
            <h2>Artifact Inspector & Governed Edit</h2>
            {!selectedArtifact ? (
              <p className="muted">Select an artifact to inspect raw source, metadata, and diagnostics.</p>
            ) : (
              <div>
                <div className="small mono">
                  {selectedArtifact.summary.relative_path} · sha256:
                  {selectedArtifact.summary.content_sha256.slice(0, 16)} ·{' '}
                  {selectedArtifact.drifted ? 'DRIFT DETECTED' : 'Synced'}
                </div>
                {selectedArtifact.diagnostics.length > 0 && (
                  <ul className="diag-box">
                    {selectedArtifact.diagnostics.map((d, idx) => (
                      <li key={idx}>
                        [{d.severity}] {d.code}: {d.message}
                      </li>
                    ))}
                  </ul>
                )}
                <label>
                  Source Text (edits create a governed ChangeRequest — never written directly)
                  <textarea
                    rows={12}
                    className="mono"
                    value={editDraft}
                    onChange={(e) => setEditDraft(e.target.value)}
                  />
                </label>
                <button type="button" onClick={() => void handleProposeArtifactEdit()}>
                  Propose Edit as Change Request
                </button>
              </div>
            )}
          </section>
        </main>
      )}

      {activeTab === 'changes' && (
        <main className="grid-2">
          <section className="card">
            <h2>Natural-Language Change Request</h2>
            <p className="small muted">
              Honest Planner Notice: Natural-language requests are stored and planned via Manual or
              Imported structured plans in Mission 02 until the Agent Runtime arrives in Mission 03/04.
            </p>
            <form onSubmit={(e) => void handleCreateNlRequest(e)} className="form">
              <label>
                Change Request Description
                <textarea
                  rows={3}
                  value={nlPrompt}
                  onChange={(e) => setNlPrompt(e.target.value)}
                  placeholder="Describe the Harness change you want to govern..."
                  required
                />
              </label>
              <button type="submit" disabled={!selectedProjectId}>
                Submit Change Request
              </button>
            </form>

            <h3>Change Requests</h3>
            <ul className="list">
              {changes.map((c) => (
                <li
                  key={c.change_id}
                  className={
                    selectedChange?.summary.change_id === c.change_id
                      ? 'list-item selected'
                      : 'list-item'
                  }
                >
                  <button
                    type="button"
                    className="link-btn"
                    onClick={() => void handleSelectChange(c.change_id)}
                  >
                    <strong>{c.status}</strong>
                    <span className="badge">Plan: {c.plan_origin}</span>
                    <span>{c.prompt_or_summary}</span>
                  </button>
                </li>
              ))}
            </ul>

            {recovery && recovery.candidates.length > 0 && (
              <div className="diag-box">
                <h3>Recovery Candidates ({recovery.candidates.length})</h3>
                {recovery.candidates.map((cand) => (
                  <div key={cand.change_id} className="row-between">
                    <span>
                      {cand.change_id} ({cand.status}, intervention={String(cand.requires_intervention)})
                    </span>
                    <button type="button" onClick={() => void handleRecoverChange(cand.change_id)}>
                      Run Recovery
                    </button>
                  </div>
                ))}
              </div>
            )}

            <h3>Audit Trail</h3>
            <ul className="list small">
              {auditEvents.slice(0, 10).map((ev) => (
                <li key={ev.audit_seq}>
                  #{ev.audit_seq} [{ev.action}] {ev.target_ref} → {ev.outcome} ({ev.actor})
                </li>
              ))}
            </ul>
          </section>

          <section className="card">
            <h2>Plan, Diff, Validation, Approval & Apply</h2>
            {!selectedChange ? (
              <p className="muted">Select or create a Change Request to manage its governance lifecycle.</p>
            ) : (
              <div>
                <dl className="kv small">
                  <dt>Change ID</dt>
                  <dd className="mono">{selectedChange.summary.change_id}</dd>
                  <dt>Status</dt>
                  <dd><strong>{selectedChange.summary.status}</strong></dd>
                  <dt>Plan Origin</dt>
                  <dd>
                    {selectedChange.summary.plan_origin} (v{selectedChange.summary.plan_version})
                  </dd>
                  <dt>Plan Hash</dt>
                  <dd className="mono">{selectedChange.summary.plan_hash ?? 'Not planned'}</dd>
                  <dt>Validation</dt>
                  <dd>{selectedChange.summary.validation_status ?? 'Not validated'}</dd>
                  <dt>Approval Mode</dt>
                  <dd>{selectedChange.summary.approval_mode}</dd>
                </dl>

                {['Requested', 'Planned', 'ValidationFailed', 'StaleConflict'].includes(
                  selectedChange.summary.status,
                ) && (
                  <form onSubmit={(e) => void handleAttachManualPlan(e)} className="form">
                    <h3>Manual Plan Operation</h3>
                    <label>
                      Project-Relative Path
                      <input value={planPath} onChange={(e) => setPlanPath(e.target.value)} required />
                    </label>
                    <label>
                      Operation
                      <select
                        value={planOp}
                        onChange={(e) => setPlanOp(e.target.value as ChangeOperationKind)}
                      >
                        <option value="Create">Create</option>
                        <option value="Modify">Modify</option>
                        <option value="Delete">Delete</option>
                      </select>
                    </label>
                    {planOp !== 'Delete' && (
                      <label>
                        Proposed Content
                        <textarea
                          rows={5}
                          className="mono"
                          value={planContent}
                          onChange={(e) => setPlanContent(e.target.value)}
                        />
                      </label>
                    )}
                    <label>
                      Rationale
                      <input
                        value={planRationale}
                        onChange={(e) => setPlanRationale(e.target.value)}
                        required
                      />
                    </label>
                    <button type="submit">Save Manual Plan</button>
                  </form>
                )}

                {selectedDiff && (
                  <div>
                    <h3>Diff ({selectedDiff.files.length} file(s))</h3>
                    {selectedDiff.files.map((f) => (
                      <div key={f.seq_order} className="diff-block">
                        <div className="small mono">
                          [{f.operation}] {f.relative_path} {f.is_protected ? '(PROTECTED)' : ''}
                        </div>
                        <pre className="diff-pre">{f.unified_diff}</pre>
                      </div>
                    ))}
                  </div>
                )}

                {selectedChange.latest_validation && (
                  <div className="diag-box">
                    <h3>Validation Report: {selectedChange.latest_validation.status}</h3>
                    {selectedChange.latest_validation.diagnostics.length === 0 ? (
                      <p className="small">No violations detected.</p>
                    ) : (
                      <ul>
                        {selectedChange.latest_validation.diagnostics.map((d, idx) => (
                          <li key={idx}>
                            [{d.severity}] {d.code}: {d.message}
                          </li>
                        ))}
                      </ul>
                    )}
                  </div>
                )}

                <div className="actions">
                  <button
                    type="button"
                    disabled={!selectedChange.summary.plan_hash}
                    onClick={() => void handleValidateChange()}
                  >
                    Validate Proposed Change
                  </button>
                </div>

                <div className="approval-box">
                  <h3>Approval Gate (REV-02: GrantApproval / DenyApproval)</h3>
                  <label>
                    Approval Rationale
                    <input
                      value={approvalRationale}
                      onChange={(e) => setApprovalRationale(e.target.value)}
                    />
                  </label>
                  <div className="actions">
                    <button
                      type="button"
                      disabled={!canGrantApproval}
                      onClick={() => void handleGrantApproval()}
                    >
                      GrantApproval
                    </button>
                    <button
                      type="button"
                      disabled={!pendingApproval}
                      onClick={() => void handleDenyApproval()}
                    >
                      DenyApproval
                    </button>
                    <button
                      type="button"
                      disabled={!canApplyChange}
                      onClick={() => void handleApplyChange()}
                    >
                      Apply Approved Change
                    </button>
                  </div>
                </div>

                {lastApply && lastApply.change_id === selectedChange.summary.change_id && (
                  <div className="banner notice">
                    Apply Result: {lastApply.status} (applied: {lastApply.applied_count}, rolled
                    back: {lastApply.rolled_back_count})
                  </div>
                )}

                {selectedChange.summary.status === 'Applied' && (
                  <div className="approval-box">
                    <h3>Governed Rollback (REV-10)</h3>
                    <label>
                      Rollback Rationale
                      <input
                        value={rollbackRationale}
                        onChange={(e) => setRollbackRationale(e.target.value)}
                      />
                    </label>
                    <button type="button" onClick={() => void handleCreateRollback()}>
                      Create Rollback Change Request
                    </button>
                  </div>
                )}
              </div>
            )}
          </section>
        </main>
      )}

      {activeTab === 'loop' && (
        <LoopWorkspace
          client={client}
          selectedProject={selectedProject}
          onNotice={setBannerNotice}
          onError={setBannerError}
        />
      )}

      {activeTab === 'graphs' && (
        <GraphStudioWorkspace
          client={client}
          selectedProject={selectedProject}
          onNotice={setBannerNotice}
          onError={setBannerError}
        />
      )}

      {activeTab === 'catalog' && (
        <CatalogWorkspace
          client={client}
          selectedProject={selectedProject}
          onNotice={setBannerNotice}
          onError={setBannerError}
        />
      )}
    </div>
  );
}
