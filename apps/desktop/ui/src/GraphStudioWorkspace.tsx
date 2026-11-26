import { useCallback, useEffect, useState } from 'react';
import { formatBackendError, type GantryApiClient } from './api';
import type {
  EventEnvelope,
  GraphDefinitionDetail,
  GraphDefinitionSummary,
  GraphRecoveryInspection,
  GraphRunDetail,
  GraphRunSummary,
  GraphValidationResult,
  ProjectRecord,
} from './types';

const SAMPLE_GRAPH_JSON = JSON.stringify(
  {
    schema_version: 1,
    graph_id: 'demo-workflow',
    name: 'Demo Verification Graph',
    version: '1.0.0',
    description: 'Echo tool followed by authoritative ValidatorNode',
    inputs: [{ name: 'message', value_type: 'String', required: true }],
    outputs: [{ name: 'result', value_type: 'Object', required: false }],
    budget: {
      max_tokens: 10000,
      max_steps: 20,
      max_elapsed_ms: 60000,
      max_parallelism: 2,
      max_total_loop_iterations: 10,
    },
    nodes: [
      {
        node_id: 'echo_step',
        display_name: 'Echo Input',
        node_type: 'ToolNode',
        config: {
          kind: 'Tool',
          tool_id: 'gantry.echo',
          tool_version: '1.0.0',
          input_mapping: { message: '$.inputs.message' },
        },
      },
      {
        node_id: 'validate_step',
        display_name: 'Authoritative Validator',
        node_type: 'ValidatorNode',
        config: {
          kind: 'Validator',
          validator_id: 'schema_check',
          include_harness_files: false,
        },
      },
    ],
    edges: [
      {
        edge_id: 'e_echo_to_val',
        from_node: 'echo_step',
        from_port: 'out',
        to_node: 'validate_step',
        to_port: 'in',
        kind: { kind: 'Control' },
      },
    ],
  },
  null,
  2,
);

interface GraphStudioProps {
  client: GantryApiClient;
  selectedProject: ProjectRecord | null;
  onNotice: (msg: string | null) => void;
  onError: (msg: string | null) => void;
}

export function GraphStudioWorkspace({
  client,
  selectedProject,
  onNotice,
  onError,
}: GraphStudioProps) {
  const [graphs, setGraphs] = useState<GraphDefinitionSummary[]>([]);
  const [selectedGraph, setSelectedGraph] = useState<GraphDefinitionDetail | null>(null);
  const [editorJson, setEditorJson] = useState<string>(SAMPLE_GRAPH_JSON);
  const [validation, setValidation] = useState<GraphValidationResult | null>(null);

  const [runs, setRuns] = useState<GraphRunSummary[]>([]);
  const [selectedRun, setSelectedRun] = useState<GraphRunDetail | null>(null);
  const [recovery, setRecovery] = useState<GraphRecoveryInspection | null>(null);
  const [events, setEvents] = useState<EventEnvelope[]>([]);
  const [cursorSeq, setCursorSeq] = useState<number>(0);

  const [inputsJson, setInputsJson] = useState<string>('{"message":"hello from Graph Studio"}');
  const [permissionsCsv, setPermissionsCsv] = useState<string>('harness:read');
  const [approvalRationale, setApprovalRationale] = useState<string>(
    'Verified node context and hash-bound approval',
  );
  const [interventionResolution, setInterventionResolution] = useState<string>('');

  const projectId = selectedProject?.project_id ?? null;

  const refreshGraphWorkspace = useCallback(
    async (pid: string, afterSeq = 0) => {
      try {
        const [gList, rList, rec, polled] = await Promise.all([
          client.listGraphDefinitions ? client.listGraphDefinitions(pid) : Promise.resolve([]),
          client.listGraphRuns ? client.listGraphRuns(pid) : Promise.resolve([]),
          client.inspectGraphRecovery
            ? client.inspectGraphRecovery(pid)
            : Promise.resolve({ candidates: [] }),
          client.pollEvents
            ? client.pollEvents(pid, afterSeq, 50)
            : Promise.resolve({ after_seq: 0, latest_seq: 0, events: [], resync_required: false }),
        ]);
        setGraphs(gList);
        setRuns(rList);
        setRecovery(rec);
        setCursorSeq(polled.latest_seq);
        if (afterSeq === 0) {
          setEvents(polled.events);
        } else if (polled.events.length > 0) {
          setEvents((prev) => {
            const seen = new Set(prev.map((e) => e.event_seq));
            const merged = [...prev, ...polled.events.filter((e) => !seen.has(e.event_seq))];
            return merged.slice(-100);
          });
        }
      } catch (err) {
        onError(formatBackendError(err));
      }
    },
    [client, onError],
  );

  useEffect(() => {
    if (projectId) {
      void refreshGraphWorkspace(projectId, 0);
    } else {
      setGraphs([]);
      setRuns([]);
      setSelectedRun(null);
      setEvents([]);
      setCursorSeq(0);
    }
  }, [projectId, refreshGraphWorkspace]);

  const handleSelectGraph = async (relativePath: string) => {
    if (!projectId || !client.getGraphDefinition) return;
    onError(null);
    try {
      const detail = await client.getGraphDefinition(projectId, relativePath);
      setSelectedGraph(detail);
      setEditorJson(detail.raw_json);
      setValidation({
        project_id: projectId,
        source_path: detail.relative_path,
        status: detail.status,
        diagnostics: detail.diagnostics,
        plan: detail.plan,
      });
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleValidateGraph = async () => {
    if (!projectId || !client.validateGraphDefinition) return;
    onError(null);
    try {
      const res = await client.validateGraphDefinition({
        project_id: projectId,
        relative_path: selectedGraph?.relative_path ?? null,
        raw_json: editorJson,
        enforce_catalog: true,
      });
      setValidation(res);
      onNotice(`Graph compile status: ${res.status} (${res.diagnostics.length} diagnostic(s))`);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleStartRun = async () => {
    if (!projectId || !client.startGraphRun) return;
    onError(null);
    let parsedInputs: Record<string, unknown>;
    try {
      parsedInputs = JSON.parse(inputsJson) as Record<string, unknown>;
    } catch (err) {
      onError(`Invalid JSON inputs: ${String(err)}`);
      return;
    }
    const perms = permissionsCsv
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    try {
      const detail = await client.startGraphRun({
        project_id: projectId,
        relative_path: selectedGraph?.relative_path ?? null,
        raw_json: editorJson,
        inputs: parsedInputs,
        granted_permissions: perms,
      });
      setSelectedRun(detail);
      onNotice(
        `Run ${detail.run.run_id} finished/paused with status=${detail.run.status} (digest=${detail.run.definition_digest.slice(0, 19)}...)`,
      );
      await refreshGraphWorkspace(projectId, cursorSeq);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleSelectRun = async (runId: string) => {
    if (!client.getGraphRun) return;
    onError(null);
    try {
      const detail = await client.getGraphRun(runId);
      setSelectedRun(detail);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleCancelRun = async () => {
    if (!selectedRun || !client.cancelGraphRun || !projectId) return;
    onError(null);
    try {
      const updated = await client.cancelGraphRun(selectedRun.run.run_id);
      setSelectedRun(updated);
      onNotice(`Run ${updated.run.run_id} cancelled`);
      await refreshGraphWorkspace(projectId, cursorSeq);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleResumeRun = async () => {
    if (!selectedRun || !client.resumeGraphRun || !projectId) return;
    onError(null);
    const perms = permissionsCsv
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    try {
      const updated = await client.resumeGraphRun({
        run_id: selectedRun.run.run_id,
        granted_permissions: perms,
        intervention_resolution:
          selectedRun.run.status === 'NeedsIntervention' ? interventionResolution : null,
      });
      setSelectedRun(updated);
      onNotice(`Resumed run ${updated.run.run_id}: status=${updated.run.status}`);
      await refreshGraphWorkspace(projectId, cursorSeq);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleRecoverRun = async (runId: string) => {
    if (!client.recoverGraphRun || !projectId) return;
    onError(null);
    const perms = permissionsCsv
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    try {
      const updated = await client.recoverGraphRun(runId, perms);
      setSelectedRun(updated);
      onNotice(`Recovered run ${updated.run.run_id}: status=${updated.run.status}`);
      await refreshGraphWorkspace(projectId, cursorSeq);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const pendingRunApproval =
    selectedRun?.approvals.find((a) => a.status === 'Pending') ?? null;

  const handleGrantRunApproval = async () => {
    if (!pendingRunApproval || !selectedRun || !projectId) return;
    onError(null);
    try {
      await client.grantApproval({
        approval_id: pendingRunApproval.approval_id,
        expected_bound_hash: pendingRunApproval.bound_hash,
        approval_mode: pendingRunApproval.approval_mode,
        rationale: approvalRationale,
      });
      onNotice(`Approval ${pendingRunApproval.approval_id} granted. Click Resume Run to continue.`);
      await handleSelectRun(selectedRun.run.run_id);
      await refreshGraphWorkspace(projectId, cursorSeq);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleDenyRunApproval = async () => {
    if (!pendingRunApproval || !selectedRun || !projectId) return;
    onError(null);
    try {
      await client.denyApproval({
        approval_id: pendingRunApproval.approval_id,
        expected_bound_hash: pendingRunApproval.bound_hash,
        rationale: approvalRationale,
      });
      onNotice(`Approval ${pendingRunApproval.approval_id} denied.`);
      await handleSelectRun(selectedRun.run.run_id);
      await refreshGraphWorkspace(projectId, cursorSeq);
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const parsedPreview = (() => {
    try {
      return JSON.parse(editorJson) as {
        nodes?: Array<{ node_id: string; display_name: string; node_type: string }>;
        edges?: Array<{
          edge_id: string;
          from_node: string;
          to_node: string;
          kind?: { kind?: string; branch?: string };
        }>;
      };
    } catch {
      return null;
    }
  })();

  if (!selectedProject) {
    return (
      <main className="panel">
        <h2>Graph Studio &amp; Runtime</h2>
        <p className="muted">Select or register a project first to inspect and run Graphs.</p>
      </main>
    );
  }

  return (
    <main className="grid-two">
      <section className="panel">
        <h2>Graph Studio — {selectedProject.name}</h2>
        <p className="muted">
          Canonical JSON definitions under <code>.gantry/graphs/*.json</code>. Static compilation
          never executes nodes.
        </p>

        <div className="list">
          {graphs.length === 0 ? (
            <p className="muted">
              No saved graph files found under <code>.gantry/graphs/</code>. You can validate or
              run the editor JSON below.
            </p>
          ) : (
            graphs.map((g) => (
              <div
                key={g.relative_path}
                className={
                  selectedGraph?.relative_path === g.relative_path ? 'list-item selected' : 'list-item'
                }
              >
                <div className="list-item-header">
                  <strong>{g.relative_path}</strong>
                  <span className={`badge ${g.status === 'Fail' ? 'warn' : 'ok'}`}>{g.status}</span>
                </div>
                <p className="meta">
                  {g.graph_id ?? 'invalid'}@{g.version ?? '?'} · {g.node_count} nodes ·{' '}
                  {g.edge_count} edges
                </p>
                <button type="button" onClick={() => void handleSelectGraph(g.relative_path)}>
                  Inspect
                </button>
              </div>
            ))
          )}
        </div>

        <hr />
        <h3>Graph Definition Editor (Canonical JSON)</h3>
        <textarea
          aria-label="Graph Definition JSON"
          rows={12}
          className="code-editor"
          value={editorJson}
          onChange={(e) => setEditorJson(e.target.value)}
        />
        <div className="actions">
          <button type="button" onClick={() => void handleValidateGraph()}>
            Validate Graph
          </button>
        </div>

        {validation && (
          <div className="approval-box">
            <h4>
              Static Compile Result:{' '}
              <span className={`badge ${validation.status === 'Fail' ? 'warn' : 'ok'}`}>
                {validation.status}
              </span>
            </h4>
            {validation.plan && (
              <dl className="kv">
                <dt>Graph</dt>
                <dd>
                  {validation.plan.graph_id}@{validation.plan.graph_version}
                </dd>
                <dt>Definition Digest</dt>
                <dd className="mono">{validation.plan.definition_digest}</dd>
                <dt>Plan Hash</dt>
                <dd className="mono">{validation.plan.compiled_plan_hash}</dd>
                <dt>Topological Order</dt>
                <dd className="mono">{validation.plan.topological_order.join(' → ')}</dd>
              </dl>
            )}
            {validation.diagnostics.length > 0 && (
              <ul className="diag-list">
                {validation.diagnostics.map((d, idx) => (
                  <li key={`${d.code}-${idx}`} className={`diag-${d.severity.toLowerCase()}`}>
                    <strong>[{d.code}]</strong> {d.message}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}

        {parsedPreview?.nodes && parsedPreview.nodes.length > 0 && (
          <div className="topology-box">
            <h4>Visual Topology ({parsedPreview.nodes.length} nodes)</h4>
            <div className="topology-grid">
              {parsedPreview.nodes.map((n) => (
                <div key={n.node_id} className="topology-node">
                  <span className="badge">{n.node_type}</span>
                  <strong>{n.node_id}</strong>
                  <span className="muted">{n.display_name}</span>
                </div>
              ))}
            </div>
            {parsedPreview.edges && parsedPreview.edges.length > 0 && (
              <ul className="edge-list">
                {parsedPreview.edges.map((e) => (
                  <li key={e.edge_id} className="mono">
                    {e.from_node} ──[{e.kind?.kind ?? 'Control'}
                    {e.kind?.branch ? `:${e.kind.branch}` : ''}]──▶ {e.to_node}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}

        <hr />
        <h3>Start Immutable Graph Run</h3>
        <label>
          Run Inputs (JSON Object)
          <textarea
            aria-label="Graph Run Inputs JSON"
            rows={3}
            value={inputsJson}
            onChange={(e) => setInputsJson(e.target.value)}
          />
        </label>
        <label>
          Granted Permissions (comma-separated)
          <input
            aria-label="Granted Permissions"
            value={permissionsCsv}
            onChange={(e) => setPermissionsCsv(e.target.value)}
          />
        </label>
        <div className="actions">
          <button type="button" onClick={() => void handleStartRun()}>
            Start Graph Run
          </button>
        </div>
      </section>

      <section className="panel">
        <div className="list-item-header">
          <h2>Graph Runs &amp; Live Monitor ({runs.length})</h2>
          <button
            type="button"
            onClick={() => void refreshGraphWorkspace(selectedProject.project_id, cursorSeq)}
          >
            Catch Up Events (seq &gt; {cursorSeq})
          </button>
        </div>

        {recovery && recovery.candidates.length > 0 && (
          <div className="banner error">
            <strong>Graph Recovery Detected ({recovery.candidates.length}):</strong>
            {recovery.candidates.map((c) => (
              <div key={c.run_id} className="recovery-row">
                <span>
                  {c.run_id} ({c.status} · {c.classification}): {c.reason}
                </span>
                <button type="button" onClick={() => void handleRecoverRun(c.run_id)}>
                  Recover Run
                </button>
              </div>
            ))}
          </div>
        )}

        <div className="list">
          {runs.length === 0 ? (
            <p className="muted">No graph runs recorded for this project yet.</p>
          ) : (
            runs.map((r) => (
              <div
                key={r.run_id}
                className={selectedRun?.run.run_id === r.run_id ? 'list-item selected' : 'list-item'}
              >
                <div className="list-item-header">
                  <strong>
                    {r.graph_id}@{r.graph_version}
                  </strong>
                  <span
                    className={`badge ${
                      r.status === 'Succeeded'
                        ? 'ok'
                        : r.status === 'WaitingApproval' || r.status === 'NeedsIntervention'
                          ? 'warn'
                          : ''
                    }`}
                  >
                    {r.status}
                  </span>
                </div>
                <p className="meta mono">
                  {r.run_id} · steps={r.usage.total_steps} · tokens={r.usage.total_tokens}
                </p>
                <button type="button" onClick={() => void handleSelectRun(r.run_id)}>
                  Inspect Trace
                </button>
              </div>
            ))
          )}
        </div>

        {selectedRun && (
          <div className="detail-card">
            <div className="list-item-header">
              <h3>Run {selectedRun.run.run_id}</h3>
              <span className="badge">{selectedRun.run.status}</span>
            </div>
            <dl className="kv">
              <dt>Pinned Snapshot Digest</dt>
              <dd className="mono">{selectedRun.run.definition_digest}</dd>
              <dt>Inputs Digest</dt>
              <dd className="mono">{selectedRun.inputs_digest}</dd>
              <dt>Budget Usage</dt>
              <dd>
                steps {selectedRun.run.usage.total_steps}/{selectedRun.budget.max_steps} · tokens{' '}
                {selectedRun.run.usage.total_tokens}/{selectedRun.budget.max_tokens} · loops{' '}
                {selectedRun.run.usage.total_loop_iterations}/
                {selectedRun.budget.max_total_loop_iterations}
              </dd>
              {selectedRun.run.error_code && (
                <>
                  <dt>Error</dt>
                  <dd className="diag-error">
                    [{selectedRun.run.error_code}] {selectedRun.run.error_message}
                  </dd>
                </>
              )}
              {selectedRun.run.intervention_reason && (
                <>
                  <dt>NeedsIntervention</dt>
                  <dd className="diag-error">{selectedRun.run.intervention_reason}</dd>
                </>
              )}
            </dl>

            <div className="actions">
              {!['Succeeded', 'Failed', 'Cancelled'].includes(selectedRun.run.status) && (
                <button type="button" onClick={() => void handleCancelRun()}>
                  Cancel Run
                </button>
              )}
              {(selectedRun.run.status === 'WaitingApproval' ||
                selectedRun.run.status === 'NeedsIntervention' ||
                selectedRun.run.status === 'Recovering') && (
                <button type="button" onClick={() => void handleResumeRun()}>
                  Resume Run
                </button>
              )}
            </div>

            {selectedRun.run.status === 'NeedsIntervention' && (
              <div className="approval-box">
                <h4>Operator Intervention Required (No Blind Replay)</h4>
                <label>
                  Intervention Resolution Note
                  <input
                    aria-label="Intervention Resolution"
                    value={interventionResolution}
                    onChange={(e) => setInterventionResolution(e.target.value)}
                    placeholder="Confirmed external side-effect state..."
                  />
                </label>
              </div>
            )}

            {pendingRunApproval && (
              <div className="approval-box">
                <h4>ApprovalGateNode Pending (Explicit Gate — No Auto-Approval)</h4>
                <p className="meta">
                  Scope: {pendingRunApproval.scope_summary} · Bound Hash:{' '}
                  <span className="mono">{pendingRunApproval.bound_hash.slice(0, 20)}...</span>
                </p>
                <label>
                  Approval Rationale
                  <input
                    aria-label="Graph Approval Rationale"
                    value={approvalRationale}
                    onChange={(e) => setApprovalRationale(e.target.value)}
                  />
                </label>
                <div className="actions">
                  <button type="button" onClick={() => void handleGrantRunApproval()}>
                    GrantApproval
                  </button>
                  <button type="button" onClick={() => void handleDenyRunApproval()}>
                    DenyApproval
                  </button>
                </div>
              </div>
            )}

            <h4>Node Executions ({selectedRun.node_executions.length})</h4>
            <ul className="diag-list">
              {selectedRun.node_executions.map((n) => (
                <li key={n.node_exec_id}>
                  <strong>{n.node_id}</strong> ({n.node_type}
                  {n.loop_path ? ` @ ${n.loop_path}` : ''}, attempt #{n.attempt}) —{' '}
                  <span className="badge">{n.status}</span>
                  {n.duration_ms != null ? ` ${n.duration_ms}ms` : ''}
                  {n.error_code ? ` [${n.error_code}: ${n.error_message}]` : ''}
                </li>
              ))}
            </ul>

            {selectedRun.tool_invocations.length > 0 && (
              <>
                <h4>Tool Invocations ({selectedRun.tool_invocations.length})</h4>
                <ul className="diag-list">
                  {selectedRun.tool_invocations.map((t) => (
                    <li key={t.invocation_id} className="mono">
                      {t.tool_id}@{t.tool_version} ({t.side_effect_class}, idempotent=
                      {String(t.is_idempotent)}) exit={String(t.exit_code)} args=
                      {t.args_summary_redacted}
                    </li>
                  ))}
                </ul>
              </>
            )}

            <p className="meta">
              Checkpoints: {selectedRun.checkpoints.length} · Journal Entries:{' '}
              {selectedRun.journal.length}
            </p>
          </div>
        )}

        <hr />
        <h3>Event Timeline (Cursor Synced, seq={cursorSeq})</h3>
        <div className="list">
          {events.length === 0 ? (
            <p className="muted">No events captured yet.</p>
          ) : (
            events
              .slice(-15)
              .reverse()
              .map((ev) => (
                <div key={ev.event_seq} className="list-item">
                  <div className="list-item-header">
                    <strong>
                      #{ev.event_seq} {ev.event_type}
                    </strong>
                    <span className="badge">{ev.category}</span>
                  </div>
                  <p className="meta mono">{ev.entity_ref}</p>
                </div>
              ))
          )}
        </div>
      </section>
    </main>
  );
}
