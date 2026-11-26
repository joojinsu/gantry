# Mission 04 Residual Safety Hardening — Addendum 03

## RS02-AUDIT-01: Atomic GraphRun Lock Ownership During Mission Cancellation

- **Mission:** `MISSION-04`
- **Addendum:** `03`
- **Baseline commit:** `28ad9581d0594086651643ba0567c4eb0a7ebede`
- **Prerequisite working-tree state:** Addendum 02 implementation is present but not yet committed.
- **Mode:** IMPLEMENTATION + TESTING; Git write operations are prohibited until a separate approval.
- **Scope:** Resolve only `RS02-AUDIT-01` from the Mission 04 Residual Safety Hardening Final Git Audit.

---

## 1. Context and confirmed finding

The Addendum 02 implementation checks whether `run:{run_id}` is active by reading execution-lock information, then calls `cancel_graph_run_impl`. The cancellation path does not own the corresponding GraphRun execution lock. A concurrent `resume_graph_run` or `recover_graph_run` can therefore acquire the lock after the read-only check and begin driving the same run while Mission cancellation updates its status.

The audit identified this as a TOCTOU race in `cancel_mission_inner`. This Addendum must close that race for every GraphRun that Mission cancellation intends to cancel, without modifying the protected Graph Runtime implementation.

## 2. Required outcome

Mission cancellation must not mutate any GraphRun or mark any Task/Mission as Cancelled unless it has acquired and retained exclusive `run:{run_id}` execution-lock ownership for every cancellation target and has verified each target's terminal state.

The implementation must preserve the existing lock order:

1. `mission:{mission_id}`
2. `run:{run_id}` in ascending lexical `run_id` order

Never acquire a Mission lock while holding a GraphRun lock.

## 3. Required implementation

### RS02-03-A — RAII GraphRun lock guard

Add a private `GraphRunLockGuard` (or equivalent narrowly-scoped abstraction) in `crates/gantry-app/src/loop_service.rs` using the existing `StoragePort::acquire_execution_lock` and `release_execution_lock` contracts.

Requirements:

- The guard owns exactly one `run:{run_id}` lease and records the lock owner/token data required by the existing storage API.
- Acquisition failure, lease conflict, malformed/expired lease metadata, or uncertain ownership must fail closed. Do not continue to cancellation on a read-only `is_graph_run_lock_active == false` result alone.
- Drop must perform best-effort release so early returns do not intentionally leak locks. Provide an explicit release path so release errors can be surfaced before returning success.
- Do not silently treat a failed release as a successful cancellation. If lease ownership cannot be confirmed through the operation, return a typed conflict/intervention error and preserve a non-success Mission state.
- Reuse the existing lease semantics and lock-owner conventions; do not invent a second locking protocol.
- Inspect the actual `StoragePort` signatures and current `ExecutionLockManager` behavior before implementation. Do not guess argument order, TTL units, or owner identity format.

### RS02-03-B — Collect and pre-acquire every cancellation target before side effects

Refactor `cancel_mission_inner` so it performs a read-only discovery phase first, collecting the union of:

- every active `TaskAttempt` GraphRun (`is_active == true`), and
- every nonterminal Orphan GraphRun associated with every Task in the Mission.

Then:

1. Deduplicate by `run_id`.
2. Sort all `run_id` values in ascending lexical order.
3. Acquire and retain every corresponding `run:{run_id}` guard before calling `cancel_graph_run_impl`, updating any TaskAttempt, changing any Task status, or changing Mission status.
4. If any acquisition fails, release all already-acquired guards and stop before any cancellation side effect. Use the existing Fail-Closed error path, distinguishing active-attempt conflict (`GRAPH_CANCEL_INCOMPLETE`) from orphan cancellation uncertainty (`ORPHAN_GRAPH_CANCEL_INCOMPLETE`) where the existing API supports that distinction.
5. Do not cancel a subset of targets and then discover that another target is locked.

The `mission:{mission_id}` guard must remain held throughout target discovery, GraphRun lock acquisition, cancellation, verification, and final Mission/Task state transition.

### RS02-03-C — Revalidate under owned locks, then cancel

After all target locks are held and before the first cancellation side effect:

- Re-read the current active TaskAttempts and nonterminal Orphan GraphRuns.
- Confirm that every currently known cancellation target is included in the acquired guard set.
- If a newly discovered target is not locked, do not cancel any target yet. Either acquire the additional lock(s) in ascending order without violating the global order (release all run locks and restart the acquisition phase), or fail closed. Do not acquire a lower-sorted lock while retaining a higher-sorted lock.
- Re-read each GraphRun using `get_graph_run_impl` while its run lock is held.
- Call `cancel_graph_run_impl` only for a run that is still nonterminal. Leave already-terminal runs untouched.
- After cancellation, re-read the GraphRun while still holding its run lock and verify that its status is terminal.
- Preserve existing Journal, Checkpoint, Tool invocation, and Orphan evidence. Never synthesize a TaskAttempt for an Orphan.
- Keep all run locks through Step C's Task/Mission state updates. Release only after the state transition has completed or the operation has failed closed.

The read-only `is_graph_run_lock_active` helper may remain as diagnostic evidence, but it must not be the concurrency primitive that authorizes cancellation.

### RS02-03-D — Final orphan-set verification before Step C

Immediately before the Step C transition to `TaskStatus::Cancelled` / `MissionStatus::Cancelled`, query all Mission Tasks again for nonterminal Orphan GraphRuns.

- If any newly observed nonterminal Orphan exists, do not mark the Mission Cancelled. Attempt safe lock acquisition and cancellation only by restarting the complete sorted pre-acquisition phase; otherwise fail closed using `ORPHAN_GRAPH_CANCEL_INCOMPLETE`.
- Preserve the existing behavior that `Requested` Missions remain `Requested` when escalation rules require it, and that uncertain cancellation transitions to `Blocked`/intervention rather than `Cancelled`.
- Do not claim that this final read alone is an atomic barrier against external `start_graph_run(task_id=...)`. The existing Graph Runtime entry point is outside this Addendum's allowed modification scope. If the implementation cannot fully serialize new Orphan creation with Mission finalization, document this remaining boundary explicitly and do not overstate the guarantee.

### RS02-03-E — Preserve existing cancellation semantics

The following behaviors must remain unchanged:

- Already-terminal Orphan GraphRuns are not passed to `cancel_graph_run_impl`.
- Existing Active Attempt cancellation semantics and TaskAttempt history are preserved.
- Failed/uncertain cancellation does not mark the Mission `Cancelled`.
- Repeated `cancel_mission` remains idempotent.
- Existing F04-01 Orphan recovery blocking and M03-HARDEN-01 non-idempotent retry protections remain intact.
- No changes to `crates/gantry-app/src/graph_service.rs`, `crates/gantry-graph/src/compiler.rs`, `crates/gantry-graph/src/schema.rs`, or existing migrations.

## 4. Required deterministic regression tests

Add tests in `crates/gantry-storage/tests/mission_04_loop.rs` that exercise the public Application/Storage paths. Do not directly insert TaskAttempt rows to construct the race.

### Test RS02-03-T1 — External run lock prevents cancellation before any side effect

- Create a Mission with at least two cancellation targets (for example, an active Attempt and a nonterminal Orphan, or two nonterminal Orphans).
- Acquire one target's `run:{run_id}` lock through the same public StoragePort contract using a competing owner.
- Call `cancel_mission`.
- Assert cancellation fails closed.
- Assert no target GraphRun was newly cancelled by this call, no TaskAttempt was prematurely marked Cancelled, no Task/Mission was marked Cancelled, and all original execution evidence remains.
- Release the competing lock; retry cancellation and assert success.

### Test RS02-03-T2 — Lock ordering and all-or-nothing pre-acquisition

- Create at least two nonterminal cancellation targets whose lexical `run_id` order is deterministic.
- Hold the lock for the later target so the application can acquire the earlier target first and then encounter a conflict.
- Call `cancel_mission`.
- Assert the earlier target's lock was released, no GraphRun cancellation occurred, and no Task/Mission state was partially transitioned.
- Verify the implementation's acquisition order is ascending and that a failure releases all guards already acquired.

### Test RS02-03-T3 — Competing resume/recover cannot drive a run while cancellation owns its lock

- Use a deterministic barrier/fault hook or a controlled concurrent test to pause Mission cancellation after all target locks have been acquired but before `cancel_graph_run_impl`.
- Attempt `resume_graph_run` or `recover_graph_run` on the same run from a competing caller.
- Assert the competing operation cannot acquire `run:{run_id}` and cannot execute another node/tool side effect while cancellation owns the lock.
- Allow cancellation to proceed; verify terminal GraphRun state, Task/Mission state, and effect counters.

Any new fault-injection hook must be gated by `#[cfg(feature = "test-fault-injection")]`, activated only through storage test dev-dependencies, and absent from `gantry-cli` and `gantry-desktop` production feature trees.

### Test RS02-03-T4 — Terminal runs and repeated cancellation remain stable

- Include an already-terminal GraphRun in the Mission's history.
- Assert it is not rewritten or passed to the cancellation operation.
- Repeat `cancel_mission` with the same and a different idempotency key as appropriate.
- Assert terminal state, evidence hashes, and side-effect counters remain unchanged.

## 5. Scope and protected files

Expected primary implementation/test files:

- `crates/gantry-app/src/loop_service.rs`
- `crates/gantry-storage/tests/mission_04_loop.rs`
- `docs/history/MISSION-04/residual-safety-hardening-report.md`
- `docs/PROJECT_STATE.md`
- `docs/history/mission-index.md`

Additional files may be touched only if strictly necessary to expose an existing lock API to the application layer. Explain any additional file in the report.

Protected (must remain unchanged):

- `crates/gantry-app/src/graph_service.rs`
- `crates/gantry-graph/src/compiler.rs`
- `crates/gantry-graph/src/schema.rs`
- `migrations/0001_initial_schema.sql` through `migrations/0004_mission_04_engineering_loop.sql`
- `docs/history/MISSION-04/final-report.md`
- `docs/history/MISSION-04/implementation-design.md`
- `docs/history/MISSION-00` through `docs/history/MISSION-03`
- `docs/architecture`
- `docs/adr`

Do not create a new migration unless the existing execution-lock storage contract truly cannot support the required behavior. If that becomes necessary, stop and report the design blocker rather than expanding scope unilaterally.

## 6. Required validation

Run and report:

- `cargo fmt --all -- --check`
- `cargo check --workspace --all-targets`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo test --workspace`
- `cargo build -p gantry-cli`
- `cargo build -p gantry-desktop`
- `npm --prefix apps/desktop/ui test`
- `npm --prefix apps/desktop/ui run build`
- `cargo tree -p gantry-cli -e features`
- `cargo tree -p gantry-desktop -e features`
- `git diff --check`
- `git diff --stat`
- `git status --short --untracked-files=all`

Do not run any destructive command or modify user data. Any temporary DB/test artifacts must be cleaned up and cleanup verified.

## 7. Completion report

Create/update `docs/history/MISSION-04/residual-safety-hardening-report.md` with:

- exact RS02-AUDIT-01 root cause and fix;
- GraphRun lock owner, acquisition/release, TTL/lease semantics actually used;
- lock ordering and all-or-nothing pre-acquisition behavior;
- how the competing resume/recover race is tested;
- test names and assertions;
- complete validation results and test counts;
- feature-tree isolation result;
- actual Modified / Added / Deleted file list;
- any remaining concurrency limitation, especially external `start_graph_run(task_id=...)` creation;
- explicit manual GUI verification status.

Update `docs/PROJECT_STATE.md` and `docs/history/mission-index.md` only as required to reflect Addendum 03 status. Do not rewrite historical Mission 04 final-report/design documents.

## 8. Git restrictions and completion gate

- Do not run `git add`, `git commit`, `git push`, `git reset`, `git clean`, amend, or force push.
- Preserve the existing uncommitted Addendum 02 working-tree changes.
- Do not modify protected files.
- If lock ownership cannot be made race-safe using existing StoragePort contracts, stop and report `BLOCKED` with the precise missing contract. Do not substitute another read-only lock check.

Final implementation status must be one of:

- `PASS — RS02-AUDIT-01 resolved`
- `BLOCKED — existing lock contract insufficient`
- `FINDING — race or partial-cancel path remains`

Only after implementation and independent READ-ONLY audit may the Residual Safety Hardening changes be approved for commit.
