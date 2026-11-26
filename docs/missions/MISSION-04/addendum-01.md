# Mission 04 Addendum 01 — Crash Recovery, Idempotency, Lifecycle, and Record Accuracy

- **Mission:** Mission 04 — Engineering Loop Runtime & Mission/Task Orchestration
- **Baseline:** `534c0df` (Mission 03)
- **Working tree:** Existing, uncommitted Mission 04 implementation. Preserve it; do not reset, stash, or replace it.
- **Purpose:** Resolve the four mandatory findings from the Mission 04 Final Git Audit (Second Pass).
- **Mode:** Targeted implementation and verification. No commit or push in this addendum.

## 1. Governing constraints

1. Preserve the existing nine-crate architecture and current Mission 04 implementation except for the narrowly required changes below.
2. Do not modify or replace `migrations/0001_initial_schema.sql` through `migrations/0004_mission_04_engineering_loop.sql`. The four existing migrations must remain byte-for-byte unchanged.
3. Do not modify Mission 00–03 history, architecture documents, ADRs, or the M03-HARDEN-01 protections.
4. Do not add a new crate, workflow framework, LLM SDK/provider, IPC daemon, or unrelated feature.
5. Do not broaden scope to the audit's optional improvements. In particular, do not change `LoopWorkspace` graph-rebinding behavior, add the three optional API wrappers, or replace row-mapper `.expect(...)` calls unless a mandatory fix demonstrably requires it.
6. Retain fail-closed behavior. An uncertain prior execution must never be automatically repeated merely to make recovery appear successful.
7. Run the relevant automated verification after implementation, but do not run `git add`, `git commit`, `git push`, `git reset`, or destructive cleanup. Report the worktree state for a separate final audit and explicit approval.

## 2. Required remediation

### F04-01 — Prevent orphan GraphRun replay after a crash (High / highest priority)

**Finding:** `advance_mission_locked` calls `start_graph_run_impl` before persisting the corresponding `task_attempts` row. A crash after a GraphRun has been created or a non-idempotent side effect has occurred, but before `insert_task_attempt`, can leave a `graph_runs` row with `task_id` and no matching `task_attempts` row. Current recovery paths only inspect active task attempts and can therefore start another GraphRun.

**Required safety behavior:** Detect this orphan state and fail closed. Do not automatically create another TaskAttempt or GraphRun, and do not replay the orphaned GraphRun unless an already-existing, audited recovery operation can prove it will resume without repeating external side effects. When that proof is unavailable, report/record the existing intervention-required outcome using the current domain and API contracts.

**Implementation requirements:**

1. Add a storage/repository query that identifies GraphRuns associated with a task (`graph_runs.task_id = task_id`) for which no `task_attempts.run_id` references the GraphRun. Use a left anti-join or equivalent; do not infer orphan status from `is_active` alone.
2. Inspect the orphan condition in all relevant paths before any new execution can be started:
   - `advance_mission_locked`
   - `inspect_mission_recovery_impl`
   - `recover_mission_impl`
   The check must cover every task eligible for the next advance/recovery, not only rows already represented by an active TaskAttempt.
3. If an orphan is found, return the existing intervention-required result (or the closest established fail-closed recovery result), include enough identifiers to diagnose the Mission, Task, and orphan GraphRun, and prevent creation of another TaskAttempt/GraphRun.
4. Keep the original GraphRun and its journal/checkpoint/effect evidence intact. Do not delete, detach, or silently mark the orphan as harmless.
5. Ensure repeated inspection/recovery requests remain blocked and do not cause additional GraphRun starts or external tool invocations.
6. Keep locking and transaction boundaries consistent with existing Mission → GraphRun lock ordering. Do not hold a SQLite write transaction while invoking Graph/Tool/Agent execution.

**Required regression test:** Add a deterministic fault-injection test through the public Loop/Application execution path. It must simulate the crash window after the GraphRun and the relevant side effect are persisted/performed but before `task_attempts` is inserted. Do not manually call `insert_task_attempt` to construct the condition. After the injected interruption:

- the GraphRun exists and has the task association;
- no matching TaskAttempt exists;
- recovery inspection reports intervention required (not `SafeToResumeLoop`);
- recovery/advance does not create a second GraphRun or TaskAttempt;
- a side-effect invocation counter remains exactly one, including after repeated recovery attempts.

The test failpoint must be test-only or otherwise inaccessible to normal production execution. Do not introduce a general-purpose production fault-injection switch.

### F04-02 — Apply idempotency to Mission and Task creation (Medium)

**Finding:** `create_mission_impl` and `create_task_impl` ignore `ctx.idempotency_key`, unlike the other lifecycle operations. Repeating a CLI create request with the same global `--idempotency-key` may create duplicates and conflicts with the implementation design's stated contract.

**Required behavior:** Apply the existing `execute_idempotent` mechanism to both create operations, using the established idempotency storage and conflict semantics. A missing key must preserve the current normal create behavior.

**Implementation requirements:**

1. `create_mission_impl` must use `execute_idempotent` with a stable operation scope and canonical request-payload hash.
2. `create_task_impl` must do the same, including the parent Mission identity and all request fields that affect the created Task.
3. Replaying the same key with the same logical payload must return the original result/identifier and must not insert another Mission or Task.
4. Reusing the same key with a different logical payload must return the existing idempotency-conflict outcome; it must not silently return a mismatched object or create a duplicate.
5. Exclude generated identifiers and timestamps from the request payload hash unless the client explicitly supplied them. Use the project's existing canonicalization and idempotency conventions rather than inventing a second scheme.
6. Preserve transaction atomicity between the idempotency record and the created entity.

**Required tests:** For both Mission creation and Task creation, cover: first request with a key; same-key/same-payload replay returns the same ID and leaves exactly one row; same-key/different-payload request is rejected as a conflict. Also retain coverage for requests without an idempotency key.

### F04-03 — Resolve Paused → Retrying lifecycle transition (Medium)

**Finding:** `request_task_retry_impl` attempts to move a Mission from `Paused` to `Retrying`, but `MissionStatus::can_transition_to` currently rejects that transition.

**Required behavior:** An explicit, otherwise-valid request to retry a retryable Task in a paused Mission must follow a documented and legal lifecycle path. For this addendum, treat an explicit task-retry request as an intentional resumption of that Mission's retry execution and permit `Paused → Retrying` in the Mission transition matrix.

**Implementation requirements:**

1. Add only the `Paused → Retrying` transition required by the existing retry operation. Do not broadly relax transitions from `Paused` or terminal states.
2. Confirm the retry operation still applies all existing RetrySafety gates; this lifecycle adjustment must not bypass `SafeToRetry` or permit `RequiresIntervention` / `NotRetryable` cases.
3. Ensure the subsequent retry/advance lifecycle transitions remain valid and eventually enter the existing execution path.
4. Keep Task status transitions consistent with the current model; do not add new statuses unless the existing API cannot express the required behavior.

**Required tests:** Add a domain transition test for `Paused → Retrying`, a negative test for unrelated prohibited transitions, and an application-level test proving that a paused Mission can request a retry only when RetrySafety permits it and then proceeds through the normal execution lifecycle.

### F04-04 — Correct Mission 04 implementation records (Medium-High)

**Finding:** The implementation design and final report contain statements that do not match the code and tests.

Update only the Mission 04 records necessary to make them factually accurate:

- `docs/history/MISSION-04/implementation-design.md`
- `docs/history/MISSION-04/final-report.md`

Required corrections:

1. Remove the claim that `confirm_non_idempotent_intervention = true` permits a `RequiresIntervention` retry. The current retry DTO does not expose that field and the implementation rejects every retry decision other than `SafeToRetry`. Document the actual contract after code remediation; do not claim manual override support unless separately implemented and tested (it is out of scope here).
2. Correct the validation-failure rule: `validation_failed` currently produces `NotRetryable` (`NOT_RETRYABLE_VALIDATION_FAILURE`). Do not describe a successful GraphRun with failed Loop validation as `SafeToRetry`.
3. Rewrite the seven retry-safety test-case descriptions so each case number and description matches the actual test source in `crates/gantry-storage/tests/mission_04_loop.rs`. At minimum, reflect the audited mapping: Case 1 = pre-side-effect transient failure; Case 5 = idempotent-only transient failure; Case 6 = corrupt checkpoint; Case 7 = M03-HARDEN-01 non-idempotent retry rejected at bind. BudgetExceeded is covered by a separate test function, not one of those seven cases. Inspect the source for Cases 2–4; do not guess their descriptions.
4. Correct CLI command documentation to match `apps/cli/src/main.rs`. The current Mission commands are `create`, `list`, `show`, `history`, `validate`, `start`, `pause`, `resume`, `cancel`, `status`, `recovery`, `recover`; Task commands are `create`, `list`, `show`, `update`, `reorder`, `bind-graph`, `attempts`, `retry`; Loop commands are `status`, `advance`, `evaluations`, `retry-safety`.
5. Correct the Tauri registered command count to 23, based on `apps/desktop/src-tauri/src/lib.rs`, and list names only if verified against the registration block.
6. Keep the design statement that Mission/Task creation supports idempotency only after F04-02 is implemented and tested. Otherwise explicitly mark it as unsupported/deferred; do not leave an untrue contract.
7. Ensure the final report distinguishes automated tests/builds from the manual Desktop GUI visual smoke test, which was not performed in the audited report. Do not claim visual GUI verification.

Do not edit older Mission histories (M00–M03), architecture documents, or ADRs.

## 3. Scope boundaries and protected behavior

The following remain unchanged:

- Migration v1–v4 schemas and migration history.
- Mission 00–03 commits, history, architecture, and ADR records.
- Graph Runtime ownership of node scheduling and execution.
- M03-HARDEN-01: non-idempotent Tool retry with multiple attempts remains rejected at compile/runtime/bind protections. Do not re-enable keyed non-idempotent retries.
- RetrySafety fail-closed rules for corrupt/missing evidence, uncertain side effects, `NeedsIntervention`, `BudgetExceeded`, policy/permission/schema failures, validation failures, and non-idempotent retry-unsafe conditions.
- No real external LLM provider, daemon, IPC, or keychain work in this addendum.

## 4. Verification and acceptance criteria

The addendum is complete only when all of the following are true:

1. The orphan GraphRun crash-window test passes without manually inserting a TaskAttempt, and repeated inspection/recovery cannot trigger a duplicate side effect or GraphRun.
2. Mission and Task creation idempotency tests pass for same-key replay, conflicting payload, and no-key behavior.
3. Paused-Mission retry transition and application-level retry tests pass without weakening RetrySafety.
4. Mission 04 design/final-report statements match the actual implementation, test names/cases, CLI commands, and Tauri registration count.
5. All existing Mission 04 Rust and UI tests still pass; run the repository's established format, check, clippy, build, UI test/build, and CLI smoke checks that are applicable.
6. Migration v1–v4 files and Mission 00–03 protected records remain unchanged.
7. `git diff --check` passes (line-ending conversion notices may be reported separately from whitespace errors).
8. Produce a remediation report listing exact files changed, tests and commands run with results, each finding's resolution, remaining limitations, and the final `git status --short --untracked-files=all` / diff summary.

## 5. Stop conditions

Stop and report `BLOCKED` without broadening scope if:

- The orphan GraphRun cannot be distinguished reliably from a normal active/recoverable GraphRun using persisted evidence.
- A safe fail-closed recovery result cannot be expressed with the existing domain/API contracts without changing protected schemas.
- Idempotency cannot be made transactionally consistent with the current storage mechanism.
- The Paused → Retrying change would bypass a lifecycle or RetrySafety invariant.
- Any protected Migration, M00–M03 record, or M03-HARDEN-01 protection would need to change.

Do not commit or push. A separate READ-ONLY final Git audit and explicit user approval are required after remediation.
