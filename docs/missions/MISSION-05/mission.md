# Mission 05 — Local Engine Daemon & IPC Architecture / ADR Design

- **Mission ID:** `MISSION-05`
- **Phase:** `A — ARCHITECTURE & ADR / DESIGN ONLY`
- **Baseline Commit:** `bab4e5fd00ebc5a30e1044fd09f41f01e5b0783d` (`master` / `origin/master`)
- **Repository:** `C:\projects_ai\gantry`
- **Status:** Proposed design mission; implementation is not authorized by this document.

---

## 1. Objective

Define and obtain explicit approval for the process architecture, IPC contract, database ownership model, daemon lifecycle, concurrency rules, event delivery, crash recovery, and security boundaries required to run Gantry's Engineering Loop and Graph Runtime independently of a CLI or Desktop GUI process.

The target operating model is:

- One local Gantry Engine Daemon owns the runtime for one resolved Gantry data directory / database identity.
- CLI and Tauri Desktop are peer clients of that daemon.
- Both clients call the same Rust Application API through IPC; neither client contains an independent runtime execution authority.
- Closing or disconnecting a client does not implicitly cancel an accepted Mission, Task, or GraphRun.
- Runtime recovery is performed by the daemon under the existing fail-closed Mission / Graph safety contracts.

This mission is a design and decision phase only. It must not implement the daemon or alter runtime behavior.

## 2. Baseline Architecture and Constraints

The design must preserve the architecture decisions already established by Mission 00–04:

1. Rust remains the only core / business-logic language.
2. The workspace currently has nine crates: `gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-app`, `gantry-storage`, `gantry-adapters`, `gantry-cli`, and `gantry-desktop`.
3. CLI and Desktop remain peer interfaces over the shared Rust Application/Core APIs.
4. Tauri UI must not access SQLite or the filesystem directly. Desktop backend code must not grow a second copy of business logic.
5. SQLite remains WAL-mode runtime storage. Filesystem / Git remain the source of truth for Harness configuration and Graph definitions; SQLite holds runtime state and derived indexes.
6. Existing Mission Lock and GraphRun Lock contracts, fencing tokens, journals, checkpoints, idempotency keys, approval gates, and Fail-Closed recovery semantics must be preserved.
7. `M03-HARDEN-01`, Mission 04 F04-01–F04-04, and Residual Safety RS-01–RS-03 / RS02-AUDIT-01 are protected behavior.
8. No live commercial LLM provider or OS Keychain implementation is part of this mission. Those belong to Mission 06.
9. Windows is the initial target environment. The design may identify portability seams, but must not dilute Windows security and lifecycle requirements.
10. Do not add a new core crate or workflow framework by assumption. Evaluate whether a thin daemon binary/package under `apps/` is sufficient; justify any workspace crate addition explicitly.

## 3. Required Design Questions

The design report must answer every question below with alternatives, trade-offs, a recommendation, and consequences.

### 3.1 Process model and instance identity

- Is there one daemon per Windows user, per Gantry installation, per project, or per canonical database/data-directory identity?
- Which identity is authoritative when the same user opens multiple projects that share a runtime database?
- How are two CLI processes and multiple Tauri windows attached to the same daemon?
- Can one user intentionally run isolated Gantry profiles? How are they named and isolated?
- Is the daemon an ordinary user process, a Windows service, or a user-session background process? Compare lifecycle, privilege, startup, upgrade, and debugging implications.
- Should the daemon be a new binary target in an existing package or a new `gantry-daemon` package? Do not decide by convenience alone.

**Required recommendation:** prefer the least-privileged per-user local process model unless evidence demonstrates a stronger requirement. A Windows service must not be selected merely to make the daemon persistent.

### 3.2 IPC transport and protocol

Evaluate at least:

- Windows Named Pipes
- loopback TCP bound only to localhost
- a transport abstraction with a Windows Named Pipe implementation first

For the recommended transport specify:

- deterministic endpoint naming derived from a canonical profile/database identity (never include secrets or raw sensitive paths in a public endpoint name);
- Windows pipe ACL / client access policy and same-user boundary;
- server singleton behavior and handling of stale endpoints;
- framing (for example, bounded length-prefixed JSON), encoding, maximum message size, and malformed-message behavior;
- protocol version negotiation and compatibility rules;
- request / response envelope fields: protocol version, request ID, client ID, correlation ID, command, payload, and structured error;
- command idempotency semantics and propagation of existing `idempotency_key`;
- timeout, client disconnect, cancellation, and server-side command execution semantics;
- denial of remote network access unless a future ADR explicitly authorizes it.

Do not introduce gRPC, HTTP, WebSocket, or a third-party RPC framework without a measured requirement and an ADR-level comparison.

### 3.3 SQLite and runtime ownership

Define a single authoritative runtime storage owner:

- Which process opens the writable SQLite connection pool?
- Can CLI or Tauri open the runtime database directly after daemon adoption? The default answer must be **no**.
- Does the daemon own migrations, WAL configuration, busy timeout, transactions, and recovery startup?
- Which read-only data, if any, may clients access outside IPC? Justify every exception.
- How are database paths resolved and canonicalized so clients cannot accidentally attach to different database identities?
- How is daemon ownership enforced across process crashes and simultaneous startup?
- How does the design avoid two independent `PlatformApi` instances acting as competing runtime authorities?

The daemon must be the sole runtime authority, not just an optional proxy in front of still-active client-owned engines.

### 3.4 Locks, leases, and concurrency

- Define lock hierarchy for daemon-instance/profile ownership, Mission locks, and GraphRun locks.
- State the total lock acquisition order and identify every path that can acquire more than one class of lock.
- Preserve fencing-token validation and stale lease handling.
- Explain how run locks behave when clients disconnect (they must not be tied to client socket lifetime).
- Explain daemon crash behavior: OS/process-level ownership is released, persisted runtime lock leases are reconciled safely, and uncertain side effects are never blindly replayed.
- Address lease TTL, heartbeat/renewal, expiration races, and owner identity.
- Reconcile Residual Safety's known `start_graph_run(task_id=...)` boundary: decide whether daemon command authorization can serialize Mission-scoped starts without changing core Graph Runtime semantics, or explicitly schedule a later protected change.

### 3.5 Long-running execution and client lifecycle

Specify the daemon behavior for:

- CLI or Tauri client disconnect while a Mission is Executing;
- one client disconnecting while another remains connected;
- a new client reconnecting and inspecting current Mission / Task / GraphRun state;
- explicit pause, resume, cancel, and shutdown requests;
- daemon shutdown requested while execution is active;
- OS logout, reboot, process termination, forced kill, and application upgrade.

Client disconnect must not be interpreted as a user cancellation command.

For graceful shutdown, decide whether the daemon:

- refuses shutdown while active work exists;
- checkpoints and pauses work at a safe boundary;
- continues work until a bounded drain deadline;
- or uses a clearly defined combination.

Do not claim that an in-process Rust task survives daemon process termination. Define exactly what is persisted and how a later daemon instance classifies interrupted work.

### 3.6 Recovery and startup protocol

Provide a deterministic startup sequence, including:

1. resolve profile/database identity;
2. acquire process/profile singleton ownership;
3. bind IPC endpoint securely;
4. open storage and verify SQLite settings / integrity requirements;
5. apply only already-approved migrations (no migration is authorized in this design phase);
6. reconcile stale daemon and execution leases;
7. inspect Mission / Task / GraphRun state using existing recovery APIs;
8. classify recoverable, resumable, and `NeedsIntervention` cases;
9. publish daemon readiness only after required recovery checks complete.

Define fail-closed behavior for:

- corrupt or unavailable database;
- stale or malformed IPC endpoint;
- lock ownership uncertainty;
- interrupted non-idempotent Tool effects;
- journal/checkpoint hash mismatch;
- unsupported protocol version;
- partially completed shutdown.

No automatic retry of uncertain non-idempotent side effects is permitted.

### 3.7 Event delivery and reconnect

The existing event cursor / catch-up model must be evaluated for daemon operation.

Specify:

- event sequence / cursor ownership;
- durable versus transient events;
- ordering guarantees per Mission / GraphRun;
- reconnect from last acknowledged cursor;
- duplicate delivery and client de-duplication;
- cursor expiry and full-snapshot fallback;
- slow clients and bounded queues / backpressure;
- whether polling, server push over the selected IPC connection, or a hybrid is recommended.

A Tauri window closing must not remove durable events or cancel runtime work.

### 3.8 Security and observability

Include a threat model covering at least:

- another local Windows user attempting to connect;
- an untrusted same-user process attempting to send malformed commands;
- endpoint squatting / spoofing;
- IPC message-size exhaustion and request floods;
- path traversal / profile confusion;
- secret material accidentally entering requests, events, logs, or error messages;
- daemon executable replacement / upgrade boundary;
- unauthorized Mission / Harness / Tool actions.

Specify ACLs, validation, bounded resource policies, audit correlation, log redaction, and least privilege. Do not design API-key storage here beyond documenting the IPC boundary that Mission 06 will use.

## 4. Required Architecture Artifacts

Produce the following documentation. First inspect the repository's existing documentation layout and naming conventions; extend the canonical existing locations and do not create parallel `docs/adr` and `docs/decisions` trees.

1. `docs/history/MISSION-05/architecture-design.md`
   - current-state baseline;
   - goals and non-goals;
   - component and process diagrams (Mermaid is acceptable);
   - startup, request, event reconnect, shutdown, and crash recovery sequences;
   - process / data ownership matrix;
   - lock hierarchy;
   - threat model;
   - failure-mode matrix;
   - options considered and recommendation;
   - phased implementation plan and acceptance criteria.
2. ADRs in the repository's existing canonical ADR directory, continuing the existing numbering after ADR-0006. At minimum evaluate and decide:
   - **ADR-0007: Local Engine process and singleton ownership model**
   - **ADR-0008: IPC transport, endpoint security, and protocol envelope**
   - **ADR-0009: SQLite runtime ownership and client access boundary**
   - **ADR-0010: Daemon lifecycle, recovery, shutdown, and event reconnect contract**
3. `docs/history/MISSION-05/decision-record.md`
   - decision list, rejected alternatives, accepted trade-offs, unresolved questions, and links to ADRs.
4. `docs/history/MISSION-05/final-report.md`
   - design outputs, validation performed, unresolved risks, and explicit statement that implementation was not performed.
5. Update `docs/PROJECT_STATE.md` and `docs/history/mission-index.md` only to record the Mission 05 design phase if the repository's documentation convention requires it. Do not mark daemon implementation complete.

## 5. ADR Requirements

Each ADR must use the repository's existing ADR template and include:

- Status: `PROPOSED` until explicit user approval (do not mark `ACCEPTED` unilaterally);
- Context and forces;
- Decision drivers;
- at least two realistic options;
- decision and rationale;
- positive / negative consequences;
- security and failure implications;
- compatibility / migration implications for the current in-process CLI and Tauri architecture;
- implementation acceptance criteria;
- explicit deferred items.

Do not treat an ADR as approved because the design agent recommends it. The user must explicitly approve each proposed architectural decision or the complete ADR set.

## 6. Required Invariants

The design must preserve these invariants:

1. One authoritative runtime execution owner per database/profile identity.
2. CLI and Tauri are clients, not independent runtime engines.
3. UI code never accesses SQLite directly.
4. Client disconnect does not cancel accepted work.
5. One GraphRun cannot be driven concurrently by two workers.
6. Lock fencing and ownership uncertainty fail closed.
7. Interrupted uncertain non-idempotent side effects become `NeedsIntervention`; never blind-retry.
8. Mission approval remains hash-bound and user-authorized.
9. Harness files / Graph canonical definitions remain filesystem/Git source of truth.
10. Runtime event reconnect is cursor-based and does not depend on a live UI window.
11. Local IPC is restricted to the intended Windows user/profile boundary.
12. Mission 00–04 accepted behavior and migrations remain unchanged unless a future implementation mission is explicitly approved.

## 7. Out of Scope — Explicitly Forbidden in This Mission

- daemon executable implementation;
- IPC server/client implementation;
- changes to any Rust source, TypeScript/React source, Cargo manifest, lockfile, or migration;
- changes to SQLite schema or runtime data;
- live OpenAI / Anthropic / Gemini / Ollama adapters;
- OS Keychain / Credential Manager integration;
- Graph Runtime redesign unrelated to daemon boundaries;
- changing Mission 04 protection behavior;
- tests that require code changes (documentation-only validation is allowed);
- `git add`, commit, push, reset, clean, or rebase.

If a design question cannot be answered without inspecting current source, inspect it read-only and document the evidence. Do not modify source to make a design fit.

## 8. Design Validation Checklist

The final report must explicitly answer:

- [ ] Is the selected process model unambiguous and scoped to a canonical runtime identity?
- [ ] Is exactly one runtime authority enforced, including crash and simultaneous startup cases?
- [ ] Are Named Pipes vs loopback TCP compared using Windows-specific security and deployment evidence?
- [ ] Is the IPC protocol versioned, bounded, and safe against malformed or oversized messages?
- [ ] Is SQLite ownership exclusive to the daemon after migration?
- [ ] Are CLI and Tauri migration steps concrete and non-duplicative?
- [ ] Is the lock hierarchy globally ordered and compatible with Mission / GraphRun locks?
- [ ] Are client disconnect, daemon crash, logout, reboot, and graceful shutdown distinct cases?
- [ ] Does startup recovery remain fail-closed for uncertain Tool effects?
- [ ] Are event cursor replay, duplicate delivery, and snapshot fallback defined?
- [ ] Are endpoint ACLs, identity checks, and secret redaction specified?
- [ ] Are all four ADRs internally consistent and marked PROPOSED?
- [ ] Are all unresolved risks and deferred implementation details visible?
- [ ] Are implementation and schema changes absent from the working tree?

Any unchecked item must be reported as `FINDING` or `OPEN QUESTION`, not silently assumed.

## 9. Required Final Report Format

The design agent must provide:

1. **Overall result:** `DESIGN COMPLETE — READY FOR USER REVIEW` or `BLOCKED`.
2. **Baseline:** exact HEAD and clean/dirty initial working-tree state.
3. **Artifacts:** exact paths and short descriptions.
4. **ADR table:** number, title, proposed decision, status, key trade-off.
5. **Architecture summary:** process model, IPC, SQLite ownership, lifecycle, recovery, events, security.
6. **Migration plan:** how CLI and Tauri move from in-process PlatformApi ownership to daemon IPC without a split-brain interval.
7. **Risk register:** must-fix before implementation, accepted limitation, deferred to Mission 06.
8. **Scope audit:** confirm no source, manifest, lockfile, migration, or runtime data changed.
9. **Validation:** documentation links, Mermaid syntax review, ADR consistency review, and Git diff summary.
10. **Approval request:** list every decision requiring explicit user approval.

## 10. Execution Instruction

Perform **DESIGN ONLY / READ-ONLY SOURCE INSPECTION**. Create or modify documentation artifacts listed in Section 4 only. Do not implement the daemon or IPC. Do not change source code, manifests, migrations, or runtime state. Do not perform any Git write operation.

The output of this mission is a proposed architecture and a set of PROPOSED ADRs for user review. Implementation is a separate subsequent mission and requires explicit approval.
