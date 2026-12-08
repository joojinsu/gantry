# Gantry — Official Product Direction (Personal MVP)

- Status: **ACTIVE / BINDING**
- Effective Date: 2026-12-07
- Authority: User Direction (`GANTRY-PERSONAL-MVP-INTEGRATED-CORRECTION`)
- Related ADR: [ADR-0011](decisions/ADR-0011-personal-mvp-sequential-loop-and-harness-onboarding.md)

---

## 1. Product Definition

Gantry is a **single-user, local-first AI Engineering Platform**.
Its purpose is to let one developer manage and execute real software-development work with local AI agents under explicit human control, deterministic repository governance, and full local auditability.

## 2. Canonical User Journey

```text
Project Registration
  → Harness Onboarding / Scan / Validation
  → Baseline Harness Snapshot
  → Mission
  → Ordered Tasks
  → Harness Policy / Approval
  → Agent Execution
  → Harness Change Validation
  → Test Execution
  → Git Review
  → Approved Commit
  → History / Resume
```

The default execution model is **sequential Task execution** managed by the Engineering Loop (`gantry-loop` + `gantry-app`).

## 3. Core Architectural & Product Requirements

1. **Ordinary Local Repository Registration + Mandatory Harness Onboarding**
   - A user may register any ordinary local project directory, including an existing Git repository that has no `.gantry/` directory yet.
   - Registration alone does not permit Mission execution. Before any Mission is created or executed, the project must pass through **Harness Onboarding** (safe initialization of `.gantry/` when absent, non-destructive discovery/adoption when `.gantry/` already exists, scan, validation, and initial baseline `HarnessSnapshot` creation).
2. **Mission Management**
   - A user creates a Mission bound to an onboarded Project and baseline Harness snapshot, persisting goal, requirements, ordered plan state, and outcomes.
3. **Graph-Free Sequential Task Execution**
   - Ordered Tasks execute sequentially (`seq_no` order, at most one active Task per Mission) via the Engineering Loop without requiring compiled `.gantry/graphs/*.json` bindings or `GraphRun` rows.
   - Harness governance (policy, validation, change control, audit) remains active throughout execution. **Harness is mandatory; Graph is optional/legacy.**
4. **Scope-Bound Source Approval**
   - Exact Task execution requests and staged Git commits require explicit user approval bound to canonical project root, base Git `HEAD`, selected file set, and cryptographic diff/operation digest. Any drift invalidates approval (fail closed), and Agent self-approval is disabled by default.
5. **Supervised Local Agent CLI Execution**
   - Configured local Agent CLI executables run directly via argument arrays (`std::process::Command`, no shell interpolation), constrained to the canonical project root, with bounded secret-redacted stdout/stderr capture, timeout, cancellation, and Windows Job Object child-tree cleanup.
6. **Real Project Test Execution**
   - Configured project test commands execute as supervised child processes (not static validators or mock tools), persisting command metadata, exit code, timing, and redacted output as execution evidence.
7. **Git Review & Approved Local Commit (Push Disabled by Default)**
   - Users inspect Git status/diffs, stage explicit file paths (`git add -- <files>`, never `git add .`/`-A`), review and approve the hashed staged diff, and create a local commit storing the commit SHA. `git push` is disabled by default and requires separate explicit human action outside automated loops.
8. **Daemon-Owned SQLite & Persistence / Recovery**
   - `gantry-daemon` owns production SQLite writes. CLI and Desktop operate as clients of the local Named Pipe IPC boundary (including bounded Async Jobs for long-running execution). Interrupted Missions, Tasks, Jobs, and Process executions remain inspectable and recoverable after daemon restart.

## 4. Explicit Non-Goals for the Personal MVP

- Graph Runtime as the default execution engine
- DAG as a required Task representation
- `GraphRun` as a required prerequisite for sequential Task attempts
- Parallel Task execution
- Multi-user collaboration, remote workers, distributed execution, or cloud orchestration
- General plugin marketplace or vendor-specific hardcoded lock-in
- Premature deletion of legacy `gantry-graph` code/schemas (preserved isolated for compatibility)

## 5. Known Platform Observation Boundaries

- On Windows, `CTRL_CLOSE_EVENT` handled by `SetConsoleCtrlHandler` returning `TRUE` triggers OS console termination (`0xC000013A`, abandoned Named Mutex `WAIT_ABANDONED`, OS release of `LockFileEx`, and stale discovery files cleaned up safely by the next daemon startup). This is an observed Windows console host behavior and is not relabeled as graceful teardown.

## 6. Personal MVP Acceptance Criteria

1. An ordinary Git repository without `.gantry/` onboards safely through Harness and supports Mission creation without destructive overwrites on pre-existing `.gantry/` projects.
2. Ordered Tasks execute `Mission → Task → Approval → Agent → Harness Validation → Test → Git Review → Approved Commit` sequentially with zero Graph JSON or `GraphRun` requirement.
3. Existing Graph-bound data and optional Graph APIs continue to pass without regression.
4. Agent and Test executions run real OS processes with capture, redaction, timeout, cancellation, and Windows child-tree cleanup.
5. Git staging rejects unrestricted globs/escapes; commit validates staged-diff digest; Push remains disabled.
6. CLI and Desktop communicate with `gantry-daemon` over IPC without opening production SQLite directly.
7. History and startup recovery persist and classify Missions, Tasks, Process executions, Approvals, Async Jobs, and Commit SHAs across restarts.
