# Mission 01 — Rust Workspace, Core Domain & SQLite Storage Foundation

- Mission ID: `MISSION-01`
- Status: `READY_FOR_EXECUTION`
- Mode: `IMPLEMENTATION + TESTING + DOCUMENTATION`
- Baseline commit: `92e3654b51c58d8afe957e746418c4b39c84e26e`
- Approved architecture: Mission 00, ADR-0001 through ADR-0006 (`ACCEPTED`)
- Primary language: Rust
- Database: SQLite, WAL mode
- Desktop: Tauri 2 + React + TypeScript
- Package prefix: `gantry-*`

---

## 1. Mission objective

Establish the first executable foundation of the Engineering Platform. Build the Rust Cargo workspace, the initial domain model and state contracts, the SQLite storage layer and its first migration, and minimal CLI/Desktop entry points that use the same Application layer.

This Mission is not the implementation of the complete Harness, Engineering Loop, Graph Runtime, multi-agent system, or visual Graph Editor. It creates their stable foundational contracts and proves that the shared core can be invoked from both interfaces.

The approved architecture and ADRs are authoritative. Do not redesign or silently weaken them.

## 2. Mandatory reading and preflight

Follow `AGENT_ENTRYPOINT.md` exactly. At minimum, read in its declared order:

1. `docs/PROJECT_CHARTER.md`
2. `docs/WORK_PROTOCOL.md`
3. `docs/PROJECT_STATE.md`
4. This Mission document
5. Only the approved architecture/ADR sections explicitly relevant below

Before changing files:

- Confirm repository root is `C:\projects_ai\gantry` (or the current equivalent path recorded in `PROJECT_STATE.md`).
- Confirm this is the new Engineering Platform repository, not GOAD or the legacy Python Harness repository.
- Run `git status --short` and verify the approved Mission 00 baseline is present. The expected baseline commit is `92e3654` (full hash in metadata above).
- Preserve every pre-existing modification. If the working tree is not clean, stop and report the exact paths; do not stash, reset, checkout, clean, or overwrite them.
- Inspect installed `rustc`, `cargo`, Node.js, and npm versions, plus Windows Tauri prerequisites. Do not silently install system-wide tools or change user/machine settings.
- Inspect the accepted ADRs and the architecture documents for the exact canonical names and fields of all 20 logical tables. Do not infer missing table names from memory or invent a replacement schema.

If the repository, baseline, approved documents, or required toolchain cannot be verified, stop before implementation and report `BLOCKED` with evidence.

## 3. Accepted decisions — fixed constraints

The following are approved and must not be reopened as ordinary implementation choices:

- Rust is the implementation language for core logic.
- SQLite is the database; enable WAL for file-backed runtime databases.
- Workspace package prefix is `gantry-`.
- Harness Manifest, Policy, and Validator configuration use TOML.
- Graph Definition uses canonical JSON; YAML may be an explicit import/export format later.
- Skills and reference documents use Markdown with YAML Frontmatter.
- Configuration source of truth is the filesystem/Git; runtime and derived execution state source of truth is SQLite.
- CLI and Tauri Desktop GUI call the same Rust Application contracts. Do not duplicate business logic in either interface.
- Harness changes must follow plan/impact/diff/validation/hash-bound approval/atomic apply/audit governance. This Mission establishes foundation only; it does not implement the full Harness change workflow.
- The accepted execution architecture is Library Core with a future/optional Local Engine Process (Hybrid). This Mission may implement the embedded/library path and define the seam; it must not claim the separate Engine Process is complete.

## 4. Required workspace and package boundaries

Create a Cargo workspace using these approved package names. The exact filesystem layout may follow the accepted `component-boundaries.md`, but package names must be exact:

### Core/domain packages

- `gantry-domain`
- `gantry-harness`
- `gantry-graph`
- `gantry-loop`

### Infrastructure/application packages

- `gantry-storage`
- `gantry-adapters`
- `gantry-app`

### User-interface packages

- `gantry-cli`
- `gantry-desktop`

Recommended layout, unless the accepted component document specifies a different one:

```text
Cargo.toml
Cargo.lock
crates/
  gantry-domain/
  gantry-harness/
  gantry-graph/
  gantry-loop/
  gantry-storage/
  gantry-adapters/
  gantry-app/
apps/
  cli/                 # Cargo package name: gantry-cli
  desktop/
    src-tauri/         # Cargo package name: gantry-desktop
    ui/                # React + TypeScript frontend
migrations/
tests/
docs/
```

If the accepted `component-boundaries.md` requires a different path, follow that document and record the chosen layout in the Mission 01 implementation design record.

### Dependency direction

Enforce an acyclic dependency graph. At minimum:

- `gantry-domain` must not depend on storage, Tauri, CLI, GUI, or concrete OS adapters.
- `gantry-harness`, `gantry-graph`, and `gantry-loop` may depend on `gantry-domain`; they must not depend on CLI, GUI, or SQLite.
- `gantry-app` owns application use cases and the ports/contracts required by those use cases. It must not depend on concrete storage or UI packages.
- `gantry-storage` and `gantry-adapters` implement the required application ports; they may depend on `gantry-app` and domain packages, but `gantry-app` must not depend back on them.
- `gantry-cli` and `gantry-desktop` are composition roots. They may wire `gantry-app` to concrete adapters, but must not reimplement domain or application rules.
- `gantry-storage` must not become the owner of domain state-transition rules.

Document the actual dependency DAG and verify it has no cycle.

## 5. Core Domain foundation

Implement only the foundational, architecture-backed domain types needed to support the platform and database schema. Avoid speculative abstractions and do not implement future feature behavior prematurely.

Required foundations:

- Strongly typed identifiers for the principal entities represented in the approved schema (at least Project, Harness, Mission, Task, Graph, GraphRun, NodeExecution, ChangeRequest, ApprovalRequest, and Journal entry/scope identifiers where applicable).
- Consistent UTC timestamp representation and serialization rules.
- Typed domain errors; do not expose SQLite or Tauri error types from `gantry-domain`.
- Explicit lifecycle/status enums and validated transition functions for the entities whose lifecycle is already specified in the accepted architecture.
- Serialization contracts only where required by the shared Application API or persisted configuration.

### Mandatory review findings

The following findings are implementation requirements, not optional suggestions:

**REV-02 — Approval command naming**

- Use `GrantApproval` and `DenyApproval` as the single canonical Application command names.
- Do not expose competing canonical commands named `ApproveChangeRequest` / `RejectChangeRequest`.
- A CLI convenience verb such as `harness approve` may map internally to `GrantApproval`.

**REV-03 — GraphRun ownership**

- `graph_runs.project_id` must be `NOT NULL` and reference the project table.
- `graph_runs.task_id` must be nullable and, when present, reference the task table.
- A graph can be run directly from Graph Studio without a Mission/Task, while still belonging to a project.

**REV-06 — ChangeRequest lifecycle**

- Use the accepted lifecycle beginning `Requested -> Planning -> Planned -> ...`.
- Do not introduce the conflicting `Drafting` state unless a new, explicitly approved ADR changes the model.
- If direct user edits and explicit approval-gated changes both create audit/approval records, distinguish their mode (for example `DirectUserCommit` vs `ExplicitGate`) as specified by the review and document the final representation.

**REV-07 — Recovery journal and intervention state**

- Generalize `execution_journal` so it can record both Graph execution and Harness Change application, including operations with no GraphRun.
- Include an explicit `journal_scope` and nullable dedicated foreign keys for the supported scopes (at minimum `run_id` and `change_id`).
- Add a database `CHECK` constraint ensuring exactly one supported scope/target is set for each journal row.
- Add `GraphRunStatus::NeedsIntervention` to the domain state model.
- Implement and test the approved recovery transitions: `Recovering -> NeedsIntervention -> Running | Failed | Cancelled`, subject to the rest of the accepted state machine.

**REV-04 — Full physical schema and referential integrity**

- The approved logical model lists 20 tables. The physical migration must create all 20 canonical tables, not only the 13 previously shown in the ER diagram.
- Reconcile all 20 table definitions against `docs/architecture/domain-and-data-model.md` and the approved review `docs/history/MISSION-00/architecture-review.md`.
- For `approval_requests`, use dedicated nullable target FK columns for the supported target types (at minimum `change_id`, `run_id`, and `node_exec_id`) instead of a polymorphic `(subject_type, subject_id)` reference.
- Add a SQLite `CHECK` constraint that ensures exactly one target FK is non-NULL.
- Define each table's primary key, foreign keys, nullability, uniqueness, check constraints, and required indexes.
- Update the Mission 01 schema/ER documentation to cover all 20 tables and their actual relationships. Do not silently modify the approved Mission 00 architecture baseline; record implementation-level refinements as a Mission 01 design/addendum.

## 6. SQLite storage foundation

Implement the first real SQLite storage layer.

### Required behavior

- One explicit database configuration path for the local platform database; do not scatter database path construction across CLI/GUI.
- File-backed SQLite database with WAL mode, foreign keys enabled on every connection, a documented busy timeout, and explicit transaction boundaries.
- Versioned SQL migrations with a migration tracking table and deterministic migration order.
- Fresh database creation and migration from the initial schema must be reproducible.
- Repository/storage errors must be mapped to typed application errors at the boundary; raw SQLite errors must not leak into domain types.
- No database file or user runtime data may be committed to Git.
- Do not store API keys, passwords, tokens, or other secrets in plaintext SQLite.

### Required schema validation

The initial migration must implement all 20 logical tables from the accepted architecture. The Mission 01 implementation design record must include a table-by-table mapping:

`Logical table -> SQL table -> PK -> FK -> CHECK/UNIQUE -> indexes -> owning domain`

The mapping must account for the seven tables that were missing from the original ER diagram:

- `harness_artifact_index`
- `change_request_items`
- `validation_reports`
- `loop_evaluations`
- `tool_invocations`
- `event_stream`
- `idempotency_keys`

Do not assume these are the only omissions; reconcile the complete canonical 20-table inventory.

### Constraint requirements

- `PRAGMA foreign_keys = ON` must be enabled and verified for each opened connection.
- `approval_requests`: exactly one of `change_id`, `run_id`, `node_exec_id` must be non-NULL, and each non-NULL value must be a real FK.
- `execution_journal`: exactly one supported scope target must be set, using `journal_scope` and dedicated nullable FK columns for GraphRun and Harness ChangeRequest.
- `graph_runs.project_id` is required; `graph_runs.task_id` is optional.
- Add appropriate uniqueness and indexes for identifiers, lookup keys, status/time queries, and idempotency keys, based on actual access patterns in the approved model.
- Ensure check constraints and foreign keys are actually enforced by SQLite, not only documented in Rust.

### SQLite driver selection

The accepted ADR fixes SQLite, not a specific Rust driver. Compare the viable Rust drivers against the platform requirements (transactions, migrations, Windows support, WAL/pragma control, testability, async integration needs). Select one driver, explain the trade-off in `docs/history/MISSION-01/implementation-design.md`, and record a new ADR only if the choice creates a lasting architectural decision. Do not introduce two SQLite drivers.

## 7. Shared Application API and minimal interface shells

Both interfaces must use the same Application services/contracts.

### Application layer

Create a minimal but real application contract sufficient to prove wiring:

- `GetPlatformInfo` (or the exact equivalent from the accepted `cli-gui-contract.md`).
- `GetStorageStatus` (or the exact equivalent from the accepted contract).
- A shared typed request/response/error representation.
- A clear application composition root/factory that accepts port implementations.

Do not create a second API model in the frontend or CLI. Tauri commands should be thin adapters that call Application services.

### CLI

Provide a minimal executable with at least:

- `gantry --version`
- `gantry platform info`
- `gantry storage status`

The commands must call the shared Application layer. They must not query SQLite directly from command handlers.

### Desktop GUI

Provide a minimal Tauri 2 + React + TypeScript desktop shell that:

- launches as a desktop application when platform prerequisites are installed;
- obtains platform information and storage status through Tauri commands wired to the same Application layer used by CLI;
- displays product name/version, database status, and meaningful startup/error state;
- does not connect to SQLite directly from React/TypeScript;
- does not contain duplicated Harness/Loop/Graph business logic.

This is a foundation shell, not the finished product UI. Do not implement the full Dashboard, Harness Editor, Loop Monitor, Graph Studio, approval center, or Agent management in this Mission.

### Hybrid engine model boundary

Implement and verify the embedded/library composition path used by CLI and Desktop. Keep the Application/Core API suitable for a future local engine process, but do not claim to implement IPC, cross-process engine leasing, or the full Local Engine Process in this Mission. Those remain follow-up work governed by ADR-0003.

## 8. Testing and verification

Run tests and build checks that are feasible in the current environment. Record exact commands and exit codes.

### Rust checks

- `cargo fmt --all -- --check`
- `cargo check --workspace --all-targets`
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings` (if compatible with the selected dependency/toolchain setup)

### Domain tests

- Typed ID serialization/parsing where implemented.
- Valid and invalid lifecycle transitions.
- `NeedsIntervention` transitions.
- ChangeRequest lifecycle excludes `Drafting`.

### SQLite tests

Use a temporary file-backed database for WAL and connection pragma tests. Verify:

- all 20 canonical tables exist after migration;
- migrations are recorded and are not applied twice;
- foreign keys are enabled for every connection;
- WAL mode is active for a file-backed DB;
- invalid `approval_requests` rows with zero or multiple targets are rejected;
- valid approval target rows are accepted and invalid FK values are rejected;
- invalid `execution_journal` scope/target combinations are rejected;
- `graph_runs` cannot be inserted without `project_id`;
- `graph_runs` can be inserted with a valid `project_id` and `NULL task_id`;
- FK, UNIQUE, CHECK, and transaction rollback behavior works as specified.

### Interface checks

- CLI `--version`, `platform info`, and `storage status` work against a temporary/test database.
- Desktop frontend production build succeeds.
- Tauri desktop check/build succeeds where Windows prerequisites permit it.
- Both interfaces resolve the same Application service contract.

Do not report a check as PASS unless the command actually ran and succeeded. If Node/Tauri prerequisites are absent, report the exact blocker and mark only the affected GUI check as BLOCKED; do not conceal it or silently skip it.

## 9. Allowed paths

Only create or modify files needed for this Mission in the following areas:

- Root `Cargo.toml`, `Cargo.lock`, and Rust toolchain/config files directly required by the workspace.
- `crates/gantry-domain/**`
- `crates/gantry-harness/**`
- `crates/gantry-graph/**`
- `crates/gantry-loop/**`
- `crates/gantry-storage/**`
- `crates/gantry-adapters/**`
- `crates/gantry-app/**`
- `apps/cli/**`
- `apps/desktop/**`
- `migrations/**` (or the location required by the chosen migration tool)
- `tests/**`
- `.gitignore` (only to exclude generated build output, local DBs, secrets, and frontend dependencies)
- `docs/missions/MISSION-01/**`
- `docs/history/MISSION-01/**`
- `docs/PROJECT_STATE.md`
- `docs/history/mission-index.md`

If the repository uses a documented alternative directory layout, record the exact mapping before writing files. Any path outside the allowed areas requires a stop and user approval.

## 10. Prohibited work

Do not:

- modify or delete any Mission 00 historical report, review report, approval record, decision summary, or approved ADR;
- change accepted ADR decisions without a new, explicit ADR and user approval;
- implement the full Harness management workflow, natural-language change pipeline, Loop execution engine, Graph execution engine, Graph Editor, Multi-Agent collaboration, or full Tool Runtime;
- implement cross-process IPC or claim the Hybrid Engine Process is complete;
- store secrets in plaintext;
- add a second SQLite driver or a second competing Application API;
- add speculative plugin systems, distributed services, remote server mode, or unnecessary abstraction layers;
- change global Git configuration or install system-wide tooling without explicit permission;
- use destructive Git commands (`reset --hard`, `clean`, forced checkout, history rewrite);
- commit runtime databases, build outputs, secrets, or local environment files;
- proceed after discovering a pre-existing unapproved working-tree modification without preserving and reporting it.

Do not start Mission 02 or any later Mission.

## 11. Required Mission records

Create and maintain:

1. `docs/history/MISSION-01/implementation-design.md`
   - actual workspace layout and dependency DAG;
   - Rust/toolchain versions and selected dependency versions;
   - SQLite driver decision and rationale;
   - 20-table mapping and ER/schema coverage;
   - state machine and REV-02/03/04/06/07 implementation mapping;
   - migration strategy and connection configuration;
   - interface composition and shared Application API;
   - unresolved decisions and deviations from accepted architecture.

2. `docs/history/MISSION-01/final-report.md`
   - final verdict (`PASS`, `PARTIAL PASS`, or `BLOCKED`);
   - exact files created/modified;
   - Cargo workspace/package inventory;
   - database migration and table count;
   - test/build commands with results;
   - GUI/CLI verification results;
   - all deviations, limitations, and open items;
   - Git status and commit details (do not commit unless `docs/WORK_PROTOCOL.md` explicitly requires or the user separately authorizes it).

3. Update `docs/history/mission-index.md` with Mission 01 status and report link.
4. Update `docs/PROJECT_STATE.md` with current status, completed scope, unresolved items, and next proposed Mission. Do not start the next Mission.

Do not overwrite or rewrite Mission 00 historical records.

## 12. Completion gates

Mission 01 is `PASS` only if all of the following are true:

- The nine approved `gantry-*` packages exist in the workspace and compile, subject to the documented Tauri platform check.
- Dependency direction is documented and acyclic.
- Domain foundation and required status transitions are implemented and tested.
- The initial SQLite migration creates all 20 canonical tables.
- REV-04 and REV-07 database/domain requirements are implemented and tested.
- REV-02, REV-03, and REV-06 are implemented and tested.
- CLI and Desktop shell call the same Application layer; no UI-side DB access or duplicated business logic exists.
- All feasible required checks pass, and any environment-blocked check is precisely identified.
- Mission 01 design and final records are written; project state and mission index are updated.
- No prohibited path or Mission 00 history was modified.

If a non-trivial design conflict, missing canonical table definition, unsafe schema ambiguity, or toolchain blocker prevents safe implementation, stop the affected portion and report `PARTIAL PASS` or `BLOCKED`. Do not guess.

## 13. Final handoff

After completion:

- Stop. Do not begin Mission 02.
- Present the concise final report in the CLI output.
- Treat `docs/history/MISSION-01/final-report.md` and `implementation-design.md` as the durable records.
- Wait for the user to provide the report to ChatGPT and explicitly approve the next Mission.

**END OF MISSION 01**
