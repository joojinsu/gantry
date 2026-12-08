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
    listGraphDefinitions: vi.fn(async () => [
      {
        project_id: 'prj_demo',
        relative_path: '.gantry/graphs/demo.json',
        graph_id: 'demo-workflow',
        name: 'Demo Verification Graph',
        version: '1.0.0',
        definition_digest: 'sha256:graphdigest123',
        status: 'Pass' as const,
        node_count: 2,
        edge_count: 1,
        diagnostics_count: 0,
      },
    ]),
    getGraphDefinition: vi.fn(async () => ({
      project_id: 'prj_demo',
      relative_path: '.gantry/graphs/demo.json',
      raw_json: '{"schema_version":1}',
      status: 'Pass' as const,
      diagnostics: [],
      definition: null,
      plan: null,
    })),
    validateGraphDefinition: vi.fn(async () => ({
      project_id: 'prj_demo',
      source_path: '.gantry/graphs/demo.json',
      status: 'Pass' as const,
      diagnostics: [],
      plan: {
        graph_id: 'demo-workflow',
        graph_version: '1.0.0',
        schema_version: 1,
        compiler_version: 'gantry-graph-compiler/1.0.0',
        canonical_json: '{}',
        definition_digest: 'sha256:graphdigest123',
        compiled_plan_hash: 'sha256:planhash999',
        topological_order: ['echo_step', 'validate_step'],
        entry_nodes: ['echo_step'],
        terminal_nodes: ['validate_step'],
        pinned_tool_refs: ['gantry.echo@1.0.0'],
        pinned_provider_refs: [],
        total_node_count: 2,
        total_edge_count: 1,
        max_nesting_depth: 0,
      },
    })),
    startGraphRun: vi.fn(async () => ({
      run: {
        run_id: 'run_gate_1',
        project_id: 'prj_demo',
        task_id: null,
        graph_id: 'demo-workflow',
        graph_version: '1.0.0',
        definition_digest: 'sha256:graphdigest123',
        compiled_plan_hash: 'sha256:planhash999',
        compiler_version: 'gantry-graph-compiler/1.0.0',
        status: 'WaitingApproval' as const,
        current_seq: 3,
        error_code: null,
        error_message: null,
        intervention_reason: null,
        usage: {
          total_tokens: 48,
          total_steps: 1,
          elapsed_ms: 12,
          total_loop_iterations: 0,
          peak_parallelism: 1,
        },
        created_at: '2026-11-25T00:00:00.000Z',
        updated_at: '2026-11-25T00:00:00.000Z',
      },
      source_path: '.gantry/graphs/demo.json',
      pinned_tools: ['gantry.echo@1.0.0'],
      pinned_providers: [],
      inputs: { message: 'hello' },
      inputs_digest: 'sha256:in1',
      budget: {
        max_tokens: 10000,
        max_steps: 20,
        max_elapsed_ms: 60000,
        max_parallelism: 2,
        max_total_loop_iterations: 10,
      },
      definition: {
        schema_version: 1,
        graph_id: 'demo-workflow',
        name: 'Demo Verification Graph',
        version: '1.0.0',
        description: '',
        budget: {
          max_tokens: 10000,
          max_steps: 20,
          max_elapsed_ms: 60000,
          max_parallelism: 2,
          max_total_loop_iterations: 10,
        },
        nodes: [],
        edges: [],
      },
      node_executions: [
        {
          node_exec_id: 'nex_1',
          run_id: 'run_gate_1',
          node_id: 'gate',
          node_type: 'ApprovalGateNode' as const,
          loop_path: '',
          attempt: 1,
          status: 'WaitingApproval' as const,
          output_digest: null,
          duration_ms: 5,
          error_code: null,
          error_message: null,
          side_effect_class: 'ReadOnly' as const,
          is_idempotent: true,
          started_at: '2026-11-25T00:00:00.000Z',
          finished_at: null,
        },
      ],
      tool_invocations: [],
      checkpoints: [],
      approvals: [
        {
          approval_id: 'apr_graph_1',
          project_id: 'prj_demo',
          change_id: null,
          approval_mode: 'ExplicitGate' as const,
          bound_hash: 'sha256:gatehash',
          pre_image_hashes_json: '{}',
          scope_summary: 'Approve production verification step',
          status: 'Pending' as const,
          expires_at: '2026-11-26T00:00:00.000Z',
          created_at: '2026-11-25T00:00:00.000Z',
          updated_at: '2026-11-25T00:00:00.000Z',
          decisions: [],
        },
      ],
      journal: [],
    })),
    listGraphRuns: vi.fn(async () => [
      {
        run_id: 'run_needs_int',
        project_id: 'prj_demo',
        task_id: null,
        graph_id: 'write-workflow',
        graph_version: '1.0.0',
        definition_digest: 'sha256:writedig',
        compiled_plan_hash: 'sha256:writeplan',
        compiler_version: 'gantry-graph-compiler/1.0.0',
        status: 'NeedsIntervention' as const,
        current_seq: 4,
        error_code: 'NEEDS_INTERVENTION',
        error_message: 'Non-idempotent write interrupted',
        intervention_reason: 'Non-idempotent write interrupted; blind replay forbidden',
        usage: {
          total_tokens: 0,
          total_steps: 1,
          elapsed_ms: 8,
          total_loop_iterations: 0,
          peak_parallelism: 1,
        },
        created_at: '2026-11-25T00:00:00.000Z',
        updated_at: '2026-11-25T00:00:00.000Z',
      },
    ]),
    getGraphRun: vi.fn(async (runId: string) => ({
      run: {
        run_id: runId,
        project_id: 'prj_demo',
        task_id: null,
        graph_id: 'write-workflow',
        graph_version: '1.0.0',
        definition_digest: 'sha256:writedig',
        compiled_plan_hash: 'sha256:writeplan',
        compiler_version: 'gantry-graph-compiler/1.0.0',
        status: 'NeedsIntervention' as const,
        current_seq: 4,
        error_code: 'NEEDS_INTERVENTION',
        error_message: 'Non-idempotent write interrupted',
        intervention_reason: 'Non-idempotent write interrupted; blind replay forbidden',
        usage: {
          total_tokens: 0,
          total_steps: 1,
          elapsed_ms: 8,
          total_loop_iterations: 0,
          peak_parallelism: 1,
        },
        created_at: '2026-11-25T00:00:00.000Z',
        updated_at: '2026-11-25T00:00:00.000Z',
      },
      source_path: null,
      pinned_tools: [],
      pinned_providers: [],
      inputs: {},
      inputs_digest: 'sha256:empty',
      budget: {
        max_tokens: 10000,
        max_steps: 20,
        max_elapsed_ms: 60000,
        max_parallelism: 2,
        max_total_loop_iterations: 10,
      },
      definition: {
        schema_version: 1,
        graph_id: 'write-workflow',
        name: 'Write Workflow',
        version: '1.0.0',
        description: '',
        budget: {
          max_tokens: 10000,
          max_steps: 20,
          max_elapsed_ms: 60000,
          max_parallelism: 2,
          max_total_loop_iterations: 10,
        },
        nodes: [],
        edges: [],
      },
      node_executions: [],
      tool_invocations: [],
      checkpoints: [],
      approvals: [],
      journal: [],
    })),
    inspectGraphRecovery: vi.fn(async () => ({
      candidates: [
        {
          run_id: 'run_needs_int',
          project_id: 'prj_demo',
          graph_id: 'write-workflow',
          status: 'NeedsIntervention' as const,
          classification: 'NeedsIntervention',
          reason: 'Non-idempotent write interrupted; blind replay forbidden',
          last_journal_seq: 4,
        },
      ],
    })),
    pollEvents: vi.fn(async () => ({
      after_seq: 0,
      latest_seq: 5,
      events: [
        {
          event_seq: 5,
          project_id: 'prj_demo',
          category: 'Graph',
          event_type: 'RecoveryRequiredDetected',
          correlation_id: 'cor_1',
          entity_ref: 'run_needs_int',
          payload_json: '{}',
          emitted_at: '2026-11-25T00:00:00.000Z',
        },
      ],
      resync_required: false,
    })),
    listTools: vi.fn(async () => [
      {
        tool_id: 'gantry.echo',
        version: '1.0.0',
        project_id: null,
        display_name: 'Echo (Read-Only)',
        description: 'Deterministic read-only echo tool',
        input_schema: { root_type: 'Object', required_fields: ['message'], properties: {}, max_bytes: 16384 },
        output_schema: { root_type: 'Object', required_fields: ['echo'], properties: {}, max_bytes: 16384 },
        capabilities: ['read_only'],
        required_permissions: [],
        side_effect_class: 'ReadOnly' as const,
        is_idempotent: true,
        timeout_ms: 5000,
        max_output_bytes: 16384,
        availability: 'Enabled' as const,
        created_at: '2026-11-25T00:00:00.000Z',
        updated_at: '2026-11-25T00:00:00.000Z',
      },
    ]),
    setToolAvailability: vi.fn(async (req) => ({
      tool_id: req.tool_id,
      version: req.version,
      project_id: null,
      display_name: 'Echo (Read-Only)',
      description: 'Deterministic read-only echo tool',
      input_schema: { root_type: 'Object', required_fields: ['message'], properties: {}, max_bytes: 16384 },
      output_schema: { root_type: 'Object', required_fields: ['echo'], properties: {}, max_bytes: 16384 },
      capabilities: ['read_only'],
      required_permissions: [],
      side_effect_class: 'ReadOnly' as const,
      is_idempotent: true,
      timeout_ms: 5000,
      max_output_bytes: 16384,
      availability: req.availability,
      created_at: '2026-11-25T00:00:00.000Z',
      updated_at: '2026-11-25T00:00:00.000Z',
    })),
    listProviderProfiles: vi.fn(async () => [
      {
        profile_id: 'mock-secure',
        project_id: null,
        provider_id: 'gantry-mock-provider',
        provider_kind: 'Mock' as const,
        provider_version: '1.0.0',
        model_id: 'mock-deterministic-v1',
        display_name: 'Gantry Mock Model',
        has_secret_ref: true,
        secret_ref_masked: 'keychain://***_key',
        capabilities: {
          supports_streaming: false,
          supports_structured_output: true,
          supports_tool_calling: true,
          supports_multimodal: false,
          max_context_tokens: 128000,
          max_output_tokens: 8192,
          rate_limit_rpm: 60,
        },
        availability: 'Enabled' as const,
        created_at: '2026-11-25T00:00:00.000Z',
        updated_at: '2026-11-25T00:00:00.000Z',
      },
    ]),
    validateProviderProfile: vi.fn(async (profileId: string) => ({
      profile_id: profileId,
      valid: true,
      diagnostics: [],
    })),
    createMission: vi.fn(async (req) => ({
      mission_id: 'msn_demo_1',
      project_id: req.project_id,
      snapshot_id: req.snapshot_id ?? 'hsn_1',
      title: req.title,
      goal: req.goal,
      status: 'Requested' as const,
      retry_budget: req.retry_budget ?? 1,
      retries_used: 0,
      version: 1,
      plan_origin: req.plan_origin ?? ('Manual' as const),
      plan_hash: null,
      plan_frozen_at: null,
      default_validator_id: req.default_validator_id ?? 'harness_bundle',
      execution_policy: { stop_on_first_failure: true, skip_duplicate_same_validator: true },
      active_task_id: null,
      pause_requested: false,
      paused_from_status: null,
      blocked_reason: null,
      last_error_code: null,
      last_error_message: null,
      fencing_token: 0,
      created_by: 'gui_user',
      started_at: null,
      completed_at: null,
      created_at: '2026-11-26T00:00:00.000Z',
      updated_at: '2026-11-26T00:00:00.000Z',
    })),
    listMissions: vi.fn(async () => [
      {
        mission_id: 'msn_demo_1',
        project_id: 'prj_demo',
        snapshot_id: 'hsn_1',
        title: 'Loop Hardening Mission',
        goal: 'Verify approval gate & retry safety',
        status: 'Blocked' as const,
        retry_budget: 2,
        retries_used: 0,
        version: 2,
        plan_origin: 'Manual' as const,
        plan_hash: 'sha256:missionplan1',
        plan_frozen_at: '2026-11-26T00:00:00.000Z',
        default_validator_id: 'harness_bundle',
        execution_policy: { stop_on_first_failure: true, skip_duplicate_same_validator: true },
        active_task_id: 'tsk_1',
        pause_requested: false,
        paused_from_status: null,
        blocked_reason: 'Non-idempotent effect already executed',
        last_error_code: 'INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED',
        last_error_message: 'Requires intervention',
        fencing_token: 1,
        created_by: 'gui_user',
        started_at: '2026-11-26T00:00:00.000Z',
        completed_at: null,
        created_at: '2026-11-26T00:00:00.000Z',
        updated_at: '2026-11-26T00:00:00.000Z',
      },
    ]),
    getMission: vi.fn(async () => ({
      mission: {
        mission_id: 'msn_demo_1',
        project_id: 'prj_demo',
        snapshot_id: 'hsn_1',
        title: 'Loop Hardening Mission',
        goal: 'Verify approval gate & retry safety',
        status: 'Blocked' as const,
        retry_budget: 2,
        retries_used: 0,
        version: 2,
        plan_origin: 'Manual' as const,
        plan_hash: 'sha256:missionplan1',
        plan_frozen_at: '2026-11-26T00:00:00.000Z',
        default_validator_id: 'harness_bundle',
        execution_policy: { stop_on_first_failure: true, skip_duplicate_same_validator: true },
        active_task_id: 'tsk_1',
        pause_requested: false,
        paused_from_status: null,
        blocked_reason: 'Non-idempotent effect already executed',
        last_error_code: 'INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED',
        last_error_message: 'Requires intervention',
        fencing_token: 1,
        created_by: 'gui_user',
        started_at: '2026-11-26T00:00:00.000Z',
        completed_at: null,
        created_at: '2026-11-26T00:00:00.000Z',
        updated_at: '2026-11-26T00:00:00.000Z',
      },
      tasks: [
        {
          task_id: 'tsk_1',
          mission_id: 'msn_demo_1',
          seq_no: 1,
          title: 'Write & Validate Task',
          acceptance_criteria: 'Must pass safely',
          assigned_graph_ref: 'demo-graph@1.0.0',
          graph_path: '.gantry/graphs/demo.json',
          graph_id: 'demo-graph',
          graph_version: '1.0.0',
          graph_definition_digest: 'sha256:g1',
          graph_inputs: {},
          granted_permissions: ['workspace:write'],
          validator_id: 'harness_bundle',
          validation_payload: {},
          status: 'Blocked' as const,
          attempt_count: 1,
          max_attempts: 2,
          latest_run_id: 'run_loop_1',
          latest_evaluation_id: 'evl_1',
          latest_validation_report_id: 'val_r1',
          blocked_reason: 'Requires intervention',
          last_error_code: 'INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED',
          last_error_message: 'Blind whole-Task replay forbidden',
          version: 2,
          created_at: '2026-11-26T00:00:00.000Z',
          updated_at: '2026-11-26T00:00:00.000Z',
        },
      ],
      attempts: [
        {
          attempt_id: 'att_1',
          mission_id: 'msn_demo_1',
          task_id: 'tsk_1',
          attempt_no: 1,
          run_id: 'run_loop_1',
          status: 'Blocked',
          is_active: false,
          validation_report_id: 'val_r1',
          validation_status: 'Fail' as const,
          validation_digest: 'sha256:vr1',
          evaluation_id: 'evl_1',
          retry_safety_decision: 'RequiresIntervention' as const,
          retry_safety_reason: 'Non-idempotent Tool already executed',
          retry_safety_evidence: {},
          error_code: 'INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED',
          error_message: 'Requires intervention',
          started_at: '2026-11-26T00:00:00.000Z',
          finished_at: '2026-11-26T00:00:01.000Z',
          updated_at: '2026-11-26T00:00:01.000Z',
        },
      ],
      evaluations: [
        {
          evaluation_id: 'evl_1',
          mission_id: 'msn_demo_1',
          task_id: 'tsk_1',
          attempt_no: 1,
          verdict: 'EscalationRequired' as const,
          summary: 'Non-idempotent effect already executed',
          evidence: {},
          evaluated_at: '2026-11-26T00:00:01.000Z',
          run_id: 'run_loop_1',
          attempt_id: 'att_1',
          validation_report_id: 'val_r1',
          validation_status: 'Fail' as const,
          validation_digest: 'sha256:vr1',
          retry_safety_decision: 'RequiresIntervention' as const,
          retry_allowed: false,
          retry_reason: 'Blind whole-Task replay is forbidden',
          reason_code: 'INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED',
          stage: 'Evaluating',
          next_mission_status: 'Blocked' as const,
          next_task_status: 'Blocked' as const,
        },
      ],
      graph_runs: [],
      validation_reports: [
        {
          report_id: 'val_r1',
          project_id: 'prj_demo',
          run_id: 'run_loop_1',
          validator_id: 'harness_bundle',
          status: 'Fail' as const,
          diagnostics: [],
          report_digest: 'sha256:vr1digest',
          created_at: '2026-11-26T00:00:01.000Z',
        },
      ],
      audit_events: [],
      recent_events: [],
    })),
    getLoopStatus: vi.fn(async () => ({
      mission: {
        mission_id: 'msn_demo_1',
        project_id: 'prj_demo',
        snapshot_id: 'hsn_1',
        title: 'Loop Hardening Mission',
        goal: 'Verify approval gate & retry safety',
        status: 'Blocked' as const,
        retry_budget: 2,
        retries_used: 0,
        version: 2,
        plan_origin: 'Manual' as const,
        plan_hash: 'sha256:missionplan1',
        plan_frozen_at: '2026-11-26T00:00:00.000Z',
        default_validator_id: 'harness_bundle',
        execution_policy: { stop_on_first_failure: true, skip_duplicate_same_validator: true },
        active_task_id: 'tsk_1',
        pause_requested: false,
        paused_from_status: null,
        blocked_reason: 'Non-idempotent effect already executed',
        last_error_code: 'INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED',
        last_error_message: 'Requires intervention',
        fencing_token: 1,
        created_by: 'gui_user',
        started_at: '2026-11-26T00:00:00.000Z',
        completed_at: null,
        created_at: '2026-11-26T00:00:00.000Z',
        updated_at: '2026-11-26T00:00:00.000Z',
      },
      tasks: [],
      active_task: null,
      latest_attempt: null,
      latest_evaluation: null,
      latest_graph_run: {
        run_id: 'run_loop_1',
        project_id: 'prj_demo',
        task_id: 'tsk_1',
        graph_id: 'demo-graph',
        graph_version: '1.0.0',
        definition_digest: 'sha256:g1',
        compiled_plan_hash: 'sha256:c1',
        compiler_version: '0.1.0',
        status: 'WaitingApproval' as const,
        current_seq: 1,
        error_code: null,
        error_message: null,
        intervention_reason: null,
        usage: { total_tokens: 0, total_steps: 1, elapsed_ms: 1, total_loop_iterations: 0, peak_parallelism: 1 },
        created_at: '2026-11-26T00:00:00.000Z',
        updated_at: '2026-11-26T00:00:00.000Z',
      },
      latest_retry_safety: {
        task_id: 'tsk_1',
        mission_id: 'msn_demo_1',
        latest_attempt_no: 1,
        latest_run_id: 'run_loop_1',
        remaining_task_attempts: 1,
        remaining_mission_retry_budget: 2,
        assessment: {
          decision: 'RequiresIntervention' as const,
          reason_code: 'INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED',
          reason: 'Non-idempotent Tool already executed; blind replay forbidden',
          non_idempotent_effect_observed: true,
          incomplete_non_idempotent_intent_observed: false,
        },
      },
    })),
    inspectMissionRecovery: vi.fn(async () => ({
      candidates: [
        {
          mission_id: 'msn_demo_1',
          project_id: 'prj_demo',
          status: 'Blocked' as const,
          active_task_id: 'tsk_1',
          active_run_id: 'run_loop_1',
          active_run_status: 'WaitingApproval' as const,
          classification: 'NeedsIntervention',
          reason: 'Operator inspection required',
        },
      ],
    })),
    validateMissionPlan: vi.fn(async (missionId: string) => ({
      mission_id: missionId,
      status: 'Pass' as const,
      plan_hash: 'sha256:planok',
      ordered_task_ids: ['tsk_1'],
      diagnostics: [],
    })),
    pauseMission: vi.fn(async (missionId: string) => ({
      mission_id: missionId,
      project_id: 'prj_demo',
      snapshot_id: 'hsn_1',
      title: 'Loop Hardening Mission',
      goal: '',
      status: 'Paused' as const,
      retry_budget: 2,
      retries_used: 0,
      version: 3,
      plan_origin: 'Manual' as const,
      plan_hash: 'sha256:missionplan1',
      plan_frozen_at: '2026-11-26T00:00:00.000Z',
      default_validator_id: 'harness_bundle',
      execution_policy: { stop_on_first_failure: true, skip_duplicate_same_validator: true },
      active_task_id: 'tsk_1',
      pause_requested: false,
      paused_from_status: 'Blocked' as const,
      blocked_reason: null,
      last_error_code: null,
      last_error_message: null,
      fencing_token: 1,
      created_by: 'gui_user',
      started_at: '2026-11-26T00:00:00.000Z',
      completed_at: null,
      created_at: '2026-11-26T00:00:00.000Z',
      updated_at: '2026-11-26T00:00:02.000Z',
    })),
    resumeMission: vi.fn(async () => ({}) as never),
    cancelMission: vi.fn(async () => ({}) as never),
    recoverMission: vi.fn(async () => ({}) as never),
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

describe('Mission 03 Graph Studio, Run Monitor & Tool/Provider Catalog', () => {
  it('validates graphs, shows topology, approval gate, NeedsIntervention, and event cursor', async () => {
    const client = createMockClient();
    render(<App client={client} />);

    await waitFor(() => expect(screen.getByText('Demo Repo')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('tab', { name: /Graph Studio/i }));

    await waitFor(() =>
      expect(screen.getByText('.gantry/graphs/demo.json')).toBeInTheDocument(),
    );
    // NeedsIntervention recovery candidate & cursor-polled event must be clearly visible.
    expect(screen.getByText(/Graph Recovery Detected/i)).toBeInTheDocument();
    expect(screen.getByText(/RecoveryRequiredDetected/)).toBeInTheDocument();

    // Validate graph statically.
    fireEvent.click(screen.getByRole('button', { name: 'Validate Graph' }));
    await waitFor(() => expect(screen.getByText(/sha256:planhash999/)).toBeInTheDocument());

    // Start graph run pausing at ApprovalGateNode (no auto-approval).
    fireEvent.click(screen.getByRole('button', { name: 'Start Graph Run' }));
    await waitFor(() =>
      expect(screen.getByText(/ApprovalGateNode Pending/i)).toBeInTheDocument(),
    );
    expect(screen.getByRole('button', { name: 'GrantApproval' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'DenyApproval' })).toBeEnabled();
  });

  it('displays Tool Registry and Provider Profiles with masked secret references only', async () => {
    const client = createMockClient();
    render(<App client={client} />);

    await waitFor(() => expect(screen.getByText('Demo Repo')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('tab', { name: /Tools & Providers/i }));

    await waitFor(() => expect(screen.getByText('gantry.echo@1.0.0')).toBeInTheDocument());
    expect(screen.getAllByText('mock-secure').length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText('keychain://***_key').length).toBeGreaterThanOrEqual(1);

    fireEvent.click(screen.getByRole('button', { name: 'Disable Tool' }));
    await waitFor(() => expect(client.setToolAvailability).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole('button', { name: 'Validate Configuration' }));
    await waitFor(() => expect(screen.getByText(/Validation Status: VALID/)).toBeInTheDocument());
  });
});

describe('Mission 04 Engineering Loop Workspace', () => {
  it('displays Mission dashboard, Wait/Intervention badges, disables unsafe retry, pauses/cancels, and catches up event cursor', async () => {
    const client = createMockClient();
    render(<App client={client} />);

    await waitFor(() => expect(screen.getByText('Demo Repo')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('tab', { name: /Engineering Loop/i }));

    await waitFor(() =>
      expect(screen.getByText('Loop Hardening Mission')).toBeInTheDocument(),
    );
    // Distinct WaitingApproval & RetrySafety RequiresIntervention visibility
    expect(screen.getAllByText('WaitingApproval').length).toBeGreaterThanOrEqual(1);
    expect(
      screen.getAllByText(/INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED/).length,
    ).toBeGreaterThanOrEqual(1);

    // Explicit Retry Task button MUST be disabled when RetrySafety != SafeToRetry!
    const retryBtn = screen.getByRole('button', { name: 'Explicit Retry Task' });
    expect(retryBtn).toBeDisabled();

    // Pause, Validate Plan, and Cancel Confirmation flow
    fireEvent.click(screen.getByRole('button', { name: 'Validate Plan' }));
    await waitFor(() => expect(client.validateMissionPlan).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole('button', { name: 'Pause Mission' }));
    await waitFor(() => expect(client.pauseMission).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole('button', { name: 'Cancel Mission' }));
    fireEvent.click(screen.getByRole('button', { name: 'Confirm Cancel Mission' }));
    await waitFor(() => expect(client.cancelMission).toHaveBeenCalledTimes(1));

    // Create Mission form
    fireEvent.change(screen.getByPlaceholderText('Implement bounded Loop feature'), {
      target: { value: 'New Loop Mission' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Create Mission' }));
    await waitFor(() => expect(client.createMission).toHaveBeenCalledTimes(1));

    // Event cursor catch-up polled events
    expect(client.pollEvents).toHaveBeenCalled();
  });
});

describe('Personal MVP Sequential Flow, Onboarding, Config & Git Local Commit', () => {
  it('supports Harness onboarding, execution config update, source approval, Git stage/commit request, and shows Push Disabled', async () => {
    const base = createMockClient();
    const client: GantryApiClient = {
      ...base,
      onboardProjectHarness: vi.fn(async () => ({
        project: (await base.listProjects())[0],
        git_repo: {
          is_git_repo: true,
          canonical_root: 'C:\\demo',
          current_branch: 'main',
          head_sha: 'abc1234567890',
          is_dirty: false,
        },
        action: 'InitializedNew' as const,
        created_files: ['.gantry/harness.toml'],
        scan: await base.scanProjectHarness('prj_demo'),
        validation: await base.validateHarness('prj_demo'),
        baseline_snapshot_id: 'hsn_1',
      })),
      selectActiveProject: vi.fn(async (pid) => ({
        project_id: pid,
        is_active_selected: true,
        is_git_repo: true,
        git_default_branch: 'main',
        agent_executable: 'agy',
        agent_args: ['run'],
        agent_timeout_secs: 300,
        test_executable: 'cargo',
        test_args: ['test'],
        test_timeout_secs: 300,
        allow_self_approval: false,
        push_enabled: false,
        updated_at: '2026-12-07T00:00:00Z',
      })),
      getActiveProject: vi.fn(async () => (await base.listProjects())[0]),
      getProjectExecutionConfig: vi.fn(async (pid) => ({
        project_id: pid,
        is_active_selected: true,
        is_git_repo: true,
        git_default_branch: 'main',
        agent_executable: 'agy',
        agent_args: ['run'],
        agent_timeout_secs: 300,
        test_executable: 'cargo',
        test_args: ['test'],
        test_timeout_secs: 300,
        allow_self_approval: false,
        push_enabled: false,
        updated_at: '2026-12-07T00:00:00Z',
      })),
      updateProjectExecutionConfig: vi.fn(async (req) => ({
        project_id: req.project_id,
        is_active_selected: true,
        is_git_repo: true,
        git_default_branch: 'main',
        agent_executable: req.agent_executable ?? null,
        agent_args: req.agent_args ?? [],
        agent_timeout_secs: req.agent_timeout_secs ?? 300,
        test_executable: req.test_executable ?? null,
        test_args: req.test_args ?? [],
        test_timeout_secs: req.test_timeout_secs ?? 300,
        allow_self_approval: false,
        push_enabled: false,
        updated_at: '2026-12-07T00:00:00Z',
      })),
      listSourceApprovals: vi.fn(async () => [
        {
          approval_id: 'sap_1',
          project_id: 'prj_demo',
          mission_id: 'msn_1',
          task_id: 'tsk_1',
          exec_id: 'seq_1',
          approval_kind: 'TaskExecution' as const,
          status: 'Pending' as const,
          canonical_project_root: 'C:\\demo',
          base_git_head: 'abc1234',
          selected_files: ['src/lib.rs'],
          diff_or_op_digest: 'sha256:op1',
          summary: 'Execute sequential task #1',
          requested_by: 'agent',
          decided_by: null,
          decision_rationale: null,
          expires_at: '2026-12-07T01:00:00Z',
          created_at: '2026-12-07T00:00:00Z',
          decided_at: null,
        },
      ]),
      approveSourceOperation: vi.fn(async (req) => ({
        approval_id: req.approval_id,
        project_id: 'prj_demo',
        mission_id: 'msn_1',
        task_id: 'tsk_1',
        exec_id: 'seq_1',
        approval_kind: 'TaskExecution' as const,
        status: 'Approved' as const,
        canonical_project_root: 'C:\\demo',
        base_git_head: 'abc1234',
        selected_files: ['src/lib.rs'],
        diff_or_op_digest: req.expected_digest,
        summary: 'Execute sequential task #1',
        requested_by: 'agent',
        decided_by: 'gui_user',
        decision_rationale: req.rationale,
        expires_at: '2026-12-07T01:00:00Z',
        created_at: '2026-12-07T00:00:00Z',
        decided_at: '2026-12-07T00:01:00Z',
      })),
      denySourceOperation: vi.fn(async () => ({} as never)),
      listSequentialTaskRuns: vi.fn(async () => []),
      listProcessExecutions: vi.fn(async () => []),
      listAsyncJobs: vi.fn(async () => []),
      gitStatus: vi.fn(async () => ({
        project_id: 'prj_demo',
        repo: {
          is_git_repo: true,
          canonical_root: 'C:\\demo',
          current_branch: 'main',
          head_sha: 'abc1234567890',
          is_dirty: true,
        },
        entries: [
          {
            path: 'src/lib.rs',
            index_status: ' ',
            worktree_status: 'M',
            staged: false,
            modified_in_worktree: true,
            untracked: false,
          },
        ],
      })),
      gitDiff: vi.fn(async () => ({
        project_id: 'prj_demo',
        head_sha: 'abc1234567890',
        staged: false,
        selected_files: ['src/lib.rs'],
        diff_text: '+pub fn demo() {}',
        diff_digest: 'sha256:diff1',
      })),
      gitStageFiles: vi.fn(async () =>
        [
          {
            project_id: 'prj_demo',
            repo: {
              is_git_repo: true,
              canonical_root: 'C:\\demo',
              current_branch: 'main',
              head_sha: 'abc1234567890',
              is_dirty: true,
            },
            entries: [
              {
                path: 'src/lib.rs',
                index_status: 'M',
                worktree_status: ' ',
                staged: true,
                modified_in_worktree: false,
                untracked: false,
              },
            ],
          },
          {
            project_id: 'prj_demo',
            head_sha: 'abc1234567890',
            staged: true,
            selected_files: ['src/lib.rs'],
            diff_text: '+pub fn demo() {}',
            diff_digest: 'sha256:staged1',
          },
        ] as [
          {
            project_id: string;
            repo: {
              is_git_repo: boolean;
              canonical_root: string;
              current_branch: string;
              head_sha: string;
              is_dirty: boolean;
            };
            entries: Array<{
              path: string;
              index_status: string;
              worktree_status: string;
              staged: boolean;
              modified_in_worktree: boolean;
              untracked: boolean;
            }>;
          },
          {
            project_id: string;
            head_sha: string;
            staged: boolean;
            selected_files: string[];
            diff_text: string;
            diff_digest: string;
          },
        ],
      ),
      requestGitCommitApproval: vi.fn(async () => ({
        approval_id: 'sap_commit_1',
        project_id: 'prj_demo',
        mission_id: 'msn_1',
        task_id: 'tsk_1',
        exec_id: null,
        approval_kind: 'GitCommit' as const,
        status: 'Pending' as const,
        canonical_project_root: 'C:\\demo',
        base_git_head: 'abc1234567890',
        selected_files: ['src/lib.rs'],
        diff_or_op_digest: 'sha256:staged1',
        summary: 'Git commit: feat: demo',
        requested_by: 'gui_user',
        decided_by: null,
        decision_rationale: null,
        expires_at: '2026-12-07T01:00:00Z',
        created_at: '2026-12-07T00:00:00Z',
        decided_at: null,
      })),
      executeApprovedGitCommit: vi.fn(async () => ({} as never)),
      listGitCommits: vi.fn(async () => []),
      engineStatus: vi.fn(async () => ({
        instance_id: 'eng_1',
        profile_hash: '0011223344556677',
        daemon_state: 'ready',
        shutdown_phase: 'None',
        pid: 4242,
        singleton_fencing_token: 1,
        latest_event_seq: 1,
        active_heavy_ops: 0,
      })),
    };

    render(<App client={client} />);
    await waitFor(() => expect(screen.getByText('Demo Repo')).toBeInTheDocument());
    expect(screen.getByText(/Daemon PID 4242/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Onboard Harness' }));
    await waitFor(() => expect(client.onboardProjectHarness).toHaveBeenCalledWith('prj_demo'));

    fireEvent.click(screen.getByRole('button', { name: 'Save Execution Config' }));
    await waitFor(() => expect(client.updateProjectExecutionConfig).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole('tab', { name: /Engineering Loop/i }));
    await waitFor(() => expect(screen.getByText(/Push Disabled \(Local Only\)/i)).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Approve' }));
    await waitFor(() =>
      expect(client.approveSourceOperation).toHaveBeenCalledWith(
        expect.objectContaining({ approval_id: 'sap_1', expected_digest: 'sha256:op1' }),
      ),
    );
  });
});
