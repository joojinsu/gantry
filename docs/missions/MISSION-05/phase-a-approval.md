# Mission 05 — Phase A Decision Approval

- Mission: `MISSION-05`
- Phase: `A — Architecture & ADR`
- Approval scope: OQ-M05-01 through OQ-M05-05 and ADR-0007 through ADR-0010
- Baseline commit: `bab4e5fd00ebc5a30e1044fd09f41f01e5b0783d`
- Mode: DOCUMENTATION ONLY; no Phase B implementation authorization is granted by this record.

## 1. User-approved decisions

The following decisions are approved for incorporation into the Phase A architecture and decision records. They resolve the corresponding Open Questions, subject to the precise constraints below.

### OQ-M05-01 — Daemon packaging

**Decision: a separate, thin `apps/daemon` executable package.**

- The executable is named `gantry-daemon` (`gantry-daemon.exe` on Windows).
- It is an application entry point / composition root only. It must not duplicate business logic or introduce a new business-logic layer.
- It reuses the existing `gantry-app`, `gantry-storage`, `gantry-domain`, and adapter contracts.
- The CLI remains the management/client interface (`gantry engine start|status|stop`); it does not own the daemon server implementation.
- Adding `apps/daemon` may add a thin workspace binary package, but must not create a new domain, application, storage, or runtime business-logic crate.

### OQ-M05-02 — Stop behavior with active work

**Decision: default stop refuses while work is active.**

- `gantry engine stop` must refuse shutdown when non-quiescent execution, tool activity, recovery, or another shutdown-blocking operation exists.
- `gantry engine stop --drain --timeout 30s` requests cooperative draining. It may stop only after in-flight work reaches a durable, recoverable safe boundary and all relevant run/mission ownership is safely released.
- If 30 seconds expires, safe quiescence cannot be proven, a lock is uncertain, or a side effect is in an uncertain state, abort the shutdown and keep the daemon alive. Do not force termination.
- Persisted suspended states such as `WaitingApproval` or `Paused` may remain in the database across daemon shutdown only when their journal/checkpoint and recovery contract are verified. Do not silently cancel or rewrite them to make shutdown succeed.
- `--force-stop` is **out of scope for Phase B**. Do not implement it in Phase B. Any future force-stop requires a separate safety design and explicit approval.

### OQ-M05-03 — Auto-spawn daemon idle TTL

**Decision: 15 minutes.**

- An auto-spawned daemon may begin idle shutdown after 15 continuous minutes with no connected clients and no in-flight engine activity.
- Before stopping, it must verify there is no active worker/tool execution, recovery operation, unresolved lock ownership, or other non-quiescent operation.
- Persisted, safely recoverable suspended workflows (`WaitingApproval`, `Paused`) do not by themselves require the process to remain resident, provided their durable state is verified and reconnect/recovery behavior is preserved.
- The idle timer resets on a new client connection or engine activity. The timeout is configurable only through a documented configuration contract; do not add an undocumented environment-variable override.

### OQ-M05-04 — Offline read-only diagnostic mode

**Decision: exclude `--offline-readonly` from Phase B.**

- Neither CLI nor Desktop may bypass the daemon to read SQLite directly during normal operation or recovery.
- Phase B provides no offline direct-database diagnostic command or client mode.
- A future standalone diagnostic tool may be considered only under a separate ADR/design. It must establish that the daemon is stopped and that exclusive read-only access is safe; it must never become a second runtime owner.

### OQ-M05-05 — RS02-AUDIT-01 lock alignment

**Decision: include all three identified lock-alignment work items in Phase B-3.**

1. **`start_graph_run(task_id=...)`:** when a GraphRun is attached to a Mission Task, serialize creation with the parent Mission lock before taking the Run lock; validate the Mission/Task relationship and reject creation for terminal or non-startable Mission states. Standalone Graph Studio runs with `task_id = NULL` remain independent and do not acquire a Mission lock. The operation must not create a task-linked orphan across Mission cancellation.
2. **`resume_graph_run`:** acquire the required parent Mission lock (when task-linked) and Run lock in the canonical order before any state, gate-node, journal, checkpoint, or execution metadata mutation. In particular, no WaitingApproval-gate status update or `InterventionResolved` journal entry may precede Run lock ownership.
3. **`cancel_graph_run` and `deny_approval`:** ensure task-linked cancellation/denial mutations are serialized by the parent Mission lock (when applicable) followed by the Run lock, before changing GraphRun/node/approval-related execution state. Approval decision persistence must be coordinated so a denied approval cannot race with resume or mission cancellation.

Canonical lock order remains:

`system:engine:singleton` → `project:harness` → `mission:{mission_id}` → `run:{run_id}` (Run IDs in ascending lexical order when acquiring more than one).

- Never acquire a higher-level lock while holding a lower-level lock.
- Every failure to acquire or verify required ownership is fail-closed: no execution, cancellation, or related state mutation may proceed without the required lock.
- Existing RS02-AUDIT-01 behavior must remain covered by regression tests. The protected-file restriction from the earlier Residual Safety Addenda applies to those completed commits, but Phase B-3 may modify the necessary Graph Runtime implementation where this decision requires it, subject to a separately approved Phase B implementation scope.

## 2. ADR status approval

The user approves ADR-0007, ADR-0008, ADR-0009, and ADR-0010 to move from `PROPOSED` to `ACCEPTED`, **provided the ADR text and architecture/decision records incorporate the five decisions above without contradiction**.

- ADR-0007 — Local Engine Process and Singleton Ownership: `ACCEPTED`
- ADR-0008 — IPC Transport Security and Protocol Envelope: `ACCEPTED`
- ADR-0009 — SQLite Runtime Ownership and Client Boundary: `ACCEPTED`
- ADR-0010 — Daemon Lifecycle, Recovery, Shutdown, and Event Reconnect: `ACCEPTED`

Do not alter ADR-0001 through ADR-0006. If a contradiction or missing safety contract is found, do not silently resolve it by inventing policy; report the exact conflict and leave the affected ADR `PROPOSED` pending review.

## 3. Security and protocol constraints to carry into the approved design

- Keep Windows Named Pipe restricted to the intended user SID with a restrictive DACL; reject remote clients.
- Preserve first-instance pipe protection and bounded message framing/size limits already proposed in ADR-0008.
- Treat the 256-bit session token as secret material: never log it, include it in diagnostics, or persist it in plaintext outside the protected session mechanism.
- Validate the connected client's OS identity (at minimum the user SID; evaluate PID/process identity as defense-in-depth) before accepting the application handshake.
- `event_seq` persisted history is authoritative. The bounded Push Hub is only a notification optimization; overflow or sequence gaps must require snapshot/event resynchronization.
- Execution-lock renewal must preserve owner identity and fencing-token semantics; a failed or uncertain renewal is fail-closed. Do not weaken the existing fencing contract.

## 4. Required document updates

Update only Phase A documentation and decision records as needed:

- `docs/history/MISSION-05/architecture-design.md`
- `docs/history/MISSION-05/decision-record.md`
- `docs/history/MISSION-05/final-report.md`
- `docs/decisions/ADR-0007-local-engine-process-and-singleton-ownership.md`
- `docs/decisions/ADR-0008-ipc-transport-security-and-protocol-envelope.md`
- `docs/decisions/ADR-0009-sqlite-runtime-ownership-and-client-boundary.md`
- `docs/decisions/ADR-0010-daemon-lifecycle-recovery-shutdown-and-event-reconnect.md`
- `docs/PROJECT_STATE.md`
- `docs/history/mission-index.md`

Preserve the approved original Mission 05 mission specification and historical Mission 00–04 records. Add this approval record at `docs/missions/MISSION-05/phase-a-approval.md`.

## 5. Phase A verification and gate

Perform documentation-only verification:

- All five Open Questions are marked resolved and the exact approved choices are recorded consistently.
- ADR-0007 through ADR-0010 have `Status: ACCEPTED` only if their contents incorporate and do not contradict this approval.
- ADR-0001 through ADR-0006 remain byte-for-byte unchanged.
- Relative Markdown links resolve; Mermaid diagrams remain valid and consistent with the chosen decisions.
- The architecture design, decision record, ADRs, final report, `PROJECT_STATE.md`, and mission index agree.
- `git diff --check` passes.
- `git status`, diff summary, and protected-scope diff are reported.

No application code, Cargo files, TypeScript, SQLite schema, migrations, tests, or implementation files may be changed or executed in this step. Do not run Phase B implementation.

Do not run `git add`, `git commit`, `git push`, `git reset`, or `git clean`. Return a final report with modified/added/deleted files and any unresolved issue. The user will review the result before the Phase A documentation commit.

## 6. Phase B authorization boundary

This approval **does not authorize Phase B implementation**. It authorizes only the incorporation of the approved policy decisions into Phase A documents and the conditional acceptance of ADR-0007 through ADR-0010 as described above.

Phase B requires a separate implementation specification, scope approval, and Gate-by-Gate execution approval.
