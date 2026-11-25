import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { PlatformInfo, StorageStatus } from './types';

type LoadState =
  | { kind: 'loading' }
  | { kind: 'ready'; info: PlatformInfo; storage: StorageStatus }
  | { kind: 'error'; message: string };

export function App() {
  const [state, setState] = useState<LoadState>({ kind: 'loading' });

  const loadFoundationStatus = async () => {
    setState({ kind: 'loading' });
    try {
      const [info, storage] = await Promise.all([
        invoke<PlatformInfo>('get_platform_info'),
        invoke<StorageStatus>('get_storage_status'),
      ]);
      setState({ kind: 'ready', info, storage });
    } catch (err) {
      const detail =
        typeof err === 'string'
          ? err
          : err instanceof Error
            ? err.message
            : JSON.stringify(err);
      setState({
        kind: 'error',
        message: `Unable to reach Gantry Tauri backend (run inside Tauri desktop shell): ${detail}`,
      });
    }
  };

  useEffect(() => {
    void loadFoundationStatus();
  }, []);

  return (
    <main className="shell">
      <header className="header">
        <h1>Gantry Engineering Platform</h1>
        <p className="subtitle">Mission 01 — Thin Desktop Shell over Shared Rust Application Core</p>
      </header>

      {state.kind === 'loading' && (
        <section className="card" aria-busy="true">
          <p>Connecting to Gantry Rust Application layer...</p>
        </section>
      )}

      {state.kind === 'error' && (
        <section className="card error" role="alert">
          <h2>Startup / Backend Connection Error</h2>
          <p>{state.message}</p>
          <button type="button" onClick={() => void loadFoundationStatus()}>
            Retry
          </button>
        </section>
      )}

      {state.kind === 'ready' && (
        <div className="grid">
          <section className="card">
            <h2>Platform Info</h2>
            <dl>
              <dt>Product</dt>
              <dd>{state.info.product_name}</dd>
              <dt>Version</dt>
              <dd>{state.info.version}</dd>
              <dt>Package Prefix</dt>
              <dd>{state.info.package_prefix}</dd>
              <dt>Execution Mode</dt>
              <dd>{state.info.execution_mode}</dd>
              <dt>Canonical Tables</dt>
              <dd>{state.info.canonical_table_count}</dd>
            </dl>
          </section>

          <section className="card">
            <h2>SQLite Storage Status</h2>
            <dl>
              <dt>Driver</dt>
              <dd>{state.storage.driver}</dd>
              <dt>Database Path</dt>
              <dd className="mono">{state.storage.database_path}</dd>
              <dt>Journal Mode</dt>
              <dd>{state.storage.journal_mode.toUpperCase()}</dd>
              <dt>Foreign Keys</dt>
              <dd>{state.storage.foreign_keys_enabled ? 'ON' : 'OFF'}</dd>
              <dt>Quick Check</dt>
              <dd>{state.storage.quick_check_ok ? 'OK' : 'FAILED'}</dd>
              <dt>Tables</dt>
              <dd>
                {state.storage.canonical_tables_present} / {state.storage.canonical_tables_expected}
              </dd>
              <dt>Applied Migrations</dt>
              <dd>
                {state.storage.applied_migrations
                  .map((m) => `v${m.version} (${m.name})`)
                  .join(', ')}
              </dd>
            </dl>
          </section>
        </div>
      )}
    </main>
  );
}
