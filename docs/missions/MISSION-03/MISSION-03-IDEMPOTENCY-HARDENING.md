# Mission 03 Addendum — Non-Idempotent Tool Retry Fail-Closed Hardening

- Addendum ID: `M03-HARDEN-01`
- Parent Mission: `MISSION-03`
- Baseline: `a68f2ea` (`origin/master`)
- Mode: `IMPLEMENTATION + TESTING + DOCUMENTATION`
- Git: **NO ADD / COMMIT / PUSH**
- Purpose: Resolve the pre-commit READ-ONLY audit GAP in non-idempotent Tool retry handling.

---

## 1. Decision

**Do not accept Mission 03 in its current state and do not commit it yet.** Apply the conservative, fail-closed option explicitly permitted by the audit:

> Until Gantry has a complete end-to-end idempotency contract for Tool executors, a non-idempotent Tool MUST NOT be configured for automatic retry, even when `allow_non_idempotent_with_key = true` and `idempotency_key_template` is non-empty.

The current `allow_non_idempotent_with_key` field and `idempotency_key_template` may remain in Graph Definition v1 for forward compatibility, but they MUST NOT be interpreted as proof that retry is safe. A graph that requests multiple attempts for a non-idempotent Tool must fail static compilation with a deterministic, documented error. The runtime must independently fail closed if an invalid or stale compiled plan reaches execution.

This is an intentional safety limitation, not an implementation of keyed retry. Do not claim that `idempotency_keys` currently deduplicates Tool side effects.

## 2. Why This Option Is Selected

The audit found that:

1. The compiler currently permits the keyed non-idempotent retry combination.
2. Runtime template rendering and non-empty key validation are missing.
3. The Tool invocation boundary does not connect the supplied key to a durable, executor-enforced deduplication contract.
4. The existing crash recovery path correctly escalates uncertain non-idempotent `NodeIntent` to `NeedsIntervention`.

A platform-side SQLite record alone cannot prove exactly-once external side effects if a process crashes after the side effect but before recording completion. Safe keyed retries require an explicit ToolExecutor capability/contract and deduplication at the side-effect boundary. That larger feature is deferred until the executor contract is designed and tested end-to-end.

## 3. Required Implementation

### 3.1 Static compiler guard

Inspect the current validation in `crates/gantry-graph/src/compiler.rs` (audit reference approximately lines 835–852).

Change the compile-time rule so that:

- If a Tool is non-idempotent and its configured `max_attempts` allows more than one total attempt, compilation is rejected unconditionally.
- `allow_non_idempotent_with_key = true` MUST NOT bypass this rejection.
- A non-empty `idempotency_key_template` MUST NOT bypass this rejection.
- Keep or introduce a deterministic error code. Prefer the existing `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE` if its semantics remain accurate; otherwise introduce a clearly named unsupported/unsafe code and update all references consistently.
- The diagnostic must explain that keyed retry is not currently supported because the Tool executor does not yet guarantee end-to-end deduplication.
- Preserve existing behavior for idempotent Tools and single-attempt non-idempotent Tools.

Do not silently rewrite `max_attempts`, drop retry configuration, or auto-convert the operation to idempotent.

### 3.2 Runtime defense-in-depth

Inspect `crates/gantry-app/src/graph_service.rs` (audit references approximately lines 1848–1850, 1941–1951, and 2367–2384).

Before dispatching a Tool invocation and before any retry attempt:

- Re-check the Tool's effective idempotency classification and retry configuration.
- Reject execution if a non-idempotent Tool is configured for more than one attempt, regardless of `allow_non_idempotent_with_key` or template presence.
- Return a structured, deterministic error consistent with the compiler diagnostic; do not invoke the executor.
- Ensure this check cannot be bypassed by a stale, deserialized, manually constructed, or otherwise invalid compiled plan.

Do not implement partial template rendering or claim keyed retry support in this addendum. The safest supported behavior is to reject the unsafe configuration.

### 3.3 Preserve existing recovery guarantees

Do not weaken the existing rule: after a crash, an uncertain non-idempotent `NodeIntent` must go to `NeedsIntervention`; it must never be automatically replayed merely because an idempotency-key template or boolean flag is present.

### 3.4 Tests (required)

Add deterministic tests that prove:

1. A non-idempotent Tool with multiple attempts and no key is rejected by the compiler.
2. A non-idempotent Tool with multiple attempts, `allow_non_idempotent_with_key = true`, and a non-empty template is ALSO rejected by the compiler.
3. The runtime guard rejects an invalid/stale compiled plan for that same keyed configuration before the executor is called.
4. The executor invocation count remains zero in the rejected runtime case.
5. An idempotent Tool retains its existing permitted retry behavior.
6. A non-idempotent Tool configured for a single attempt remains executable.
7. Existing crash recovery still transitions uncertain non-idempotent work to `NeedsIntervention`.

Tests must assert error codes and relevant state transitions, not only that an error occurred.

## 4. Future Re-enablement Contract (Design Only)

Record the following as a deferred capability. Do not implement it now:

- Explicit `ToolExecutorPort` capability declaring durable idempotency-key support.
- Deterministic key rendering with a documented allowlist of placeholders and strict rejection of unresolved/unknown placeholders and empty results.
- Stable key reuse across retries for the same logical operation; distinct keys for distinct graph runs and loop iterations.
- Binding the key to `tool_id`, pinned `tool_version`, and a canonical request-payload digest.
- Same key + same payload must return the original result without repeating the side effect; same key + different payload must fail deterministically.
- Concurrency-safe claim/complete semantics and well-defined handling of an `InProgress` record.
- A clear rule for uncertain outcomes after process crash. The executor or external side-effect system must provide durable deduplication; otherwise recovery remains `NeedsIntervention`.
- Tests for duplicate concurrent invocation, retry after transient failure, crash after side effect but before completion persistence, payload mismatch, and process restart.

Do not imply that Gantry's existing generic `idempotency_keys` table alone provides these guarantees.

## 5. Scope and File Constraints

Before editing, inspect the repository's current `AGENT_ENTRYPOINT.md`, `docs/WORK_PROTOCOL.md`, Mission 03 mission specification, current compiler/runtime implementation, Tool executor traits, and relevant tests. Follow the repository's specified file ownership and change-control rules.

Only modify files necessary for this hardening, expected to be limited to:

- `crates/gantry-graph/src/compiler.rs` and/or its existing tests
- `crates/gantry-app/src/graph_service.rs` and/or its existing runtime test module
- Relevant existing Tool/Graph tests
- `docs/history/MISSION-03/implementation-design.md`
- `docs/history/MISSION-03/final-report.md`
- `docs/PROJECT_STATE.md` and `docs/history/mission-index.md` only if required by `WORK_PROTOCOL.md`

Do not modify:

- Mission 00 architecture documents or ADRs
- Mission 01 or Mission 02 immutable reports/design records
- `migrations/0001_initial_schema.sql`
- `migrations/0002_mission_02_harness_governance.sql`
- `migrations/0003_mission_03_graph_tool_provider.sql`, unless the implementation proves a schema change is strictly necessary; if so, STOP and report before making it
- Unrelated Graph Runtime, Agent, Tool, GUI, or CLI functionality

Do not add a new Crate. Do not add a database migration for the fail-closed implementation unless strictly required and explicitly justified.

## 6. Verification Requirements

Run and report exact exit codes for:

- `cargo fmt --all -- --check`
- `cargo check --workspace --all-targets`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo test --workspace`
- `cargo build -p gantry-cli`
- `cargo build -p gantry-desktop`
- `cargo tree --workspace --depth 1`
- `npm --prefix apps/desktop/ui test`
- `npm --prefix apps/desktop/ui run build`

Also report targeted test names and prove all seven cases in §3.4.

Do not claim manual GUI visual verification unless a real desktop window was opened and inspected. Retain `NOT PERFORMED` if the environment is headless.

## 7. Documentation and Audit Trail

Update the Mission 03 implementation design and final report to record:

- The audit-discovered keyed non-idempotent retry gap.
- The explicit fail-closed decision.
- Compiler and runtime guard behavior.
- New regression tests and their results.
- The fact that keyed non-idempotent retries remain unsupported/deferred.
- The future re-enablement contract from §4.

Preserve the original Mission 03 implementation history and accurately distinguish the initial audit finding from the corrective result. Do not erase the prior 47-test result; add the post-hardening verification result separately.

Update project state and mission index according to existing repository rules. Do not start Mission 04.

## 8. Git Restrictions and Final Report

- Baseline must remain `a68f2ea` until the user separately approves commit/push.
- Do not run `git add`, `git commit`, `git push`, `git reset`, amend, or force push.
- Do not modify committed Mission 00–02 history.
- At the end, report changed/created/deleted files, test counts, exact commands and exit codes, remaining limitations, and final Git status.
- If the actual code structure differs from the paths or assumptions above, inspect and adapt narrowly; if the required safe behavior cannot be implemented within this scope, stop as `BLOCKED` and explain why.

**Completion condition:** PASS only when both compiler and runtime reject keyed non-idempotent retries, the regression tests prove no executor call occurs, all existing tests/builds pass, and the documentation clearly states that end-to-end keyed retry is not yet supported. Otherwise report BLOCKED/PARTIAL and do not commit.
