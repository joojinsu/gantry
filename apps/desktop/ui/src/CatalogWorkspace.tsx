import { useCallback, useEffect, useState } from 'react';
import { formatBackendError, type GantryApiClient } from './api';
import type {
  ProjectRecord,
  ProviderProfileRecord,
  ProviderValidationResult,
  ToolRecord,
} from './types';

interface CatalogWorkspaceProps {
  client: GantryApiClient;
  selectedProject: ProjectRecord | null;
  onNotice: (msg: string | null) => void;
  onError: (msg: string | null) => void;
}

export function CatalogWorkspace({
  client,
  selectedProject,
  onNotice,
  onError,
}: CatalogWorkspaceProps) {
  const [tools, setTools] = useState<ToolRecord[]>([]);
  const [selectedTool, setSelectedTool] = useState<ToolRecord | null>(null);
  const [toggleRationale, setToggleRationale] = useState<string>(
    'Operator catalog availability update',
  );

  const [providers, setProviders] = useState<ProviderProfileRecord[]>([]);
  const [selectedProvider, setSelectedProvider] = useState<ProviderProfileRecord | null>(null);
  const [providerValidation, setProviderValidation] = useState<ProviderValidationResult | null>(
    null,
  );

  const projectId = selectedProject?.project_id ?? undefined;

  const refreshCatalog = useCallback(async () => {
    try {
      const [toolList, provList] = await Promise.all([
        client.listTools ? client.listTools(projectId) : Promise.resolve([]),
        client.listProviderProfiles
          ? client.listProviderProfiles(projectId)
          : Promise.resolve([]),
      ]);
      setTools(toolList);
      setProviders(provList);
      setSelectedTool((prev) =>
        prev
          ? (toolList.find((t) => t.tool_id === prev.tool_id && t.version === prev.version) ??
            toolList[0] ??
            null)
          : (toolList[0] ?? null),
      );
      setSelectedProvider((prev) =>
        prev
          ? (provList.find((p) => p.profile_id === prev.profile_id) ?? provList[0] ?? null)
          : (provList[0] ?? null),
      );
    } catch (err) {
      onError(formatBackendError(err));
    }
  }, [client, projectId, onError]);

  useEffect(() => {
    void refreshCatalog();
  }, [refreshCatalog]);

  const handleToggleTool = async (tool: ToolRecord) => {
    if (!client.setToolAvailability) return;
    onError(null);
    const nextAvailability = tool.availability === 'Enabled' ? 'Disabled' : 'Enabled';
    try {
      const updated = await client.setToolAvailability({
        tool_id: tool.tool_id,
        version: tool.version,
        project_id: tool.project_id,
        availability: nextAvailability,
        rationale: toggleRationale,
      });
      setSelectedTool(updated);
      onNotice(`Tool ${updated.tool_id}@${updated.version} is now ${updated.availability}`);
      await refreshCatalog();
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  const handleValidateProvider = async (profileId: string) => {
    if (!client.validateProviderProfile) return;
    onError(null);
    try {
      const res = await client.validateProviderProfile(profileId, projectId);
      setProviderValidation(res);
      onNotice(
        `Provider profile '${res.profile_id}' validation: ${res.valid ? 'VALID' : 'INVALID'}`,
      );
    } catch (err) {
      onError(formatBackendError(err));
    }
  };

  return (
    <main className="grid-two">
      <section className="panel">
        <div className="list-item-header">
          <h2>Tool Registry ({tools.length})</h2>
          <button type="button" onClick={() => void refreshCatalog()}>
            Refresh Catalog
          </button>
        </div>
        <p className="muted">
          Typed, permission-gated tools. Unrestricted shell, script, and network tools are disabled
          by policy.
        </p>

        <div className="list">
          {tools.map((t) => (
            <div
              key={`${t.tool_id}@${t.version}`}
              className={
                selectedTool?.tool_id === t.tool_id && selectedTool?.version === t.version
                  ? 'list-item selected'
                  : 'list-item'
              }
            >
              <div className="list-item-header">
                <strong>
                  {t.tool_id}@{t.version}
                </strong>
                <span className={`badge ${t.availability === 'Enabled' ? 'ok' : 'warn'}`}>
                  {t.availability}
                </span>
              </div>
              <p className="meta">
                {t.side_effect_class} · {t.is_idempotent ? 'Idempotent' : 'Non-Idempotent'} ·
                perms: [{t.required_permissions.join(', ') || 'none'}]
              </p>
              <button type="button" onClick={() => setSelectedTool(t)}>
                Inspect Tool
              </button>
            </div>
          ))}
        </div>

        {selectedTool && (
          <div className="detail-card">
            <h3>
              {selectedTool.display_name} ({selectedTool.tool_id}@{selectedTool.version})
            </h3>
            <p className="muted">{selectedTool.description}</p>
            <dl className="kv">
              <dt>Side Effect Class</dt>
              <dd>{selectedTool.side_effect_class}</dd>
              <dt>Idempotent</dt>
              <dd>{selectedTool.is_idempotent ? 'Yes (Safe Replay)' : 'No (NeedsIntervention on crash)'}</dd>
              <dt>Required Permissions</dt>
              <dd>{selectedTool.required_permissions.join(', ') || 'None (Read-only default)'}</dd>
              <dt>Capabilities</dt>
              <dd>{selectedTool.capabilities.join(', ') || 'None'}</dd>
              <dt>Timeout / Max Output</dt>
              <dd>
                {selectedTool.timeout_ms}ms / {selectedTool.max_output_bytes} bytes
              </dd>
            </dl>
            <h4>Input Schema</h4>
            <pre className="source-view">{JSON.stringify(selectedTool.input_schema, null, 2)}</pre>
            <h4>Output Schema</h4>
            <pre className="source-view">
              {JSON.stringify(selectedTool.output_schema, null, 2)}
            </pre>

            <label>
              Availability Change Rationale
              <input
                aria-label="Tool Availability Rationale"
                value={toggleRationale}
                onChange={(e) => setToggleRationale(e.target.value)}
              />
            </label>
            <div className="actions">
              <button type="button" onClick={() => void handleToggleTool(selectedTool)}>
                {selectedTool.availability === 'Enabled' ? 'Disable Tool' : 'Enable Tool'}
              </button>
            </div>
          </div>
        )}
      </section>

      <section className="panel">
        <h2>Agent Provider &amp; Model Profiles ({providers.length})</h2>
        <p className="muted">
          Provider-neutral contracts (offline deterministic mock runtime in Mission 03). Secret
          references are displayed masked/opaque only — raw credentials are never persisted or
          exposed.
        </p>

        <div className="list">
          {providers.map((p) => (
            <div
              key={p.profile_id}
              className={
                selectedProvider?.profile_id === p.profile_id ? 'list-item selected' : 'list-item'
              }
            >
              <div className="list-item-header">
                <strong>{p.profile_id}</strong>
                <span className={`badge ${p.availability === 'Enabled' ? 'ok' : 'warn'}`}>
                  {p.availability}
                </span>
              </div>
              <p className="meta">
                {p.provider_kind} · model: <code>{p.model_id}</code> · secret:{' '}
                <span className="mono">
                  {p.has_secret_ref ? (p.secret_ref_masked ?? 'configured (masked)') : 'none'}
                </span>
              </p>
              <button type="button" onClick={() => setSelectedProvider(p)}>
                Inspect Profile
              </button>
            </div>
          ))}
        </div>

        {selectedProvider && (
          <div className="detail-card">
            <h3>{selectedProvider.display_name}</h3>
            <dl className="kv">
              <dt>Profile ID</dt>
              <dd className="mono">{selectedProvider.profile_id}</dd>
              <dt>Provider</dt>
              <dd>
                {selectedProvider.provider_id} ({selectedProvider.provider_kind} v
                {selectedProvider.provider_version})
              </dd>
              <dt>Model ID</dt>
              <dd className="mono">{selectedProvider.model_id}</dd>
              <dt>Secret Reference (Masked)</dt>
              <dd className="mono">
                {selectedProvider.has_secret_ref
                  ? (selectedProvider.secret_ref_masked ?? 'configured (opaque)')
                  : 'None (Local/Mock)'}
              </dd>
              <dt>Context / Output Tokens</dt>
              <dd>
                {selectedProvider.capabilities.max_context_tokens} /{' '}
                {selectedProvider.capabilities.max_output_tokens}
              </dd>
              <dt>Capabilities</dt>
              <dd>
                Tool Calling: {selectedProvider.capabilities.supports_tool_calling ? 'Yes' : 'No'} ·
                Structured Output:{' '}
                {selectedProvider.capabilities.supports_structured_output ? 'Yes' : 'No'} ·
                Streaming: {selectedProvider.capabilities.supports_streaming ? 'Yes' : 'No'}
              </dd>
            </dl>
            <div className="actions">
              <button
                type="button"
                onClick={() => void handleValidateProvider(selectedProvider.profile_id)}
              >
                Validate Configuration
              </button>
            </div>
            {providerValidation && providerValidation.profile_id === selectedProvider.profile_id && (
              <div className="approval-box">
                <strong>
                  Validation Status: {providerValidation.valid ? 'VALID' : 'INVALID'}
                </strong>
                {providerValidation.diagnostics.length > 0 && (
                  <ul className="diag-list">
                    {providerValidation.diagnostics.map((d, idx) => (
                      <li key={`${d.code}-${idx}`} className={`diag-${d.severity.toLowerCase()}`}>
                        <strong>[{d.code}]</strong> {d.message}
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}
          </div>
        )}
      </section>
    </main>
  );
}
