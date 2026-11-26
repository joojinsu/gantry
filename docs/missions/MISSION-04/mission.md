# Mission 04 — Engineering Loop Runtime & Mission/Task Orchestration

- Mission ID: `MISSION-04`
- Mission Name: `Engineering Loop Runtime & Mission/Task Orchestration`
- Phase: Core Runtime Integration
- Working Mode: `IMPLEMENTATION + TESTING + DOCUMENTATION`
- Baseline Commit: `534c0df` (Mission 00–03 and M03-HARDEN-01 baseline)
- Primary Language: Rust
- Database: SQLite (WAL)
- Interfaces: Rust CLI + Tauri 2 / React / TypeScript Desktop GUI
- Workspace Constraint: preserve the existing nine `gantry-*` packages
- Git Policy: no commit or push without separate explicit user approval
- Completion Policy: finish this Mission, update project history, report, and stop; do not start Mission 05

---

## 0. Mission Entry Point and Authority

Read and follow the repository's `AGENT_ENTRYPOINT.md` and the document reading order it specifies. Read `docs/WORK_PROTOCOL.md`, the current `docs/PROJECT_STATE.md`, `docs/history/mission-index.md`, and the approved Mission 00 architecture / ADRs before implementation.

Then read at minimum:

1. `docs/missions/MISSION-04/mission.md` (this document)
2. `docs/history/MISSION-03/final-report.md`
3. `docs/history/MISSION-03/implementation-design.md`
4. `docs/history/MISSION-02/final-report.md`
5. `docs/history/MISSION-02/implementation-design.md`
6. Relevant current source files in `gantry-domain`, `gantry-loop`, `gantry-graph`, `gantry-app`, `gantry-storage`, `gantry-cli`, and `gantry-desktop`
7. `migrations/0001_initial_schema.sql`, `0002_mission_02_harness_governance.sql`, and `0003_mission_03_graph_tool_provider.sql`

The source code and migrations at the actual baseline are authoritative for implementation details. Earlier reports and this Mission document describe intent but do not replace source inspection.

### 0.1 Baseline guard

Before changing files:

- Confirm repository root is `C:\projects_ai\gantry` (or the current canonical checkout path).
- Confirm `HEAD` is the Mission 03 commit `534c0df` or a later explicitly approved descendant that contains it.
- Confirm `master` / `origin/master` relationship and record `git status --short --untracked-files=all`.
- Confirm Mission 00, 01, 02, 03, and M03-HARDEN-01 documents and migrations v1–v3 exist.
- Confirm current Workspace has the nine approved packages: `gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-app`, `gantry-storage`, `gantry-adapters`, `gantry-cli`, `gantry-desktop`.
- Inspect the actual current state enums, SQL `CHECK` constraints, repositories, Graph Runtime API, retry rules, locks, journal, event cursor, and `LoopValidatingRunner` seam. Do not assume that report summaries exactly describe the current implementation.

If the baseline, required history, migration chain, package layout, or source contracts do not match, stop with `BLOCKED` and report exact evidence. Do not silently adapt the Mission scope.

### 0.2 No destructive baseline operations

- Do not rewrite or amend existing commits.
- Do not reset, checkout over, clean, or discard user changes.
- Do not modify or reorder migrations v1, v2, or v3.
- Do not alter Mission 00–03 historical final reports or accepted ADRs.
- Do not add a tenth crate or rename the nine approved packages.
- Do not introduce live commercial LLM API calls or provider SDK integration in this Mission.

---

## 1. Mission Objective

Implement the first complete **Engineering Loop Runtime** that orchestrates a Mission and its Tasks through the existing Graph Runtime, authoritative ValidatorPort, approval and recovery mechanisms.

The target responsibility split is:

- **Project Harness** supplies project-specific rules, skills, validators, policies, and immutable Harness snapshots.
- **Engineering Loop** owns Mission/Task lifecycle, sequencing, evaluation, bounded retry decisions, pause/resume/cancel, and orchestration policy.
- **Graph Runtime** owns execution of an individual graph run: node scheduling, graph branches, tool/provider invocation, checkpoints, graph-level journal, and graph-level recovery.
- **Application layer** coordinates the three domains, persistence, locks, audit, and events for both CLI and GUI.

The Loop must call the existing Graph Runtime; it must not implement a second graph scheduler or duplicate node execution logic.

The core lifecycle to support is conceptually:

`Request → Analysis → Planning → Execution → Validation → Evaluation → (Retry | Blocked/Paused | Completion | Failure | Cancellation)`

The actual persisted enum values must remain consistent with the current Rust domain and SQLite constraints. This conceptual flow is not permission to rename existing stored states without a migration and compatibility analysis.

### 1.1 Explicitly out of scope

- Live OpenAI / Anthropic / Gemini / Ollama provider integrations and API calls.
- A new general-purpose Agent planning engine. Use deterministic/manual task and graph assignment in this Mission; preserve an adapter seam for future Agent-assisted planning.
- New Graph node types or a replacement Graph compiler/scheduler.
- Local Engine IPC daemon / singleton process handoff (`REV-05`, Mission 05).
- OS Keychain implementation and complete Provider Secret settings UI (`REV-10 Part 2`, Mission 05).
- Remote multi-host orchestration, distributed queues, server deployment, web accounts, or multi-user collaboration.
- Automatic Git commit, push, merge, or deployment.

---

## 2. Required Outcomes

At completion, a user must be able to:

1. Create a Mission for a registered project and pin it to an existing Harness snapshot.
2. Define, inspect, order, update, and validate Tasks belonging to that Mission.
3. Bind a Task to a versioned Graph Definition (or explicitly mark it as not yet executable).
4. Start a Mission and have the Loop process Tasks in their declared order, subject to explicit execution policy.
5. Execute each Task through the existing Graph Runtime and retain the exact GraphRun / attempt linkage.
6. Run the authoritative ValidatorPort in the Loop `Validating` phase using the same implementation and deterministic result semantics as Graph `ValidatorNode` (`REV-01`).
7. Evaluate outcomes deterministically and record `Pass`, `RetryableFailure`, `EscalationRequired`, or `TerminalFailure` (or the exact existing enum equivalents after source inspection).
8. Retry only when both the configured retry budget and a fail-closed retry-safety assessment permit it.
9. Pause, resume, cancel, inspect, and recover Missions and Tasks without losing history.
10. Observe lifecycle progress, GraphRun linkage, validation reports, evaluations, approvals, recovery requirements, and audit/event history from both CLI and GUI.
11. Restart the application and recover the Loop from durable state rather than relying on in-memory task progress.

A Mission may be created and inspected without starting execution. A Task may exist without a Graph binding, but the Loop must refuse to execute it with a structured actionable error.

---

## 3. Architecture and Dependency Rules

### 3.1 Ownership boundaries

**`gantry-domain`**
- Own typed Mission / Task identifiers and shared lifecycle/value types where they are genuinely domain-level.
- Own pure state-transition validation where current architecture places it.
- Must not depend on SQLite, filesystem, Tauri, CLI, or provider SDKs.

**`gantry-loop`**
- Own Loop-specific orchestration contracts, task sequencing policy, evaluation model, bounded retry decision, retry-safety decision inputs, and pure transition logic.
- Use small typed ports / DTOs for Graph execution and persistence boundaries if needed.
- Must not depend on `gantry-app`, `gantry-storage`, `gantry-adapters`, CLI, or GUI.
- Must not duplicate Graph compiler or node scheduler behavior.
- Preserve use of `gantry_domain::ValidatorPort` and the Mission 03 `LoopValidatingRunner` seam.

**`gantry-graph`**
- Remains authoritative for Graph Definition, compilation, GraphRun execution semantics, node-level retry safety, GraphRun checkpoints and GraphRun recovery.
- Do not move Mission/Task lifecycle ownership into this crate.

**`gantry-harness`**
- Remains authoritative for Harness scanning, parsing, validation, and the single `AuthoritativeHarnessValidator` implementation.

**`gantry-app`**
- Own public `PlatformApi` use cases and orchestrate Mission/Task persistence, Loop policy, Graph Runtime calls, validation, approval wait states, audit, and event publication.
- Provide adapters between `gantry-loop` ports and existing Graph / storage services without introducing reverse dependencies.

**`gantry-storage`**
- Implement repository operations and transactional state changes using the existing SQLite connection / transaction conventions.
- Do not put orchestration policy in SQL repository methods.

**CLI and Desktop**
- Remain thin composition / presentation layers calling the same `gantry-app::PlatformApi` contract.
- No direct SQLite or filesystem access from React WebView.
- No duplicated Loop business logic in CLI commands or Tauri commands.

### 3.2 Crate dependency constraint

Retain the acyclic nine-package Workspace. Any new trait or DTO must be placed so that dependencies remain directed toward domain-level contracts. `gantry-app` may depend on `gantry-loop` and `gantry-graph`; neither may depend on `gantry-app`.

Before adding a dependency, explain why an existing crate or standard library capability is insufficient. Do not add async runtimes, queue frameworks, or workflow frameworks without an ADR-level justification and explicit scope approval.

### 3.3 One authoritative validation path (`REV-01`)

Use `gantry_domain::ValidatorPort` and `gantry_harness::AuthoritativeHarnessValidator` already introduced in Mission 03.

The Loop `Validating` phase must call the existing `LoopValidatingRunner` seam or a source-verified equivalent that delegates to that same port. Do not implement a second validator. Identical validation input and scope must produce deterministic status, diagnostics, and digest according to the existing contract.

---

## 4. Mission and Task Domain Model

Inspect existing `MissionStatus`, `TaskStatus`, `Mission`, `Task`, IDs, and SQL constraints before designing changes.

### 4.1 Mission

A Mission must carry or resolve:

- `mission_id`
- `project_id`
- pinned `snapshot_id` (must refer to an existing Harness snapshot)
- human-readable title / request / description supported by current schema or additive migration
- lifecycle status
- configured retry budget and execution policy
- creation / update / start / completion timestamps as supported by current conventions
- version / optimistic concurrency token if required by current architecture

A Mission must not silently switch its project or pinned Harness snapshot after execution has started. Any explicitly supported rebase must be a governed operation and preserve prior attempt history.

### 4.2 Task

A Task must carry or resolve:

- `task_id`, `mission_id`, stable `seq_no`
- title / description / input references as supported by current domain conventions
- lifecycle status and bounded attempt count
- optional pinned Graph Definition path / identifier / version / digest
- most recent GraphRun reference and complete historical GraphRun linkage
- deterministic result / failure summary references
- timestamps and optimistic version as required

Task ordering must be deterministic. Reordering tasks after execution begins must either be rejected or represented as an explicit versioned operation; silently changing the execution order is prohibited.

### 4.3 Attempt and evaluation model

- Preserve each attempt as an auditable historical record; do not overwrite prior GraphRuns or evaluation reports.
- Use the existing `loop_evaluations` table where its actual columns and constraints support the required record.
- One evaluation must identify the Mission, optional Task, attempt number, GraphRun (directly or by a stable documented relation), verdict, structured reason, and timestamps. If current schema cannot represent this without ambiguity, add an additive migration.
- Attempt numbering must be monotonic per Task (or per Mission if the existing model is explicitly mission-scoped) and protected against concurrent duplicate attempts.
- The current attempt and historical attempts must be distinguishable in CLI, GUI, and storage.

### 4.4 State machine compatibility

The reports describe existing state sets but do not replace inspection of actual enum definitions and SQL `CHECK` constraints.

Before implementation, produce a state mapping table:

`Existing Rust Variant → Existing SQL Value → Loop Meaning → Allowed Next States → Terminal/Resumable`

Rules:

- Reuse existing compatible states where possible.
- Do not invent a state in Rust without ensuring SQLite can persist it.
- Do not loosen a `CHECK` constraint silently.
- Do not reinterpret a terminal state as resumable.
- If additional persisted state is necessary, use an additive migration (`0004_...sql`) and document upgrade / rollback behavior. Since SQLite `CHECK` changes may require a table rebuild, analyze that carefully before writing the migration.
- If a safe additive migration cannot be designed without rewriting an immutable baseline migration, stop and report `BLOCKED` rather than changing v1–v3.

---

## 5. Engineering Loop Lifecycle

Implement a deterministic Loop coordinator with explicit transitions and durable state.

### 5.1 Required lifecycle phases

The conceptual phases are:

1. `Requested` — user request accepted and Mission created.
2. `Analyzing` — verify project, pinned Harness snapshot, Tasks, graph bindings, and policy constraints.
3. `Planning` — establish deterministic Task order and execution plan. For this Mission, plans may be user-authored or imported; do not claim autonomous AI planning.
4. `Executing` — dispatch the current Task to the Graph Runtime.
5. `Validating` — run the authoritative ValidatorPort using the pinned project / Harness context and relevant Task / Graph outputs.
6. `Evaluating` — record a deterministic evaluation verdict and reason.
7. `Retrying` — create a new bounded Task attempt only after retry-safety and budget checks pass.
8. `Paused` / `Blocked` / `WaitingApproval` / `NeedsIntervention` — use only states supported by existing contracts; preserve exact reason and resume requirements.
9. `Completed`, `Failed`, `Cancelled` — terminal Mission outcomes according to the chosen transition table.

Do not mechanically add all conceptual names as enum variants. Map to existing approved state vocabulary and document any required additive extension.

### 5.2 Deterministic execution policy

- Default Task ordering is ascending `seq_no`.
- Mission execution stops at the first Task that is not eligible to continue, unless an explicit, documented policy allows independent tasks to continue. Do not implement implicit parallel Task execution in this Mission.
- A Task without a valid pinned Graph binding cannot start.
- A Task starts at most one active attempt at a time.
- Repeating a command with the same idempotency key must not create duplicate Mission starts, Task attempts, GraphRuns, or evaluation records.
- Each GraphRun must use the existing Graph Runtime start / resume / cancel / recovery pathways.
- The Loop must not keep an SQLite write transaction open while Graph tools, Agent Providers, or validators execute.
- Persist phase transitions and events before/after external work with short transactions and explicit recovery markers.

### 5.3 Planning boundary

For M04, planning means validating and freezing a deterministic execution plan from the user-provided Mission / Task definitions and graph bindings. It does not mean introducing an autonomous planner or calling a live LLM.

If a planner port is introduced, it must be a pure seam with `Manual` / `Imported` origin semantics and deterministic validation. Any AI-generated plan must be explicitly deferred until a later Mission and must never be mislabeled as present functionality.

---

## 6. Graph Runtime Integration and Retry Safety

This is a critical Mission 04 gate.

### 6.1 GraphRun ownership

- The Loop decides **which Task** should run and **whether another attempt is allowed**.
- The Graph Runtime decides **how an individual GraphRun executes**.
- Each Task attempt starts a new GraphRun only through the existing `PlatformApp` / Graph service API.
- Persist the relation between `mission_id`, `task_id`, `attempt_no`, and `run_id`.
- Preserve the GraphRun's immutable definition snapshot, tool/provider pins, budgets, journal, checkpoints, lock, and recovery semantics from Mission 03.

### 6.2 Whole-Task retry must be fail-closed

M03-HARDEN-01 prevents unsafe node-level retries, but a Loop-level retry can still re-run an entire Graph and repeat a previously completed non-idempotent side effect. Mission 04 must explicitly close this cross-layer gap.

Before automatically retrying a Task, derive a durable `RetrySafetyAssessment` from the completed / failed GraphRun evidence, including at minimum:

- whether any non-idempotent Tool invocation may have produced a side effect;
- whether an incomplete non-idempotent `NodeIntent` exists;
- whether any node requires operator intervention;
- whether the failure is only a validation failure after successful side effects;
- whether the GraphRun is in `NeedsIntervention`, `WaitingApproval`, `Cancelled`, or another non-retryable state;
- whether all prior side effects are proven safe to replay under the current Tool contract.

Required decision categories (names may follow existing conventions but semantics must be explicit):

- `SafeToRetry`: evidence proves no unsafe side effect can be duplicated.
- `RequiresIntervention`: side effect outcome is uncertain or a non-idempotent effect already occurred and cannot be safely repeated.
- `NotRetryable`: terminal error, budget exhaustion, policy denial, cancellation, or other explicitly non-retryable result.

Rules:

1. Unknown or incomplete evidence means `RequiresIntervention`, never `SafeToRetry`.
2. A prior successful non-idempotent Tool invocation makes automatic whole-Task replay unsafe unless the Tool provides a separately verified idempotency / compensation contract. No such external contract is assumed in M04.
3. An incomplete non-idempotent NodeIntent must preserve Mission 03 `NeedsIntervention` behavior.
4. A validation failure after a graph has already performed non-idempotent effects must not blindly rerun the entire Graph.
5. `allow_non_idempotent_with_key` and `idempotency_key_template` remain insufficient to authorize retry under M03-HARDEN-01. Do not re-open keyed retries in this Mission.
6. Graph budget exhaustion (`BudgetExceeded`) is terminal for automatic retry and must not be converted into `WaitingApproval`.
7. Pending explicit approval is a wait / resume condition, not a failure to be automatically retried.
8. A `SafeToRetry` result must be persisted with its evidence / reason and linked to the evaluation record before the next attempt is created.

Add unit and integration tests proving the Loop cannot duplicate the Mission 03 mock non-idempotent side effect across whole-Task retries.

### 6.3 Retry policy

- Respect Mission retry budget, Task attempt limit, GraphRun outcome, error classification, and global resource budget.
- Retry only deterministic retryable failures and only when `RetrySafetyAssessment == SafeToRetry`.
- Do not retry validation `Fail`, policy / approval denial, `NeedsIntervention`, `BudgetExceeded`, user cancellation, or unknown errors unless a specific, documented policy classifies them as retryable and the safety assessment passes.
- Record every retry decision, rejected retry, attempt number, and reason in `loop_evaluations`, audit, and event stream.
- No unbounded retry, sleep loop, or silent retry. Backoff, if implemented, must be bounded, persisted / deterministic, and testable; do not hold locks while waiting.

---

## 7. Validation and Evaluation

### 7.1 Validation (`REV-01` integration)

- Call `gantry_domain::ValidatorPort` through the Mission 03 authoritative implementation.
- Use `ValidationScope::LoopValidatingPhase` or the exact current enum equivalent.
- Pin validation to the Mission's Harness snapshot / project context where the existing validator contract permits it.
- Persist a validation report and link it to the Mission / Task / GraphRun attempt without violating existing `validation_reports` constraints.
- Repeated identical input must produce deterministic status, ordered diagnostics, and report digest.
- Avoid running the same validation twice accidentally (for example, both an unconditional Loop validation and an equivalent duplicate Graph ValidatorNode) unless the plan explicitly requests two distinct scopes.

### 7.2 Evaluation

Implement deterministic evaluation rules; do not use an LLM to decide completion or retry in M04.

Minimum input evidence:

- GraphRun terminal / waiting / intervention status;
- Validator result and report digest;
- Task attempt count and remaining retry budget;
- RetrySafetyAssessment;
- approval / cancellation / policy status;
- structured error code and stage.

Minimum output:

- verdict;
- stable reason / error code;
- retry allowed boolean and reason;
- next Loop / Mission / Task state;
- relevant `run_id`, `task_id`, `attempt_no`, and validation report reference.

A missing validator result, missing GraphRun, corrupt snapshot, invalid state transition, or incomplete recovery evidence must not produce `Pass`.

### 7.3 Evaluation categories

Use the existing `loop_evaluations` verdict contract where possible. If the actual enum differs from the report vocabulary, create a documented mapping instead of silently changing storage. At minimum distinguish:

- successful completion;
- retryable failure (subject to Section 6 safety gate);
- escalation / intervention required;
- terminal failure.

---

## 8. Pause, Resume, Cancel, Approval, and Recovery

### 8.1 Pause / Resume

- Pause is cooperative and occurs at a well-defined safe boundary; do not terminate an in-flight external Tool call and pretend it was rolled back.
- Persist the pause request and current Mission / Task / GraphRun phase.
- Resume must reload durable state and continue from the latest valid GraphRun / Loop checkpoint.
- A Mission paused while a GraphRun is `WaitingApproval` must preserve that approval gate and must not silently grant or deny approval.

### 8.2 Cancel

- Cancellation propagates to the active GraphRun using the existing Graph cancellation contract.
- Preserve journal, checkpoints, tool invocation history, and audit trail.
- Do not label a Mission `Cancelled` until the active Task / GraphRun is at a safe terminal or recoverable boundary.
- Cancellation is idempotent.

### 8.3 Approval

- Reuse the single `GrantApproval` / `DenyApproval` contract (`REV-02`).
- The Loop must respect GraphRun `WaitingApproval`; it must not auto-approve, convert waiting to retry, or create duplicate approval requests on resume.
- An explicit approval decision must remain bound to the exact plan / graph snapshot / approval scope as defined in Missions 00–03.

### 8.4 Recovery

- On application restart, detect nonterminal Missions / Tasks and inspect their active GraphRun states.
- Recover GraphRuns only through existing `inspect_graph_recovery` / `recover_graph_run` pathways.
- Recover Loop state only after GraphRun recovery outcome is known.
- Do not create a new attempt while an earlier attempt is Running, WaitingApproval, Recovering, or NeedsIntervention.
- Unknown or contradictory persisted state transitions to a visible blocked / intervention condition and preserves evidence.
- Recovery must be idempotent and tested at important transition boundaries.

---

## 9. Persistence and SQLite Migration Policy

### 9.1 Existing tables

Inspect and reuse the existing tables, including where applicable:

- `missions`
- `tasks`
- `loop_evaluations`
- `graph_runs`
- `graph_node_executions`
- `checkpoints`
- `validation_reports`
- `execution_locks`
- `execution_journal`
- `event_stream`
- `idempotency_keys`
- `harness_snapshots`
- `projects`

The actual schema is authoritative. Do not assume a table or column exists solely because a prior report mentions it.

### 9.2 Migration rules

- `0001_initial_schema.sql`, `0002_mission_02_harness_governance.sql`, and `0003_mission_03_graph_tool_provider.sql` are immutable.
- Prefer using existing tables and adding only the minimum required structures.
- If additional fields, relations, indexes, or tables are necessary, add one additive, checksummed, transactional, idempotent `migrations/0004_mission_04_engineering_loop.sql` (or a clearly justified numbered equivalent).
- Do not create a migration solely to satisfy a preferred naming scheme.
- Document every new table / column / index / FK / CHECK and its owner.
- Existing Mission 01 and Mission 02 databases must upgrade through v4 without loss of Projects, Harness indexes, Change Requests, Graph definitions / runs, approvals, journals, checkpoints, or audit history.
- Validate both fresh DB creation through all migrations and real v3 → v4 upgrade.
- Preserve WAL, per-connection `foreign_keys = ON`, busy timeout, `BEGIN IMMEDIATE`, migration checksum, and integrity-check conventions.
- Avoid storing duplicate authoritative Graph Definition or Harness file contents in SQLite. Persist references, digests, snapshots, runtime state, and evaluation metadata according to existing Source-of-Truth policy.

### 9.3 Transaction boundaries

- Do not hold a SQLite write transaction while running Graph nodes, Tools, Provider calls, or Validator code.
- Use short transactions for state transition / lease / journal writes.
- Use optimistic version or fencing checks to reject stale Loop coordinators.
- Enforce one active Mission coordinator / Task attempt according to the existing lock model.
- Define lock key scope and acquisition order; avoid deadlocks between Mission, Task, GraphRun, and Harness locks.

---

## 10. Application API, CLI, and GUI

### 10.1 Shared Application API

Extend `gantry_app::PlatformApi` with use cases for at least:

**Mission**
- create Mission;
- list / get Mission;
- update permitted metadata before execution;
- validate Mission plan;
- start Mission;
- pause / resume / cancel Mission;
- inspect Mission status / timeline;
- inspect Mission recovery.

**Task**
- create / list / get Task;
- update permitted Task fields before execution;
- reorder Tasks only before execution or through an explicitly versioned operation;
- bind / validate Graph Definition;
- inspect Task attempts and evaluations;
- request an explicit retry only if policy and retry-safety allow it.

**Loop / Execution**
- advance / continue a Mission through a bounded orchestration operation;
- inspect Loop state;
- list evaluation records;
- inspect retry-safety decision;
- recover Loop state after restart.

Names may follow existing code conventions, but all operations must be discoverable and documented. Use structured DTOs and stable error codes. Long-running actions must return a durable execution / operation identifier and surface progress through the existing cursor-based `poll_events` contract.

### 10.2 CLI

Add corresponding CLI commands (suggested UX; reconcile with existing Clap layout):

- `gantry mission create|list|show|validate|start|pause|resume|cancel|status|history|recovery|recover`
- `gantry task create|list|show|update|reorder|bind-graph|attempts|retry`
- `gantry loop status|advance|evaluations|retry-safety`

Requirements:

- Support `--json` for machine-readable output where existing CLI conventions permit.
- Preserve deterministic exit-code mapping from Missions 01–03.
- Do not introduce CLI-only business logic.
- Existing `platform`, `storage`, `project`, `harness`, `change`, `approval`, `graph`, `tool`, and `provider` commands must not regress.

### 10.3 Desktop GUI

Add a first-class **Engineering Loop Workspace** to the existing Tauri / React UI.

Minimum views:

1. Mission Dashboard: project, status, pinned Harness snapshot, task progress, active run, remaining retry budget.
2. Mission Composer: create Mission, enter request / description, select project and Harness snapshot.
3. Task Planner: ordered Task list, task detail, Graph binding, preflight validation, reorder restrictions.
4. Loop Monitor: lifecycle phase, current Task / attempt, GraphRun state, progress, recent events.
5. Evaluation & Retry Review: validation report, verdict, structured failure reason, RetrySafetyAssessment and remaining budget.
6. Control Center: pause, resume, cancel, explicit retry request, recovery inspection.
7. History: prior attempts, GraphRuns, evaluations, approvals, validation reports, audit events.

GUI requirements:

- Use the existing `PlatformApi` through thin Tauri commands.
- Subscribe to / catch up from `poll_events(project_id, after_seq, limit)`; tolerate disconnect and resume by cursor.
- Show `WaitingApproval`, `NeedsIntervention`, `BudgetExceeded`, `Blocked`, and terminal states distinctly.
- Never show a retry button as executable when retry-safety is not `SafeToRetry`.
- Require confirmation for cancel and explicit retry where appropriate.
- Do not expose raw secret values or allow WebView direct database / filesystem access.
- Preserve existing Projects, Harness, Change Governance, Graph Studio, Tool, and Provider workspaces.

---

## 11. Event, Audit, and Observability Contract

Every durable Loop state transition must emit an event and an audit record where required by existing governance policy.

At minimum define stable event categories / names for:

- MissionCreated / MissionStarted / MissionPaused / MissionResumed / MissionCancelled / MissionCompleted / MissionFailed;
- TaskCreated / TaskStarted / TaskValidated / TaskEvaluated / TaskRetryScheduled / TaskBlocked / TaskCompleted / TaskFailed;
- LoopPhaseChanged;
- RetryDenied with structured reason;
- RecoveryRequiredDetected / RecoveryCompleted;
- GraphRunLinked / GraphRunCompleted / GraphRunFailed;
- ApprovalWaiting / ApprovalGranted / ApprovalDenied.

Avoid duplicate event emission when commands are retried with the same idempotency key. Redact secrets and sensitive provider / tool data. Event ordering must be stable and use existing sequence cursors.

---

## 12. Required Safety and Consistency Invariants

The implementation is not acceptable unless all of the following are enforced in code and tests:

1. A Mission belongs to exactly one registered Project.
2. A Mission pins an existing Harness snapshot; the pin does not silently drift during execution.
3. Every Task belongs to exactly one Mission and has a unique deterministic sequence position within that Mission.
4. A Task cannot execute without a valid Graph binding and a compatible pinned project / Harness context.
5. At most one active attempt exists for a Task.
6. Every Task attempt is linked to its own GraphRun and is preserved historically.
7. Loop never reimplements node scheduling or bypasses Graph Runtime policy.
8. Loop validation delegates to the single authoritative ValidatorPort (`REV-01`).
9. Retry requires both budget allowance and `SafeToRetry` evidence.
10. Unknown side-effect evidence is never classified as safe.
11. A non-idempotent side effect from a previous attempt cannot be blindly replayed by whole-Task retry.
12. `M03-HARDEN-01` remains effective; no keyed non-idempotent retry is reopened.
13. `NeedsIntervention`, `WaitingApproval`, `BudgetExceeded`, policy denial, and user cancellation are not silently converted into retryable failure.
14. A Mission / Task cannot be marked successful without the required Graph and validation evidence.
15. A missing or failed Validator result cannot produce a passing evaluation.
16. Repeated start / advance / cancel / resume / retry requests are idempotent or return a structured conflict without duplicate attempts.
17. Stale coordinators / workers are rejected using the current lock / fencing model.
18. No SQLite write transaction remains open across external execution.
19. Application restart can reconstruct Loop state from durable storage and event / journal records.
20. Mission history, GraphRun history, evaluation records, and audit events are append-preserving; no previous attempt is overwritten.
21. Existing GraphRun and Harness recovery behavior remains authoritative.
22. All user-visible state is consistent between CLI and GUI.

---

## 13. Testing Requirements

Add focused unit, integration, storage-upgrade, CLI, and GUI tests. Test names and file locations should follow repository conventions.

### 13.1 Domain / Loop unit tests

- Mission and Task state transition legality;
- deterministic Task ordering;
- invalid transition rejection;
- attempt number monotonicity;
- retry budget exhaustion;
- evaluation verdict mapping;
- RetrySafetyAssessment mapping;
- unknown evidence fails closed;
- cancellation / pause / resume policy;
- no duplicate advancement under repeated commands.

### 13.2 Graph / Loop integration tests

- one Task successfully executes a pinned GraphRun;
- a Mission with multiple Tasks executes in sequence;
- each Task attempt creates and preserves its GraphRun linkage;
- ValidatorPort is called through the authoritative Mission 03 path;
- validation pass completes Task and Mission correctly;
- validation failure is evaluated and does not create an invalid success;
- retryable pre-side-effect failure retries within budget;
- retry budget exhaustion becomes terminal / blocked according to the approved state mapping;
- Graph `WaitingApproval` pauses Loop and resumes only after explicit approval;
- Graph `NeedsIntervention` blocks whole-Task retry;
- `BudgetExceeded` is not retried or converted to approval;
- user cancellation propagates to active GraphRun;
- Mission restart / recovery restores correct phase and attempt;
- duplicate Mission start / Task advance does not duplicate work.

### 13.3 Mandatory cross-layer retry-safety tests

At minimum:

1. Non-idempotent Tool has not run and Graph fails safely before side effects → Loop may retry only if the assessment proves `SafeToRetry`.
2. Non-idempotent Tool completed, later node fails → Loop must deny automatic whole-Task retry.
3. Non-idempotent Tool has incomplete `NodeIntent` after crash → Loop must preserve `NeedsIntervention` and must not start another attempt.
4. Validation fails after non-idempotent side effect → no blind whole-Task retry.
5. Idempotent-only Graph has a retryable failure → bounded retry succeeds.
6. Unknown or corrupt journal / invocation evidence → `RequiresIntervention`.
7. M03-HARDEN-01 compile-time and runtime denials remain passing.

Tests must use deterministic mock tools / providers and temporary file-backed SQLite databases. Do not use live external APIs.

### 13.4 Storage and migration tests

- fresh DB applies v1 → v2 → v3 → v4 (if v4 is required);
- real Mission 03 v3 DB upgrades without loss;
- all old Projects, Harness data, Change Requests, approvals, Graph definitions / runs, journals, checkpoints, and audit records remain intact;
- FK / CHECK / unique / indexes verified;
- WAL, `foreign_keys = ON`, busy timeout, transaction rollback, migration checksum and idempotent reopen verified;
- concurrent duplicate start / advance requests do not create duplicate active attempts.

### 13.5 CLI / GUI tests

- Mission / Task CLI smoke tests, JSON output and error exit codes;
- existing CLI command regression suite;
- Tauri command delegates to the same Application use case;
- GUI tests for create, bind graph, start, progress, pause / resume / cancel, approval wait, retry denied, intervention and history;
- event cursor reconnect / catch-up behavior;
- no secret disclosure and no direct WebView DB / filesystem access.

### 13.6 Required quality gates

Run and report exact exit codes for:

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo tree --workspace --depth 1
cargo build -p gantry-cli
cargo build -p gantry-desktop
npm --prefix apps/desktop/ui test
npm --prefix apps/desktop/ui run build
```

Also execute CLI smoke tests against a temporary DB and verify migration status / integrity. Do not leave temporary DBs, WAL/SHM files, secrets, or generated build artifacts tracked.

Manual desktop window visual verification may be reported as `NOT PERFORMED` in a headless session; do not claim it passed unless actually performed.

---

## 14. Mission 00–03 Traceability and Deferred Work

Preserve the existing traceability register and update it without rewriting historical reports.

- `REV-01`: already resolved in Mission 03; Mission 04 must consume the same authoritative ValidatorPort, not reimplement it.
- `REV-02`: preserve the single `GrantApproval` / `DenyApproval` contract.
- `REV-03`: preserve `graph_runs.project_id NOT NULL` and nullable task linkage for standalone GraphRuns.
- `REV-04`: preserve approval target FK / CHECK invariants.
- `REV-05`: remains deferred to Mission 05 (Engine singleton lease and IPC handoff).
- `REV-06`: preserve `Drafting` exclusion and approval mode distinction.
- `REV-07`: preserve GraphRun and HarnessChange journal scopes and `NeedsIntervention` semantics.
- `REV-08`: preserve Windows Atomic Apply and recovery guarantees.
- `REV-09`: preserve the safe expression grammar and `BudgetExceeded` terminal behavior.
- `REV-10`: Part 1 remains implemented; Part 2 OS Keychain / secret settings remains Mission 05.
- M03-HARDEN-01: preserve unconditional fail-closed non-idempotent Tool retry policy.

Add new Mission 04 findings / technical debt to the current state and handover documents. Do not mark an item resolved without a corresponding test / source proof.

---

## 15. Required Documentation Deliverables

Create or update documents according to the repository's existing Mission conventions. Do not overwrite existing files.

### Required new files

1. `docs/history/MISSION-04/implementation-design.md`
   - actual Loop module boundaries;
   - Mission / Task state mapping table;
   - GraphRuntime / ValidatorPort integration;
   - retry-safety algorithm and evidence model;
   - concurrency / lock / transaction boundaries;
   - SQLite mapping and migration v4 (if any);
   - CLI / GUI API mapping;
   - decisions, trade-offs, and limitations.

2. `docs/history/MISSION-04/final-report.md`
   - final verdict;
   - baseline and preflight;
   - files created / modified / deleted;
   - implementation summary;
   - exact tests, commands, exit codes, test counts;
   - migration upgrade results;
   - retry safety and recovery evidence;
   - GUI verification boundary;
   - deferred items;
   - Git commit status (must be uncommitted unless separately approved).

3. `docs/history/MISSION-04/decision-summary.md` (only if this is the established convention in current Mission history; otherwise append decisions to the implementation design record and index without inventing a parallel format).

### Required state / index updates

- Update `docs/PROJECT_STATE.md` with Mission 04 completion, baseline / current Git state, test counts, migration version, open items, and next Mission proposal.
- Update `docs/history/mission-index.md` with Mission 04 status and links.
- Preserve all historical Mission 00–03 rows and records.
- Keep Mission 04 mission specification at `docs/missions/MISSION-04/mission.md` unchanged after execution.

---

## 16. File Scope and Change Control

Before implementation, report a proposed file plan grouped as:

- existing files to modify;
- new Rust source / tests;
- new migration (if necessary);
- CLI / Tauri / UI files;
- Mission 04 documentation;
- generated / ignored files.

Do not modify files outside the approved Engineering Platform repository.

Do not modify Mission 00–03 historical final reports, accepted ADRs, or immutable migrations v1–v3.

If implementation reveals a need for an out-of-scope architectural change, stop and report `BLOCKED` with the smallest proposed scope change. Do not silently expand scope.

The Mission 04 specification itself is user-provided input and must remain unchanged during implementation.

---

## 17. Security / Reliability Review Gates

Before declaring PASS, explicitly answer:

1. Can a Mission / Task be created for an archived or unavailable Project? What exact rule blocks it?
2. Can a Mission silently change its pinned Harness snapshot after start?
3. Can two Loop coordinators start the same Mission concurrently?
4. Can duplicate CLI / GUI commands create duplicate Task attempts?
5. Can the Loop accidentally retry a Graph after a non-idempotent side effect?
6. What exact durable evidence supports `SafeToRetry`?
7. What happens when evidence is incomplete or corrupt?
8. Does Graph `WaitingApproval` remain waiting through Loop resume?
9. Does cancellation preserve Graph journal / checkpoint data?
10. Can application restart reconstruct the active Mission and Task attempt?
11. Are SQLite write transactions released before Graph / Tool / Provider / Validator execution?
12. Are Mission / Task state values consistent between Rust and SQLite?
13. Can GUI and CLI show the same state and history?
14. Are all prior Mission 00–03 guarantees preserved?

Any unresolved critical safety answer means `BLOCKED` or `PARTIAL PASS`, never PASS.

---

## 18. Final Self-Audit

Perform a final read-only review after tests and before reporting.

### A. Architecture
- Harness / Loop / Graph responsibilities remain separate.
- Loop invokes Graph Runtime; no duplicate graph scheduler exists.
- Loop uses authoritative ValidatorPort.
- Nine Crate acyclic dependency direction remains valid.

### B. Lifecycle and persistence
- Mission / Task transition tables match Rust and SQLite.
- Every attempt and evaluation remains historically traceable.
- State survives application restart.
- No old migration is modified.

### C. Retry and recovery safety
- Whole-Task retry has a fail-closed side-effect safety assessment.
- M03-HARDEN-01 is not bypassed.
- Unknown / incomplete side-effect evidence blocks retry.
- WaitingApproval, NeedsIntervention, BudgetExceeded, and cancellation are handled correctly.

### D. Interfaces
- CLI and GUI share Application use cases.
- Event cursor reconnect works.
- Existing Harness / Graph / Tool / Provider commands and views do not regress.

### E. Quality
- All required gates pass.
- No secret / temp DB / build artifact is committed or left in tracked state.
- Git diff contains only Mission 04 approved files and changes.

### F. Documentation
- Implementation design and final report match actual code and tests.
- `PROJECT_STATE.md` and `mission-index.md` agree.
- Open decisions and deferred work are explicit.

---

## 19. Git Policy

- Do not run `git add`, `git commit`, `git push`, `git reset`, `git clean`, amend, or force-push during Mission 04.
- Do not change existing commits.
- At the end, report `git log -3 --oneline`, `git status --short --untracked-files=all`, `git diff --check`, `git diff --stat`, `git diff --name-status`, and untracked-file inventory.
- If Git baseline differs from the preflight record, stop and report.
- Commit / Push requires a separate explicit user approval after review.

---

## 20. Final Report Format

# Mission 04 — Engineering Loop Runtime & Mission/Task Orchestration 완료 보고서

### 1. Final Verdict
- `PASS` / `PARTIAL PASS` / `BLOCKED`
- concise evidence-based rationale

### 2. Repository / Baseline / Preflight
- repository root;
- baseline commit;
- initial Git status;
- toolchain versions;
- nine Crate inventory.

### 3. Mission / Task Domain and State Model
- actual Rust variants and SQL values;
- transition mapping;
- invariants and terminal / resumable rules.

### 4. Engineering Loop Implementation
- lifecycle coordinator;
- deterministic planning;
- task sequencing;
- attempt and evaluation model.

### 5. Graph Runtime / ValidatorPort Integration
- GraphRun linkage;
- authoritative validator usage;
- Graph wait / resume / cancel / recovery behavior.

### 6. Retry Safety and M03-HARDEN-01 Preservation
- RetrySafetyAssessment algorithm;
- evidence persisted;
- non-idempotent side-effect replay tests;
- denied retry examples.

### 7. SQLite / Migration
- migration version and exact schema changes;
- fresh DB and v3 upgrade tests;
- old data preservation.

### 8. CLI / Desktop GUI
- commands / PlatformApi methods;
- screens and user flows;
- event cursor behavior;
- GUI visual test status.

### 9. Validation Results
- every required command, exit code, test count;
- CLI smoke results;
- migration / integrity results.

### 10. Files Created / Modified / Deleted
- exact path inventory and counts;
- ignored build artifacts excluded.

### 11. REV / Technical Debt / Open Items
- resolved / deferred status with evidence;
- security / reliability limitations.

### 12. Git Status
- commit status must be uncommitted;
- diff and untracked inventory;
- no accidental changes to old migrations / Mission history.

### 13. Next Mission Proposal
- suggest Mission 05 only;
- do not start it.

---

## 21. Mission Completion Conditions

Mission 04 is `PASS` only if all are true:

1. Mission and Task can be created, validated, queried, and managed through shared Application APIs.
2. A Mission can execute multiple ordered Tasks through the existing Graph Runtime.
3. Every Task attempt links durably to a distinct GraphRun and evaluation record.
4. The Loop Validating phase uses the single authoritative ValidatorPort.
5. Evaluation is deterministic and fully traceable.
6. Retry is bounded by budget and a persisted fail-closed retry-safety assessment.
7. Whole-Task retry cannot repeat an already executed non-idempotent side effect without a verified safe contract.
8. `WaitingApproval`, `NeedsIntervention`, `BudgetExceeded`, pause, resume, cancel, and recovery semantics are correct.
9. Duplicate commands / concurrent coordinators cannot create duplicate active attempts.
10. Fresh database and real v3 → v4 upgrade pass (if migration v4 is added).
11. All required Rust / CLI / Desktop build / UI test gates pass.
12. Nine Crate acyclic DAG and existing CLI / GUI functionality remain intact.
13. Mission 00–03 documents, ADRs, and migrations v1–v3 remain unchanged.
14. `implementation-design.md`, `final-report.md`, `PROJECT_STATE.md`, and `mission-index.md` are updated consistently.
15. Final Git audit is clean of unexpected / prohibited changes; no commit or push is performed.
16. No Mission 05 work is started.

If any critical safety, persistence, or migration condition fails, report `PARTIAL PASS` or `BLOCKED`; do not weaken a condition to obtain PASS.

---

**END OF MISSION 04**
