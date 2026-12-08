# ADR-0011 — Personal MVP Sequential Loop, Mandatory Harness Onboarding, and Optional Graph Isolation

- Status: ACCEPTED
- Date: 2026-12-07
- Approved Date: 2026-12-07 (User Direction: `GANTRY-PERSONAL-MVP-INTEGRATED-CORRECTION`)
- Decision Owner: User
- Related Missions: PERSONAL-MVP-CORRECTION (supersedes Graph-default expectation in Mission 03–04 roadmap framing; preserves historical ADR-0006 & Mission 00–05 records)
- Supersedes: None (historical ADRs `ADR-0001`~`ADR-0010` preserved)
- Superseded By: None

## Context

Following Mission 04 (Engineering Loop) and Mission 05 (Local Engine Daemon & Windows Named Pipe IPC), capability inventory identified a mismatch between the implemented orchestration model and Gantry's target role as a **single-user, local-first AI Engineering Platform**:

1. Ordinary Git repositories could register as `Project` records, but could not create a Mission without a pre-existing `.gantry/` Harness snapshot, and no safe onboarding/bootstrap flow existed.
2. The Engineering Loop (`gantry-loop` + `loop_service.rs`) rejected every Task lacking a `.gantry/graphs/*.json` Graph definition (`TASK_GRAPH_NOT_BOUND`) and persisted `task_attempts.run_id` with a `NOT NULL` foreign key to `graph_runs`.
3. Production wiring used `MockAgentProvider` and `BuiltinToolExecutor`, with no supervised local Agent CLI runner, no real project test runner, and no Git status/diff/stage/commit workflow.
4. CLI (`apps/cli`) and Desktop (`apps/desktop`) opened SQLite directly instead of routing through `gantry-daemon` IPC and a bounded Async Job API.

## Decision

1. **Sequential Execution is the Default Personal MVP Model**
   - Ordered Tasks under an active Mission progress sequentially (`seq_no` ascending, at most one active Task per Mission) via `sequential_task_runs` managed by `gantry-app` and `gantry-loop`.
   - `build_and_validate_mission_plan()` treats unbound (`graph_ref: None`) Tasks as valid default sequential Tasks rather than emitting `TASK_GRAPH_NOT_BOUND`.
   - Partial Graph bindings (`graph_ref: Some(...)` with missing `graph_digest`) continue to fail closed.
2. **Harness Remains Mandatory; Graph Becomes Optional / Isolated**
   - Every Project must pass through Harness Onboarding (`onboard_project_harness`) before Mission execution: safe creation of default `.gantry/` files when absent (`InitializedNew`), or non-destructive scan/validation/adoption when `.gantry/` already exists (`AdoptedExisting`).
   - Post-Agent `.gantry/` Harness validation, protection-level policy enforcement, and hash-bound source/commit approvals remain active in the sequential workflow.
   - `gantry-graph`, migrations `0001`–`0004`, existing Graph-bound `task_attempts`, and explicit `bind-graph` / Graph Studio flows remain intact as optional/legacy functionality and are never invoked by or required for sequential Tasks.
3. **Additive Forward Migration `0005_personal_mvp_sequential_loop.sql`**
   - Instead of mutating historical migrations (`0001`–`0004`) or altering `task_attempts.run_id NOT NULL REFERENCES graph_runs`, Migration `0005` introduces additive tables owned by the Engineering Loop and Daemon:
     - `project_execution_configs` (active selection, Git metadata, Agent/Test CLI config, `push_enabled = 0`)
     - `async_jobs` (daemon-supervised long-running job state & bounded output tail)
     - `source_approvals` (`TaskExecution` and `GitCommit` approvals bound to canonical root, base `HEAD`, file set, and digest)
     - `sequential_task_runs` (per-Mission/per-Task active sequential execution state independent of `graph_runs`)
     - `process_executions` (Agent and Test process command, redacted stdout/stderr, exit code, timing)
     - `git_commit_records` (explicitly staged files, diff digest, local commit SHA)
4. **Supervised Local Processes, Explicit Git Boundaries, and Daemon IPC Ownership**
   - `LocalProcessExecutor` runs configured executables directly via argv without shell interpolation, enforces canonical project root working directory, redacts secrets from stdout/stderr, enforces timeouts and cancellation, and uses Win32 Job Objects on Windows to terminate spawned process trees.
   - `LocalGitAdapter` runs installed `git` directly via argv, enforces explicit file-path staging (`git add -- <files>`), verifies staged-diff SHA-256 digests before local commit, and leaves `git push` disabled.
   - `DaemonPlatformClient` + bounded `async_jobs_v1` IPC operations route CLI and Desktop through `gantry-daemon` so production SQLite writes remain daemon-owned, while resolving `AUD-S1B-01` in `IpcClientError::to_legacy_display_app_error()`.

## Consequences

- Ordinary local Git repositories can onboard via Harness and complete `Mission → Ordered Task → Approval → Agent → Harness Validation → Test → Git Review → Approved Commit → History / Resume` with zero Graph authoring.
- Graph Studio and persisted `GraphRun` histories continue working cleanly when explicitly chosen, with zero schema breakage.
- Production CLI and Desktop no longer depend on `gantry-storage` directly.
