import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { App } from './App';
import type { GantryApiClient } from './api';
import type {
  ApplyStatusSummary,
  ChangePlanDiff,
  ChangeRequestDetail,
  ChangeRequestSummary,
  HarnessArtifactDetail,
  HarnessOverview,
  ProjectRecord,
} from './types';

afterEach(() => {
  cleanup();
});

function createMockClient(): GantryApiClient {
  const project: ProjectRecord = {
    project_id: 'prj_demo',
    name: 'Demo Repo',
    root_path: 'C:\\demo',
    display_root_path: 'C:\\demo',
    canonical_root_key: 'c:/demo',
    adapter_profile: 'rust-sqlite',
    description: 'Sample',
    status: 'Active',
    root_available: true,
    adapter_capabilities: ['toml-manifest'],
    secret_refs: ['keychain://gantry/ref'],
    last_scan_at: '2026-11-25T00:00:00.000Z',
    last_scan_status: 'Succeeded',
    last_snapshot_id: 'hsn_1',
    harness_health: 'Pass',
    created_at: '2026-11-25T00:00:00.000Z',
    updated_at: '2026-11-25T00:00:00.000Z',
  };

  let changeStatus: ChangeRequestSummary['status'] = 'PendingApproval';
  let changeOrigin: ChangeRequestSummary['origin'] = 'AiNaturalLanguage';

  const makeChangeDetail = (): ChangeRequestDetail => ({
    summary: {
      change_id: 'chg_1',
      project_id: 'prj_demo',
      base_snapshot_id: 'hsn_1',
      origin: changeOrigin,
      plan_origin: 'Manual',
      plan_version: 1,
      approval_mode: 'ExplicitGate',
      status: changeStatus,
      prompt_or_summary: 'Add security notes',
      plan_hash: 'sha256_plan_abc',
      validation_report_id: 'val_1',
      validation_status: 'Pass',
      rollback_source_change_id: null,
      requires_intervention: false,
      intervention_reason: null,
      correlation_id: 'cor_1',
      created_by: 'gui_user',
      created_at: '2026-11-25T00:00:00.000Z',
      updated_at: '2026-11-25T00:00:00.000Z',
    },
    items: [],
    latest_validation: {
      report_id: 'val_1',
      project_id: 'prj_demo',
      scope: 'ProposedChange',
      snapshot_id: 'hsn_1',
      change_id: 'chg_1',
      status: 'Pass',
      content_digest: 'digest_1',
      diagnostics: [],
      started_at: '2026-11-25T00:00:00.000Z',
      completed_at: '2026-11-25T00:00:00.000Z',
    },
    approvals: [
      {
        approval_id: 'apr_1',
        project_id: 'prj_demo',
        change_id: 'chg_1',
        approval_mode: 'ExplicitGate',
        bound_hash: 'sha256_plan_abc',
        pre_image_hashes_json: '{}',
        scope_summary: '1 operation(s)',
        status: changeStatus === 'PendingApproval' ? 'Pending' : 'Approved',
        expires_at: '2026-11-26T00:00:00.000Z',
        created_at: '2026-11-25T00:00:00.000Z',
        updated_at: '2026-11-25T00:00:00.000Z',
        decisions: [],
      },
    ],
    journal_entries: [],
  });

  const overview: HarnessOverview = {
    project,
    latest_snapshot: null,
    latest_validation_status: 'Warn',
    manifest_present: true,
    manifest_version: '1.0.0',
    artifact_counts: {
      total: 1,
      manifest: 1,
      policy: 0,
      validator: 0,
      skill: 0,
      reference_doc: 0,
      graph_template: 0,
      adapter_config: 0,
    },
    diagnostics: [
      {
        code: 'ADAPTER_PROFILE_UNKNOWN',
        severity: 'Warn',
        path: '.gantry/harness.toml',
        line: 5,
        column: 1,
        message: 'Check adapter profile',
      },
    ],
  };

  const artifactDetail: HarnessArtifactDetail = {
    summary: {
      artifact_id: 'har_1',
      project_id: 'prj_demo',
      snapshot_id: 'hsn_1',
      kind: 'Manifest',
      logical_key: 'demo',
      relative_path: '.gantry/harness.toml',
      semver: '1.0.0',
      content_sha256: 'abcdef1234567890',
      protection_level: 'Protected',
      indexed_at: '2026-11-25T00:00:00.000Z',
    },
    source_text: 'schema_version = 1\n# <script>alert(1)</script>\n',
    parsed_metadata: { schema_version: 1 },
    diagnostics: [],
    disk_sha256: 'abcdef1234567890',
    drifted: false,
  };

  const diff: ChangePlanDiff = {
    change_id: 'chg_1',
    plan_version: 1,
    plan_hash: 'sha256_plan_abc',
    plan_origin: 'Manual',
    files: [
      {
        seq_order: 1,
        relative_path: '.gantry/docs/notes.md',
        operation: 'Create',
        is_protected: false,
        is_binary: false,
        pre_image_sha256: null,
        post_image_sha256: 'post_1',
        old_size_bytes: null,
        new_size_bytes: 12,
        unified_diff: '--- /dev/null\n+++ b/.gantry/docs/notes.md\n+# Notes\n',
        rationale: 'Add notes',
      },
    ],
  };

  const applySummary: ApplyStatusSummary = {
    change_id: 'chg_1',
    status: 'Applied',
    plan_hash: 'sha256_plan_abc',
    requires_intervention: false,
    intervention_reason: null,
    applied_count: 1,
    rolled_back_count: 0,
    failed_count: 0,
    items: [],
    journal_entries: [],
  };

  return {
    getPlatformInfo: vi.fn(async () => ({
      product_name: 'Gantry Engineering Platform',
      version: '0.1.0',
      package_prefix: 'gantry-',
      execution_mode: 'EmbeddedLibrary',
      architecture_layers: [],
      canonical_table_count: 20,
      server_time_utc: '2026-11-25T00:00:00.000Z',
    })),
    getStorageStatus: vi.fn(async () => ({
      driver: 'rusqlite',
      database_path: 'runtime.db',
      file_backed: true,
      journal_mode: 'wal',
      foreign_keys_enabled: true,
      busy_timeout_ms: 5000,
      quick_check_ok: true,
      canonical_tables_expected: 20,
      canonical_tables_present: 20,
      missing_tables: [],
      applied_migrations: [],
      checked_at_utc: '2026-11-25T00:00:00.000Z',
    })),
    listProjects: vi.fn(async () => [project]),
    registerProject: vi.fn(async () => project),
    updateProjectMetadata: vi.fn(async () => project),
    archiveProject: vi.fn(async () => ({ ...project, status: 'Archived' as const })),
    reactivateProject: vi.fn(async () => project),
    scanProjectHarness: vi.fn(async () => ({
      scan_id: 'scn_1',
      project_id: 'prj_demo',
      snapshot_id: 'hsn_1',
      validation_report_id: 'val_s',
      status: 'Pass' as const,
      manifest_version: '1.0.0',
      content_digest: 'dig',
      artifact_count: 1,
      warning_count: 0,
      error_count: 0,
      diagnostics: [],
      artifacts: [artifactDetail.summary],
      started_at: '2026-11-25T00:00:00.000Z',
      completed_at: '2026-11-25T00:00:00.000Z',
    })),
    getHarnessOverview: vi.fn(async () => overview),
    listHarnessArtifacts: vi.fn(async () => [artifactDetail.summary]),
    getHarnessArtifact: vi.fn(async () => artifactDetail),
    validateHarness: vi.fn(async () => makeChangeDetail().latest_validation!),
    listHarnessChangeRequests: vi.fn(async () => [makeChangeDetail().summary]),
    getHarnessChangeRequest: vi.fn(async () => makeChangeDetail()),
    createHarnessChangeRequest: vi.fn(async () => makeChangeDetail().summary),
    setChangePlan: vi.fn(async () => makeChangeDetail()),
    getChangePlanDiff: vi.fn(async () => diff),
    validateHarnessChangeRequest: vi.fn(async () => makeChangeDetail().latest_validation!),
    grantApproval: vi.fn(async () => {
      changeStatus = 'Approved';
      return makeChangeDetail().approvals[0];
    }),
    denyApproval: vi.fn(async () => {
      changeStatus = 'Rejected';
      return { ...makeChangeDetail().approvals[0], status: 'Rejected' as const };
    }),
    applyApprovedHarnessChange: vi.fn(async () => {
      changeStatus = 'Applied';
      return applySummary;
    }),
    createRollbackChangeRequest: vi.fn(async () => {
      changeOrigin = 'Rollback';
      changeStatus = 'Planned';
      return {
        ...makeChangeDetail(),
        summary: {
          ...makeChangeDetail().summary,
          change_id: 'chg_rb_1',
          origin: 'Rollback' as const,
          plan_origin: 'RollbackGenerated' as const,
          status: 'Planned' as const,
          rollback_source_change_id: 'chg_1',
        },
      };
    }),
    inspectHarnessRecovery: vi.fn(async () => ({
      project_id: 'prj_demo',
      candidates: [],
      checked_at: '2026-11-25T00:00:00.000Z',
    })),
    recoverHarnessChange: vi.fn(async () => applySummary),
    listAuditEvents: vi.fn(async () => []),
    subscribeEvents: vi.fn(async () => () => {}),
  };
}

describe('Mission 02 Desktop GUI workflows', () => {
  it('registers a project and surfaces Harness artifact diagnostics safely', async () => {
    const client = createMockClient();
    render(<App client={client} />);

    await waitFor(() => expect(screen.getByText('Demo Repo')).toBeInTheDocument());

    fireEvent.change(screen.getByPlaceholderText('My Service'), {
      target: { value: 'New Project' },
    });
    fireEvent.change(screen.getByPlaceholderText('C:\\projects\\sample'), {
      target: { value: 'C:\\new_proj' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Register Project' }));
    await waitFor(() => expect(client.registerProject).toHaveBeenCalledTimes(1));

    // Switch to Harness Workspace and inspect diagnostics + escaped source.
    fireEvent.click(screen.getByRole('tab', { name: /Harness Workspace/i }));
    await waitFor(() =>
      expect(screen.getByText(/ADAPTER_PROFILE_UNKNOWN/)).toBeInTheDocument(),
    );
    fireEvent.click(screen.getByText('.gantry/harness.toml'));
    await waitFor(() =>
      expect(screen.getByDisplayValue(/<script>alert\(1\)<\/script>/)).toBeInTheDocument(),
    );
  });

  it('enforces approval gating, displays plan/diff, applies, and creates governed rollback', async () => {
    const client = createMockClient();
    render(<App client={client} />);

    await waitFor(() => expect(screen.getByText('Demo Repo')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('tab', { name: /Change Governance/i }));

    await waitFor(() => expect(screen.getByText('Add security notes')).toBeInTheDocument());
    fireEvent.click(screen.getByText('Add security notes'));

    await waitFor(() => expect(screen.getByText(/sha256_plan_abc/)).toBeInTheDocument());
    expect(screen.getByText(/Plan: Manual/)).toBeInTheDocument();

    // Apply must be disabled while PendingApproval; GrantApproval must be enabled.
    const applyBtn = screen.getByRole('button', { name: 'Apply Approved Change' });
    const grantBtn = screen.getByRole('button', { name: 'GrantApproval' });
    expect(applyBtn).toBeDisabled();
    expect(grantBtn).toBeEnabled();

    fireEvent.click(grantBtn);
    await waitFor(() => expect(client.grantApproval).toHaveBeenCalledTimes(1));

    await waitFor(() => expect(screen.getByRole('button', { name: 'Apply Approved Change' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Apply Approved Change' }));
    await waitFor(() => expect(screen.getByText(/Apply Result: Applied/)).toBeInTheDocument());

    // Create governed Rollback ChangeRequest.
    fireEvent.click(screen.getByRole('button', { name: 'Create Rollback Change Request' }));
    await waitFor(() => expect(client.createRollbackChangeRequest).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.getAllByText(/chg_rb_1/).length).toBeGreaterThanOrEqual(1),
    );
  });
});
