# Mission 03 — Graph Runtime, Tool Registry & Agent Provider Contracts

- Mission ID: `MISSION-03`
- Mission Name: Graph Runtime, Tool Registry & Agent Provider Contracts
- Phase: Core Execution Runtime
- Working Mode: `IMPLEMENTATION + TESTING + DOCUMENTATION`
- Baseline Commit: `a68f2ea` (Mission 02)
- Required Prior Baselines: `92e3654` (Mission 00), `5517914` (Mission 01), `a68f2ea` (Mission 02)
- Primary Language: Rust
- Database: SQLite (WAL), additive migrations only
- Interfaces: Rust CLI + Tauri 2 / React / TypeScript Desktop GUI
- Status: `NOT STARTED`
- Git Commit / Push: prohibited unless separately approved by the user

---

## 0. Mission Entry Rule

This file is the sole detailed execution specification for Mission 03. Before doing any work, read `AGENT_ENTRYPOINT.md` and follow its prescribed document order, then read the current `docs/WORK_PROTOCOL.md`, `docs/PROJECT_STATE.md`, `docs/history/mission-index.md`, the accepted architecture documents/ADRs, and the Mission 00–02 implementation and final reports relevant to this scope.

The intended repository path is `C:\projects_ai\gantry`. Do not assume that the current working directory is the repository root; discover and verify it.

The expected baseline is:

```text
HEAD: a68f2ea7ea90f5de7af383645269c54080ef0cbf
Branch: master
Remote: origin/master
```

### 0.1 Mandatory Preflight

Before modifying any file:

1. Verify the repository root and that it is the Gantry repository, not GOAD or the legacy Python Harness repository.
2. Verify `HEAD` is exactly `a68f2ea7ea90f5de7af383645269c54080ef0cbf` and `master` is synchronized with `origin/master`.
3. Run `git status --short --untracked-files=all`. The working tree must be clean. Do not stash, reset, checkout, clean, or otherwise alter pre-existing user changes.
4. Verify the Mission 00 and Mission 01 baselines and Mission 02 commit are present in history.
5. Read the actual current source, migrations v1/v2, and Mission 00 accepted ADRs. Do not rely solely on this mission document or previous summaries where the repository source can answer the question.
6. Verify the nine existing Cargo packages and their dependency direction. Do not create a tenth crate or change package names without a separately approved architecture decision.
7. Verify the existing Graph, Loop, Validator, Tool, Provider, Journal, Checkpoint, Lock, Event, and Approval contracts before planning changes.
8. Verify the current CLI and Desktop command/event contracts and current test/build commands.
9. Verify the currently available Rust/MSVC and Node/npm toolchains without installing or changing system-wide tools.

If any preflight condition is not met, report `BLOCKED` and stop before changing files. Do not try to make the baseline match the expected value by changing Git history.

---

## 1. Mission Objective

Implement the first usable, durable Graph execution foundation for Gantry while preserving the accepted architecture:

`Project Harness → Engineering Loop → Graph Runtime`

Mission 03 focuses on three connected capabilities:

1. **Graph Runtime** — versioned graph definitions, deterministic validation/compilation, bounded control flow, execution scheduling, durable node/run state, cancellation, checkpointing, restart recovery, and observable events.
2. **Tool Registry** — typed tool definitions, schemas, capabilities, permission declarations, registration/resolution, invocation records, execution boundaries, and testable mock tools.
3. **Agent Provider Contracts** — provider/model abstractions, request/response and capability contracts, normalized errors/usage, secret references, and deterministic mock providers. Live commercial provider integrations are not required in this mission.

All core use cases must be accessible through the shared Rust Application layer and exposed consistently through CLI and Desktop GUI. The GUI must become a working Graph Studio / execution workspace, not merely a placeholder screen.

This mission also resolves `REV-09` and establishes the single Validator execution path required by `REV-01` without prematurely implementing the full Engineering Loop engine planned for Mission 04.

---

## 2. Fixed Architecture Constraints

The following are already approved and are not open for reinterpretation in this mission:

- Rust is the implementation language for all core/backend logic.
- SQLite is the runtime database; preserve WAL, foreign-key, transaction, migration checksum, and single-source-of-truth rules.
- The existing nine package names remain `gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-app`, `gantry-storage`, `gantry-adapters`, `gantry-cli`, and `gantry-desktop`.
- Desktop remains Tauri 2 + React + TypeScript.
- CLI and GUI call the same `gantry-app` Application use cases/contracts. Do not duplicate business rules in either interface.
- Configuration source of truth remains project filesystem/Git. Graph definitions are canonical JSON under the project's `.gantry/graphs/` directory, unless existing accepted docs specify a more precise compatible layout.
- Runtime execution state, run snapshots, node executions, tool invocations, checkpoints, journals, approvals, and events belong in SQLite.
- Do not modify historical migrations `0001_initial_schema.sql` or `0002_mission_02_harness_governance.sql`. Add a new numbered migration only when the inspected current schema requires it.
- Do not weaken approval, path, integrity, lock, journal, or recovery safeguards.
- Do not implement Local Engine IPC/daemon in this mission; ADR-0003's Hybrid seam remains for the later process-model mission.
- Do not introduce a new crate, runtime framework, plugin system, or scripting language without proving necessity and recording a blocking proposal for user approval.

---

## 3. In-Scope Deliverables

### 3.1 Graph Definition Contract

Implement a versioned, canonical JSON Graph Definition contract.

Required capabilities:

- Stable `graph_id`, `project_id` scope, semantic/version identity, schema version, metadata, node collection, edge collection, declared input/output contracts, and execution policy/budget declarations.
- Stable node IDs and edge IDs; deterministic serialization and hashing.
- Typed node configuration and typed input/output values. Avoid untyped arbitrary JSON wherever a domain type can be defined.
- Explicit graph definition version and compatibility handling.
- Duplicate ID detection, missing node references, invalid ports, incompatible edge types, unreachable nodes, invalid entry/terminal topology, and invalid control-flow detection.
- Static compile/validation must not execute tools, providers, filesystem mutations, or user expressions.
- Graph definition files must be bounded by documented size and count limits and validated before being registered or run.
- Unknown schema versions and unknown security-sensitive fields must fail closed.
- A graph run must execute against an immutable, hash-bound definition snapshot, not a mutable live file that can change mid-run.

Preserve the accepted ADR-0006 execution principle: the ordinary graph core is acyclic; repetition is represented only by explicit bounded loop semantics. Do not permit arbitrary unbounded cycles.

### 3.2 Node Contract and Node Executor Model

Inspect the existing seven node-type contracts in `gantry-graph` and preserve compatible public names and semantics. Do not invent a replacement node taxonomy without documenting a concrete incompatibility.

For every supported node type define:

- Configuration schema and validation rules.
- Typed input/output ports.
- Execution lifecycle and result type.
- Retry eligibility and idempotency/side-effect classification where relevant.
- Timeout and cancellation behavior.
- Error classification and propagation behavior.
- Persistence and observability requirements.

The node execution boundary must be independent of Tauri, CLI, SQLite implementation details, and any concrete provider SDK. Node handlers receive only the explicitly granted context and capabilities.

At minimum, the supported contracts must cover the accepted architecture's agent, tool, validator, decision/condition, parallel, and bounded-loop concepts. Reconcile this with the actual seven node types found in source and accepted architecture documents; document any intentionally non-executable structural node (for example entry/exit) explicitly.

### 3.3 Graph Compiler and Static Validator

Implement a deterministic compile/validate pipeline:

`Load → Parse → Schema Validate → Semantic Validate → Type/Port Check → Control-Flow Check → Resource/Budget Check → Compile Plan`

The compiler must:

- Never execute a node.
- Produce stable diagnostics with code, severity, graph/node/edge location, and remediation context.
- Produce a deterministic compiled representation/hash for the exact canonical graph bytes and compiler/schema version.
- Reject ordinary cycles and malformed `BoundedLoopNode` constructs.
- Enforce maximum graph size, node count, edge count, nesting depth, parallelism, loop iterations, retry count, and declared budgets.
- Validate references to registered Tool IDs and Agent Provider/Model profiles without resolving or exposing secrets.
- Validate all graph-to-project ownership and configuration paths.

### 3.4 REV-09 — Safe Decision Expression Contract

Resolve the Mission 00 `REV-09` requirement.

Implement a restricted, side-effect-free expression language for `DecisionNode` and bounded-loop continuation conditions.

Requirements:

- No `eval`, shell, JavaScript, Python, WASM, SQL, dynamic library, or arbitrary code execution.
- Expressions operate only on a typed, immutable evaluation context derived from declared graph inputs and prior node outputs.
- Define and document a small grammar. It must support only the operators required by current use cases, such as typed equality/inequality and ordered comparisons, boolean `and`/`or`/`not`, parentheses, existence checks, and safe JSON Pointer/path lookup.
- Type mismatch, missing required path, invalid operator/type combination, parse failure, excessive expression length/depth, or evaluation budget exhaustion must return a structured error; do not silently coerce values.
- Evaluation must be deterministic and resource bounded.
- Add property, boundary, malformed-input, and adversarial tests.

**Budget exhaustion decision:** a graph-level hard budget exceeded without an explicitly configured approval checkpoint must transition to a terminal `Failed` result with a stable error code such as `BudgetExceeded`. It must not silently become `WaitingApproval`. `WaitingApproval` is allowed only when a separately declared approval node/policy explicitly requests it. Apply this rule consistently to token, step, elapsed-time, loop-iteration, and parallelism budgets.

### 3.5 Bounded Loop Semantics

Implement `BoundedLoopNode` as an explicit structured construct, not a general graph back-edge.

Required controls:

- `max_iterations` must be present, positive, and below a configurable hard ceiling.
- Define initialization, body, continuation condition, exit output, and per-iteration state scope.
- Persist the current iteration and loop path so that recovery resumes the correct iteration.
- A loop condition is evaluated with the restricted expression evaluator.
- Cancellation, timeout, retry, budget exhaustion, and recovery behavior must be specified for mid-loop interruption.
- Nested loops must have a documented maximum depth and combined iteration budget.
- Tests must prove there is no path to an unbounded loop.

### 3.6 Graph Execution Scheduler and Runtime

Implement an execution runtime that can:

- Create a run from a validated graph snapshot.
- Schedule eligible nodes according to dependencies and conditions.
- Execute sequential and bounded parallel work under configured limits.
- Record node states, attempts, input/output references, timing, errors, and side-effect metadata.
- Support retry with bounded attempts and deterministic policy; do not automatically retry non-idempotent side effects unless the operation has an explicit idempotency key/contract and recovery proof.
- Support run cancellation and cooperative node cancellation.
- Enforce per-node and whole-run timeout/budgets.
- Propagate errors deterministically and mark skipped/blocked descendants clearly.
- Prevent duplicate execution using existing lock/idempotency facilities.
- Publish lifecycle events through the shared event contract.
- Keep the scheduler deterministic for the same graph, inputs, and recorded outcomes, except where parallel completion ordering is explicitly represented as runtime data.

The runtime must not hold a SQLite transaction open while invoking an external Tool or Agent Provider. Persist the intent/state transition, release DB transaction/connection resources, execute under the applicable lock/capability boundary, then persist the result and journal transition.

### 3.7 Durable Run Snapshot, Journal, Checkpoint, and Recovery

Reuse and extend the Mission 01/02 tables and contracts. Inspect the actual schema before deciding whether a v3 migration is required.

Required semantics:

- A run pins `project_id`, graph identity/version, canonical graph hash, compiled plan/compiler version, validated input digest, and immutable definition snapshot (or an equivalent immutable content-addressed reference with a proven retention guarantee).
- Persist run and node state transitions using a transactionally consistent journal.
- Use the existing `execution_locks`, fencing tokens, `execution_journal`, `checkpoints`, `idempotency_keys`, `tool_invocations`, and `event_stream` structures where suitable.
- Add an additive migration only if required. Do not rewrite v1/v2 history or destructively reshape user data.
- Recovery must detect stale/incomplete runs and classify node outcomes as safe-to-resume, safe-to-replay, already-completed, or `NeedsIntervention`.
- Never blindly replay an unknown/non-idempotent Tool invocation.
- A recovery attempt must be idempotent and auditable.
- Checkpoint payloads must be versioned, size-bounded, and integrity-checked.
- A changed graph file must not alter an already-created run.
- Do not delete journal, checkpoint, backup, or invocation records merely to make tests pass.

Define and test the exact transition behavior for at least `Queued`, `Running`, `WaitingApproval`, `Recovering`, `NeedsIntervention`, `Completed`, `Failed`, and `Cancelled` (plus any existing accepted states). Ensure invalid transitions fail closed.

### 3.8 Tool Registry and Tool Execution Contract

Implement a typed Tool Registry with:

- Stable `tool_id`, version, display name, description, input/output schema, capability declaration, permission requirement, side-effect classification, idempotency metadata, timeout/resource limits, and availability status.
- Registry operations: register, update/version, list, inspect, resolve, enable/disable, compatibility check, and removal/deprecation policy.
- Tool identity and version must be pinned in the graph run snapshot.
- Validate inputs and outputs against declared schemas at the execution boundary.
- Record every invocation, correlation ID, run/node reference, timing, outcome, retry, and redacted error data.
- Enforce project/workspace scope and least privilege.
- Use a `ToolExecutorPort`/equivalent abstraction with test doubles. Keep concrete implementations in the approved adapter boundary.
- A tool cannot grant itself capabilities or bypass approval/policy checks.

**Safety boundary:** this mission must not add an unrestricted shell/terminal tool, arbitrary script execution, unrestricted filesystem writer, or arbitrary network client. Implement registry/contract/execution controls and deterministic test tools only, unless a narrowly scoped, read-only built-in tool is explicitly allowed by the existing policy and documented. All side-effecting tools must be explicitly permissioned and auditable.

### 3.9 Agent Provider and Model Contracts

Implement provider-neutral contracts, not a hard-coded single vendor integration.

Required contracts:

- `AgentProvider`/`AgentProviderPort` identity, provider kind, version, availability, and capabilities.
- Model profile identity and provider binding.
- Request: system/developer/user/task context references, structured messages, tool availability, output constraints, stop/cancellation, and token/time budgets.
- Response: structured content, finish reason, provider/model identity, usage accounting, tool-call proposals (not direct execution authority), and correlation IDs.
- Capabilities: streaming support, structured output, tool calling, context/token limits, multimodal flags where relevant, and rate-limit metadata.
- Normalized provider errors: authentication, configuration, rate limit, timeout, transient transport, invalid request, content/output contract failure, and provider unavailable.
- Secret values must never be stored in SQLite or emitted into UI/events/logs. Persist only opaque `secret_ref` values using the already-approved reference scheme (`keychain://` / `env://`) and validate references without resolving them in display queries.
- Provider/model configuration must be project/global scoped deliberately and must not leak one project's credentials to another.
- Provider calls must be mockable and deterministic in tests.

Do not implement live OpenAI/Anthropic/Gemini/etc. network calls or provider SDK dependencies in Mission 03. No real API keys, credentials, or external network access are required. Add a mock provider and contract/conformance tests. Actual vendor adapters can be a later mission after explicit approval.

### 3.10 REV-01 — Single Validator Execution Path

Resolve the architecture ambiguity recorded in Mission 00 and deferred by Mission 02.

Choose and implement exactly one validation service/port as the authoritative implementation for both:

1. A `ValidatorNode` executed in a graph.
2. The Engineering Loop's `Validating` phase (full Loop orchestration remains Mission 04, but its contract and integration seam must be established now).

Requirements:

- No duplicate validator rules or independent validation implementations.
- Define the canonical request/result contract, scope, version, diagnostics, and correlation IDs.
- `ValidatorNode` must delegate to the authoritative validation port/service.
- The Loop's planned `Validating` phase must call the same authoritative port/service.
- Add tests proving both entry paths invoke the same validator implementation and yield equivalent results for identical input.
- Document ownership and dependency direction so no crate cycle is introduced. If the current accepted crate boundaries cannot support this cleanly, stop and report a design conflict instead of adding reverse dependencies.

### 3.11 CLI Capabilities

Expose the core Graph, Tool, and Provider contract functions via CLI commands. Exact command spelling should follow existing CLI conventions and be documented in `--help`.

Required command groups include equivalent capabilities for:

- Graph: validate, inspect/list, run, status/show, cancel, resume/recover, execution trace.
- Tool: list, inspect, validate definition, enable/disable (permission-gated).
- Agent Provider: provider/model profile list/inspect/validate configuration; do not reveal secret values.
- Existing Project/Harness/Change/Approval commands must continue to work without behavior regression.

CLI output must support human-readable and `--json` forms with stable error/exit-code semantics.

### 3.12 Desktop GUI Capabilities

Extend the existing Tauri/React application using the same `gantry-app` use cases and event contracts.

Required Graph Studio / Runtime views:

- Graph list and project association.
- Graph definition view/editor with schema diagnostics and validation result.
- Visual node/edge representation sufficient to inspect dependencies, branch/loop structure, and node configurations.
- Graph run creation and confirmation of the exact graph version/hash and input set.
- Live execution view: node state, dependency status, attempts, duration, logs/diagnostics, budget, and event timeline.
- Run cancel/resume/recovery controls with permission and state guards.
- Approval and `NeedsIntervention` states clearly visible; no hidden auto-approval.

Required Tool/Provider views:

- Tool catalog and detail view including version, schemas, permissions, side effects, and enabled state.
- Provider/model profile catalog and capability view.
- Secret references shown only as masked/opaque presence; never expose resolved values.
- Validation/configuration errors shown with actionable diagnostics.

GUI must not directly read/write SQLite or bypass Application API. Tauri commands remain thin adapters. Event subscriptions must support reconnect/cursor-based catch-up so a temporarily disconnected UI can recover current run state.

A headless environment may not support manual visual inspection. Report automated UI tests/build separately from manual desktop visual smoke testing; never claim the latter was performed unless it actually was.

---

## 4. Recommended Responsibility Mapping (Verify Against Existing Code)

Keep the existing nine Crates. The following is a responsibility target, not permission to violate existing dependency rules:

- `gantry-domain`: typed IDs, value objects, lifecycle enums/state transition invariants, normalized error/result data that belongs in the domain.
- `gantry-graph`: Graph Definition DTOs, node/edge contracts, canonicalization, expression parser/evaluator, compiler, deterministic static validation, bounded control-flow model, pure scheduler decisions.
- `gantry-loop`: Mission/Task execution contracts and the future Loop `Validating` integration contract; do not implement the full Mission 04 Loop engine here.
- `gantry-harness`: authoritative Harness validator implementation or the existing validation core; expose a stable contract without adding runtime/provider dependencies.
- `gantry-app`: shared use cases, graph run orchestration, tool/provider registry application services, approval/permission enforcement, ports, event/cursor contracts, CLI/GUI Application API.
- `gantry-storage`: SQLite repositories, transaction boundaries, migrations, run snapshots, state/journal/checkpoint persistence.
- `gantry-adapters`: concrete filesystem/clock/process-safe/test adapters as explicitly allowed; provider and tool mocks; no unrestricted execution adapters.
- `gantry-cli`: composition root and CLI commands only.
- `gantry-desktop`: Tauri thin bridge only; React UI remains under `apps/desktop/ui`.

The implementation must preserve the approved acyclic dependency DAG. Domain and graph core must not depend on Tauri, CLI, concrete SQLite, UI, or vendor SDKs. `gantry-app` must not depend on concrete storage/adapters. Concrete adapters implement Application/Core ports in the existing allowed direction.

If a responsibility does not fit these boundaries, document the conflict and request a design decision. Do not silently add a crate or reverse a dependency.

---

## 5. Persistence and Migration Requirements

1. Inspect `0001_initial_schema.sql`, `0002_mission_02_harness_governance.sql`, and actual repository behavior before designing storage changes.
2. Preserve v1 and v2 migration files byte-for-byte.
3. Use existing tables where their semantics fit; do not duplicate existing source-of-truth data.
4. Graph Definition files remain filesystem/Git configuration source of truth. SQLite stores immutable run-time snapshots/digests and execution state only.
5. Tool/Provider registry configuration source-of-truth must be explicitly decided: project-scoped definitions may be filesystem-backed; runtime discovery/status and invocation history may be SQLite-backed. Do not store credentials/secrets.
6. Add `0003_*.sql` only if required by inspected schema. Migration must be additive, checksummed, transactional, idempotently recognized, and tested from both a fresh database and a real v2 database containing Mission 01/02 records.
7. Test foreign keys, unique constraints, status constraints, transaction rollback, WAL configuration, migration checksum mismatch handling, and preservation of prior data.
8. Use `BEGIN IMMEDIATE` consistently with existing storage design. Never keep a DB write transaction open during Tool/Provider execution.
9. Use explicit indexes for the actual query patterns; do not add speculative indexes without rationale.
10. Define retention/cleanup rules without deleting audit or journal evidence needed for recovery.

---

## 6. Security, Reliability, and Resource Limits

The following are required invariants:

- Graph files and tool/provider configuration are validated before use.
- Graph run inputs and outputs are type-checked and size-bounded.
- Decision expressions are parsed by the restricted grammar only; arbitrary execution is impossible.
- Graph cycles are rejected except explicit bounded-loop constructs.
- Every loop, retry, parallel branch, tool invocation, and provider request is bounded.
- Every Tool invocation is permission-checked at execution time, not only at registration time.
- Agent output is untrusted data. Proposed tool calls are proposals; the Application layer must independently resolve and authorize the Tool before execution.
- No provider secret value is persisted or exposed in errors, traces, events, CLI, or GUI.
- Non-idempotent unknown outcomes transition to `NeedsIntervention`; never blind-replay.
- Use current Lock/Fencing Token mechanisms for run exclusivity and stale-worker rejection.
- Cancellation is cooperative and persisted; cancellation does not erase journal evidence.
- All security failures fail closed with stable error codes and audit events.
- Limit diagnostic/error payloads and redact paths/secrets according to existing policy.

Document default limits and make them configurable only within an enforced hard ceiling. At minimum, define graph file bytes, node/edge counts, nesting depth, expression bytes/depth, max loop iterations, max total steps, parallel workers, per-node timeout, total run timeout, input/output bytes, tool/provider response bytes, retries, and checkpoint bytes.

---

## 7. Testing and Verification Requirements

### 7.1 Rust Quality Gates

Run and report exact exit codes for:

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo tree --workspace --depth 1
cargo build -p gantry-cli
cargo build -p gantry-desktop
```

No warnings under the configured Clippy gate. No dependency cycle. All existing Mission 01/02 tests must continue to pass.

### 7.2 Graph Contract and Compiler Tests

At minimum:

- Canonical serialization/hash determinism.
- Supported schema version and unknown-version rejection.
- Duplicate node/edge IDs and missing references.
- Port/type compatibility.
- Invalid entry/exit topology and unreachable nodes.
- Ordinary cycle rejection.
- Valid/invalid bounded loops, nesting and iteration ceilings.
- Restricted expression grammar parse/evaluation, type mismatch, missing path, injection-like strings, depth and length limits.
- Token/step/time/parallelism/iteration budget exhaustion transitions.
- Graph change after run creation does not mutate pinned run snapshot.

### 7.3 Runtime, Persistence, and Recovery Tests

At minimum:

- Sequential execution and dependency ordering.
- Conditional branch selection.
- Bounded loop termination and iteration persistence.
- Parallel limit enforcement.
- Retry limits and idempotency policy.
- Timeout and cancellation.
- Event sequence/cursor replay and reconnect.
- Run/node journal consistency and checkpoint restoration.
- Crash/fault injection before/after node intent, side effect, result persistence, and checkpoint.
- Safe replay for idempotent operations only.
- Non-idempotent uncertainty becomes `NeedsIntervention`.
- Duplicate run/cancel/resume request idempotency.
- Concurrent worker fencing and stale lease rejection.
- Fresh DB migration and real Mission 02 v2 upgrade preserving all pre-existing data.

### 7.4 Tool and Provider Contract Tests

At minimum:

- Duplicate Tool ID/version conflict and deterministic resolution.
- Input/output schema failures.
- Permission denial at invocation time.
- Disabled/unavailable Tool rejection.
- Side-effect/idempotency metadata enforcement.
- Invocation audit/redaction.
- Mock provider conformance.
- Provider error normalization.
- Model capability compatibility checks.
- Secret reference display/redaction; tests must prove no secret value is serialized or logged.
- Agent-proposed Tool call requires independent Application authorization.

### 7.5 REV-01 Tests

Prove that a Graph `ValidatorNode` and the future Loop `Validating` entry path use the same authoritative validation implementation/port and produce equivalent diagnostics for identical inputs. Do not implement the full Mission 04 Loop lifecycle merely to satisfy this contract.

### 7.6 UI Tests and Build

Run the existing UI tests and build:

```powershell
npm --prefix apps/desktop/ui test
npm --prefix apps/desktop/ui run build
```

Add tests for Graph Studio, run monitor, Tool/Provider views, secret masking, approval and `NeedsIntervention` display. Ensure existing Projects/Harness/Change Governance screens continue to work.

### 7.7 CLI Smoke Tests

Exercise Graph validate/run/status/cancel/resume/recover, Tool list/inspect, Provider/model profile inspection, JSON output, and stable error codes using temporary project/database fixtures. Do not use real external credentials or network services.

---

## 8. Mission 00/02 Review Traceability

Preserve the full REV register and update only statuses supported by actual implementation and tests.

- `REV-01`: RESOLVE by one authoritative Validator port/service used by Graph ValidatorNode and the Loop Validating contract.
- `REV-09`: RESOLVE by the safe restricted DecisionNode expression grammar and explicit budget-exhaustion transition.
- `REV-05`: remains deferred to the Local Engine Process / multi-process handoff mission unless this mission discovers a direct blocker. Do not implement the engine daemon here.
- `REV-10`: Mission 02 rollback request already implemented; preserve its status and Mission 05 secret settings split.
- `REV-08`: Mission 02 Windows Atomic Apply implementation remains authoritative; do not regress it.
- `REV-02/03/04/06/07`: preserve resolved status and add regression tests where affected.

Do not mark any review item `RESOLVED` merely because a type or placeholder exists. Require implementation, tests, and traceable evidence.

---

## 9. Documentation and History Deliverables

Create or update only the following Mission 03 records and active project status/index files as allowed by `WORK_PROTOCOL.md`:

1. `docs/history/MISSION-03/implementation-design.md`
   - Actual Crate/module responsibilities and dependency diagram.
   - Graph Definition schema/version and canonicalization rules.
   - Node/edge and expression contracts.
   - Scheduler/loop/retry/budget semantics.
   - ValidatorPort single-path design (REV-01).
   - Tool Registry and Agent Provider contracts.
   - Runtime persistence, migration mapping, Journal/Checkpoint/Recovery.
   - CLI/GUI Application API and event contracts.
   - Security boundaries, limits, test strategy, decisions/deviations.
2. `docs/history/MISSION-03/final-report.md`
   - Final verdict, exact changed files, test commands and exit codes, migrations, security review, limitations, REV traceability, Git state, next proposal.
3. Update `docs/PROJECT_STATE.md` with Mission 03 status, current architecture state, unresolved items, and next approved action.
4. Update `docs/history/mission-index.md` with Mission 03 status and report links; preserve all prior entries and attempts.
5. If an architecture-level choice not already covered by accepted ADRs is necessary, create a new ADR under `docs/decisions/` with `PROPOSED` status and record that explicit user approval is required. Do not silently mark it ACCEPTED.

The Mission 03 specification must remain at `docs/missions/MISSION-03/mission.md`. Do not put the executable mission specification under `docs/history/`.

---

## 10. File and Change Scope

### Allowed

- Modify existing files directly required for Graph Runtime, Tool Registry, Provider Contracts, Application API, CLI, GUI, and SQLite persistence.
- Add source modules inside the existing nine approved crates and existing app directories.
- Add additive migration `0003_*.sql` only if necessary.
- Add targeted Rust/TypeScript/SQL tests and fixtures.
- Create the Mission 03 history records listed in Section 9.
- Update `docs/PROJECT_STATE.md` and `docs/history/mission-index.md` under the existing history rules.
- Add a narrowly justified ADR as `PROPOSED` when needed.

### Prohibited

- Modify or delete Mission 00 accepted ADRs/baseline records or Mission 01/02 immutable final reports and implementation design records.
- Modify `migrations/0001_initial_schema.sql` or `migrations/0002_mission_02_harness_governance.sql`.
- Add a tenth Cargo crate or rename approved packages.
- Introduce live vendor AI provider integrations, real API credentials, or external provider network calls.
- Introduce unrestricted shell/script execution, unrestricted filesystem writes, or arbitrary network Tool execution.
- Implement Local Engine daemon/IPC or multi-process singleton handoff (`REV-05` is deferred).
- Implement the full Engineering Loop lifecycle reserved for Mission 04.
- Weaken approval, hash, permission, lock, journal, audit, or recovery rules.
- Run `git add`, `git commit`, `git push`, `git reset`, `git clean`, force operations, or rewrite prior commits.
- Start Mission 04 or any later mission.

If a required change falls outside the allowed scope or conflicts with accepted ADRs, stop and report `BLOCKED` with evidence and a minimal decision request.

---

## 11. Git and Baseline Safety

- Do not create a commit or push. Mission 03 Git operations require separate explicit user approval.
- Preserve `a68f2ea` and all prior commit history.
- Do not stage any file.
- Before work, require a clean tree and expected baseline.
- Before final report, run `git status --short --untracked-files=all`, `git diff --check`, `git diff --stat`, `git diff --name-status`, and `git ls-files --others --exclude-standard` from repository root.
- Identify ignored build outputs/runtime DB files separately; never delete user data.
- Report all modified/created/deleted files, including documentation and generated files.
- Verify Mission 00/01/02 immutable history and migration v1/v2 checksums are unchanged.

---

## 12. Completion Gates

Mission 03 can be reported `PASS` only when all applicable gates pass:

1. The approved nine-crate dependency DAG remains acyclic and no reverse dependency is introduced.
2. Canonical, versioned Graph Definition parsing and deterministic compilation work.
3. Ordinary cycles are rejected; explicit bounded loops are safe and bounded.
4. The restricted expression language is deterministic, type-safe, side-effect-free, and tested against malformed/adversarial inputs.
5. Budget exhaustion behavior is explicit and tested.
6. Sequential, conditional, parallel, retry, timeout, cancellation, and bounded-loop execution work within limits.
7. Run/node state, journal, checkpoint, events, and recovery persist and recover consistently.
8. Unknown non-idempotent outcomes are never blindly replayed and become `NeedsIntervention` where appropriate.
9. Tool Registry validates schemas, capability requirements, permission, invocation, and audit.
10. Agent Provider contracts are provider-neutral, mock-tested, and do not leak secrets; no real provider integration is introduced.
11. Graph ValidatorNode and Loop Validating contract share one authoritative Validator implementation/port (`REV-01`).
12. CLI exposes the required operations through the shared Application API.
13. Desktop GUI exposes Graph Studio/runtime, Tool and Provider management, and relevant execution states through the shared Application API.
14. All Rust, UI, migration, CLI smoke, security, recovery, and regression tests pass.
15. Mission 00/01/02 history and migration v1/v2 remain unchanged.
16. Required Mission 03 design/final reports and project state/index updates are complete.
17. Git is left uncommitted and no later Mission is started.

If a non-blocking manual desktop visual inspection cannot be performed in a headless environment, explicitly report `NOT PERFORMED` and distinguish it from automated build/UI tests. Do not claim full GUI visual verification.

---

## 13. Final Report Format

The final response and `docs/history/MISSION-03/final-report.md` must include:

1. Final verdict: `PASS`, `PARTIAL PASS`, or `BLOCKED`.
2. Repository root, baseline HEAD, branch/remote, preflight result.
3. Implemented Graph Runtime capabilities and actual node types.
4. Graph Definition canonicalization, compiler, expression grammar, cycle/loop/budget rules.
5. Scheduler, concurrency, retry, timeout, cancellation behavior.
6. Run snapshot, Journal, Checkpoint, Event, Lock, and Recovery design/results.
7. Tool Registry and permission/invocation/audit contracts.
8. Agent Provider/Model contract and mock test results; explicitly state no live providers were called.
9. REV-01 and REV-09 traceability with exact source/test evidence; other REV statuses preserved.
10. SQLite migration decision; if v3 exists, table/index/constraint changes and real v2 upgrade proof.
11. CLI and GUI feature list and verification boundary.
12. Exact validation commands, exit codes, test counts, warnings, and any skipped tests.
13. Complete created/modified/deleted file inventory and counts.
14. Security limitations, technical debt, open decisions, and deferred items.
15. Git status and confirmation no commit/push was performed.
16. Mission 04 proposal and prerequisites; do not start it.

---

## 14. Stop Conditions

Stop immediately and report `BLOCKED` if:

- The expected baseline/branch/clean-tree preflight fails.
- A required schema or contract conflicts with accepted ADRs and cannot be resolved within current scope.
- Implementation requires a new crate, reverse dependency, unsafe unrestricted execution, live provider secret, or unauthorized external network call.
- A migration would require modifying v1/v2 or cannot preserve real existing data.
- A recovery path cannot prove whether a non-idempotent side effect occurred.
- Permission/approval/hash/fencing invariants cannot be maintained.
- Existing Mission 00/01/02 immutable records are at risk.
- A target file already exists where this mission requires a new history document and overwrite is not explicitly allowed.

Do not guess, silently weaken invariants, broaden scope, or continue after a blocking failure.

---

## 15. Handover and Next Mission

After Mission 03 completion, update the project handover summary so a fresh CLI session can understand the state by reading only the entrypoint, project state, mission index, this mission's specification, and the Mission 03 implementation/final reports.

The expected next mission is **Mission 04 — Engineering Loop Runtime & Mission/Task Orchestration**, including the full Loop lifecycle, Mission/Task scheduling, retry/evaluation policy, and integration with the Graph Runtime and authoritative ValidatorPort.

Mission 04 must not start automatically. Stop after the Mission 03 final report and wait for explicit user approval.

---

**END OF MISSION 03**
