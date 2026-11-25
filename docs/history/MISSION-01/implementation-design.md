# Mission 01 — Implementation Design Record

- Document ID: EP-IMPL-M01-01
- Mission ID: `MISSION-01`
- Date: 2026-11-25
- Baseline Commit: `92e3654b51c58d8afe957e746418c4b39c84e26e`
- Approved Architecture Basis: Mission 00 (`ADR-0001`~`ADR-0006` `ACCEPTED`, `OD-001`~`OD-005` `APPROVED`, `REV-02`/`03`/`04`/`06`/`07`)

---

## 1. 실제 Workspace 레이아웃 및 의존성 DAG

### 1.1 채택된 파일시스템 레이아웃

`docs/missions/MISSION-01/mission.md` §4·§9의 허용 경로 명세를 준수하여 다음 레이아웃을 채택했다. (`docs/architecture/component-boundaries.md`의 초기 예시 `crates/gantry-cli`, `apps/gantry-desktop` 대비 상위 문서 우선순위 원칙 `WORK_PROTOCOL.md` §1에 따라 Mission 01 명세 레이아웃 `apps/cli`, `apps/desktop`을 적용했으며, Cargo 패키지 이름은 9개 모두 승인된 `gantry-*`를 정확히 유지했다.)

```text
Cargo.toml                    # Rust Workspace Root (resolver = "2")
Cargo.lock                    # Locked dependency graph (459 crates)
.gitignore                    # target/, *.db*, node_modules/, dist/, .env*
migrations/
  0001_initial_schema.sql     # 20개 정규 테이블 초기 물리 스키마
crates/
  gantry-domain/              # 순수 도메인 ID, UTC 타임스탬프, 상태 기계, 에러
  gantry-harness/             # Harness 기초 계약 (OD-003 포맷, ChangeRequestDescriptor)
  gantry-graph/               # Graph 기초 계약 (7종 노드, REV-03 GraphRunDescriptor)
  gantry-loop/                # Engineering Loop 기초 계약 (MissionDescriptor)
  gantry-app/                 # 공유 PlatformApi, Ports(StoragePort), REV-02 ApprovalCommand, AppError
  gantry-storage/             # SQLite WAL/FK/Migration 러너, SqliteStorage(StoragePort), 20-table 통합 테스트
  gantry-adapters/            # 단일 로컬 DB 경로 해석기(LocalPathsAdapter)
apps/
  cli/                        # Cargo package: gantry-cli (binary: gantry)
  desktop/
    src-tauri/                # Cargo package: gantry-desktop (Tauri 2 thin bridge)
    ui/                       # React 19 + TypeScript + Vite 6 최소 쉘
docs/history/MISSION-01/      # implementation-design.md, final-report.md
```

### 1.2 검증된 비순환 의존성 DAG (`cargo tree --workspace --depth 1`)

```mermaid
flowchart TB
    CLI["gantry-cli\n(apps/cli — Composition Root)"]
    Desktop["gantry-desktop\n(apps/desktop/src-tauri — Composition Root)"]
    Storage["gantry-storage\n(crates/gantry-storage — SQLite Port Impl)"]
    Adapters["gantry-adapters\n(crates/gantry-adapters — LocalPathsAdapter)"]
    App["gantry-app\n(crates/gantry-app — PlatformApi & Ports)"]
    Harness["gantry-harness\n(crates/gantry-harness)"]
    Graph["gantry-graph\n(crates/gantry-graph)"]
    Loop["gantry-loop\n(crates/gantry-loop)"]
    Domain["gantry-domain\n(crates/gantry-domain — Zero I/O)"]

    CLI --> App
    CLI --> Storage
    CLI --> Adapters
    Desktop --> App
    Desktop --> Storage
    Desktop --> Adapters

    Storage --> App
    Storage --> Domain
    Adapters --> App

    App --> Domain
    App --> Harness
    App --> Graph
    App --> Loop

    Harness --> Domain
    Graph --> Domain
    Loop --> Domain
```

- **의존성 규칙 검증 결과**:
  - `gantry-domain`: `chrono`, `serde`, `thiserror`, `uuid`만 의존 (SQLite, Tauri, CLI, OS I/O 0건).
  - `gantry-harness`, `gantry-graph`, `gantry-loop`: `gantry-domain`, `serde`만 의존.
  - `gantry-app`: `gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `serde`, `thiserror`만 의존 (`gantry-storage` / `gantry-adapters` / UI 미의존).
  - `gantry-storage`, `gantry-adapters`: `gantry-app`의 Port 계약을 구현(단방향).
  - `gantry-cli`, `gantry-desktop`: Composition Root로서 `LocalPathsAdapter` + `SqliteStorage` + `PlatformApp`을 조립. 순환 의존성 **0건**.

---

## 2. 툴체인 및 주요 의존성 버전

| 도구 / 의존성 | 실제 확인 버전 | 용도 |
|---|---|---|
| `rustc` / `cargo` | `1.100.0` (`x86_64-pc-windows-msvc`) | 핵심 Rust 컴파일 및 워크스페이스 빌드 |
| `rustfmt` / `clippy` | `1.11.0-stable` / `0.1.100` | 포맷 및 린트(`-D warnings`) 검증 |
| Visual Studio Build Tools | `Visual Studio Build Tools 2022` (MSVC) | Windows 링크, bundled SQLite C 컴파일, Tauri 빌드 |
| `node` / `npm` | `v24.20.0` / `11.19.0` | Desktop UI TypeScript/Vite 빌드 |
| Microsoft Edge WebView2 | `158.0.4370.33` | Tauri 2 Windows 런타임 |
| `rusqlite` (`bundled`) | `0.32.1` (bundled SQLite `3.46.0`) | 단일 SQLite 드라이버 |
| `tauri` / `tauri-build` | `2.12.7` / `2.7.6` | Desktop 2급 쉘(Rust 백엔드) |
| `clap` | `4.6.10` | CLI 인자 파서 |
| `serde` / `serde_json` | `1.0.229` / `1.0.154` | 공유 DTO 직렬화 |
| `chrono` / `uuid` / `sha2` / `thiserror` | `0.4.45` / `1.29.3` / `0.10.9` / `2.0.21` | UTC 타임스탬프, Typed ID, Migration 해시, 에러 |
| `react` / `typescript` / `vite` / `@tauri-apps/api` | `^19.0.0` / `^5.7.2` / `6.4.6` / `^2.2.0` | Desktop UI 최소 쉘 |

---

## 3. SQLite 드라이버 선정 및 트레이드오프

| 평가 기준 | `rusqlite` (`bundled`) [채택] | `sqlx` (sqlite) |
|---|---|---|
| **Windows 빌드/배포 안정성** | `bundled`로 SQLite C 소스를 내장 빌드하여 외부 DLL 의존성 없음(MSVC 2022 검증 완료) | 추가 `libsqlite3-sys` + async 풀 + 매크로 의존성 트리 증가 |
| **WAL / PRAGMA / `BEGIN IMMEDIATE` 통제** | 연결별 `busy_timeout`, `PRAGMA foreign_keys = ON`, `PRAGMA journal_mode = WAL`, `TransactionBehavior::Immediate`를 결정론적으로 직접 제어 | 커넥션 풀 추상화 뒤에서 연결별 PRAGMA·`BEGIN IMMEDIATE` 세밀 제어가 상대적으로 번거로움 |
| **Migration 제어** | `migrations/0001_initial_schema.sql`을 `include_str!`로 임베드하고 SHA-256 체크섬 검증 + `BEGIN IMMEDIATE` 원자 적용 구현 | `sqlx::migrate!` 편리하나 `DATABASE_URL` 및 async 런타임이 Mission 01 단계부터 필수화 |
| **테스트 용이성** | 동기 API로 `tempfile::TempDir` 파일 DB 테스트가 초고속(0.07s)이며 비동기 런타임 보일러플레이트 없음 | 모든 테스트에 `#[tokio::test]` 필요 |
| **향후 Async Engine 통합** | `gantry-storage` 내부에 완전 캡슐화되어 있으므로 Phase 5 Local Engine 도입 시 `spawn_blocking` 단일 Writer 워커로 자연스럽게 연결 가능 | 네이티브 async 인터페이스 제공 |

**결정**: 단일 SQLite 드라이버로 **`rusqlite 0.32` (`features = ["bundled"]`)** 을 채택한다. 모든 `rusqlite::Error`는 `gantry-storage` 경계에서 `gantry_app::AppError::Storage`로 변환되며 도메인이나 UI로 누출되지 않는다.

---

## 4. 20개 정규 테이블 물리 스키마 매핑 (`REV-03`, `REV-04`, `REV-06`, `REV-07`)

초기 마이그레이션 `migrations/0001_initial_schema.sql`은 Mission 00 논리 모델의 **20개 정규 테이블 전체**를 생성한다(별도 마이그레이션 추적 테이블 `schema_migrations` 포함 시 총 21개 테이블).

| # | Logical Table | SQL Table | PK | FK | CHECK / UNIQUE | Indexes | Owning Domain |
|---|---|---|---|---|---|---|---|
| 1 | Projects | `projects` | `project_id` | — | `UNIQUE(root_path)`, `status IN ('Active','Archived')` | `idx_projects_status` | Registry & Harness Index |
| 2 | HarnessSnapshots | `harness_snapshots` | `snapshot_id` | `project_id -> projects(RESTRICT)` | — | `idx_harness_snapshots_project_created` | Registry & Harness Index |
| 3 | HarnessArtifactIndex *(M00 ER 보완)* | `harness_artifact_index` | `artifact_id` | `project_id -> projects(CASCADE)`, `snapshot_id -> harness_snapshots(SET NULL)` | `UNIQUE(project_id, relative_path)`, `artifact_kind IN (...)`, `protection_level IN (...)` | `idx_harness_artifact_project_kind` | Registry & Harness Index |
| 4 | HarnessChangeRequests | `harness_change_requests` | `change_id` | `project_id -> projects(RESTRICT)`, `base_snapshot_id -> harness_snapshots(SET NULL)` | `origin_type IN (...)`, `approval_mode IN ('DirectUserCommit','ExplicitGate')`, `status IN ('Requested'..'RolledBack')` *(REV-06: `Drafting` 제외)* | `idx_change_requests_project_status` | Harness Change Governance |
| 5 | ChangeRequestItems *(M00 ER 보완)* | `change_request_items` | `item_id` | `change_id -> harness_change_requests(CASCADE)` | `UNIQUE(change_id, relative_path)`, `operation IN ('Create','Modify','Delete')`, `is_protected IN (0,1)` | `idx_change_items_change` | Harness Change Governance |
| 6 | ValidationReports *(M00 ER 보완)* | `validation_reports` | `report_id` | `project_id -> projects(RESTRICT)`, `change_id -> harness_change_requests(CASCADE)`, `run_id -> graph_runs(CASCADE)` | `status IN ('Pass','Warn','Fail')`, `CHECK(정확히 1개 대상: change_id XOR run_id)` | `idx_validation_reports_change`, `idx_validation_reports_run` | Harness Change Governance / Validation |
| 7 | Missions | `missions` | `mission_id` | `project_id -> projects(RESTRICT)`, `snapshot_id -> harness_snapshots(RESTRICT)` | `status IN (12 states)`, `retry_budget >= 0`, `version >= 1` | `idx_missions_project_status` | Engineering Loop |
| 8 | Tasks | `tasks` | `task_id` | `mission_id -> missions(CASCADE)` | `UNIQUE(mission_id, seq_no)`, `seq_no >= 1`, `status IN (9 states)`, `attempt_count >= 0` | `idx_tasks_mission_status` | Engineering Loop |
| 9 | LoopEvaluations *(M00 ER 보완)* | `loop_evaluations` | `evaluation_id` | `mission_id -> missions(CASCADE)`, `task_id -> tasks(SET NULL)` | `attempt_no >= 1`, `verdict IN ('Pass','RetryableFailure','EscalationRequired','TerminalFailure')` | `idx_loop_evaluations_mission` | Engineering Loop |
| 10 | GraphRuns *(REV-03, REV-07)* | `graph_runs` | `run_id` | `project_id NOT NULL -> projects(RESTRICT)`, `task_id NULLABLE -> tasks(SET NULL)` | `status IN (11 states incl. 'NeedsIntervention')`, `current_seq >= 0` | `idx_graph_runs_project_status`, `idx_graph_runs_task` | Graph Runtime & Trace |
| 11 | GraphNodeExecutions | `graph_node_executions` | `node_exec_id` | `run_id -> graph_runs(CASCADE)` | `UNIQUE(run_id, node_id, loop_path, attempt)`, `node_type IN (7 types)`, `attempt >= 1`, `status IN (7 states)` | `idx_node_execs_run_status` | Graph Runtime & Trace |
| 12 | Checkpoints | `checkpoints` | `checkpoint_id` | `run_id -> graph_runs(CASCADE)` | `journal_seq >= 0` | `idx_checkpoints_run_seq` | Graph Runtime & Trace |
| 13 | ToolInvocations *(M00 ER 보완)* | `tool_invocations` | `invocation_id` | `run_id -> graph_runs(CASCADE)`, `node_exec_id -> graph_node_executions(CASCADE)` | `side_effect_class IN (4 classes)`, `is_idempotent IN (0,1)`, `duration_ms >= 0` | `idx_tool_invocations_run`, `idx_tool_invocations_node` | Graph Runtime & Trace |
| 14 | ApprovalRequests *(REV-04, REV-06)* | `approval_requests` | `approval_id` | `project_id -> projects(RESTRICT)`, `change_id -> harness_change_requests(CASCADE)`, `run_id -> graph_runs(CASCADE)`, `node_exec_id -> graph_node_executions(CASCADE)` | `CHECK(정확히 1개 대상 FK non-NULL: change_id / run_id / node_exec_id)`, `approval_mode IN ('DirectUserCommit','ExplicitGate')`, `status IN (5 states)` | `idx_approval_requests_project_status`, `_change`, `_run`, `_node` | Governance & Approvals |
| 15 | ApprovalDecisions | `approval_decisions` | `decision_id` | `approval_id -> approval_requests(RESTRICT)` | `decision IN ('Approved','Rejected')`, `approval_mode IN ('DirectUserCommit','ExplicitGate')` | `idx_approval_decisions_approval` | Governance & Approvals |
| 16 | AuditEvents | `audit_events` | `audit_seq (AUTOINCREMENT)` | `project_id -> projects(SET NULL)` | — | `idx_audit_events_correlation`, `idx_audit_events_project_time` | Governance & Approvals |
| 17 | ExecutionLocks | `execution_locks` | `resource_key` | `project_id -> projects(CASCADE)` | `fencing_token >= 1` | `idx_execution_locks_expires`, `idx_execution_locks_project` | Reliability & Concurrency |
| 18 | ExecutionJournal *(REV-07)* | `execution_journal` | `journal_seq (AUTOINCREMENT)` | `run_id -> graph_runs(CASCADE)`, `change_id -> harness_change_requests(CASCADE)` | `journal_scope IN ('GraphRun','HarnessChange')`, `CHECK((GraphRun & run_id & !change_id) OR (HarnessChange & change_id & !run_id))` | `idx_execution_journal_run`, `idx_execution_journal_change` | Reliability & Concurrency |
| 19 | EventStream *(M00 ER 보완)* | `event_stream` | `event_seq (AUTOINCREMENT)` | `project_id -> projects(SET NULL)` | `category IN ('Harness','Loop','Graph','Approval','Lock','System')` | `idx_event_stream_project_seq`, `idx_event_stream_category_seq` | Reliability & Concurrency |
| 20 | IdempotencyKeys *(M00 ER 보완)* | `idempotency_keys` | `idempotency_key` | — | `status IN ('InProgress','Completed','Failed')` | `idx_idempotency_keys_expires` | Reliability & Concurrency |

### 4.1 20개 정규 테이블 물리 ER 다이어그램 (Mission 01 Addendum)

```mermaid
erDiagram
    projects ||--o{ harness_snapshots : "pins"
    projects ||--o{ harness_artifact_index : "indexes"
    harness_snapshots |o--o{ harness_artifact_index : "optionally_tags"
    projects ||--o{ harness_change_requests : "proposes"
    harness_snapshots |o--o{ harness_change_requests : "bases"
    harness_change_requests ||--o{ change_request_items : "contains"
    projects ||--o{ validation_reports : "scopes"
    harness_change_requests |o--o{ validation_reports : "validates_change"
    graph_runs |o--o{ validation_reports : "validates_run"
    projects ||--o{ missions : "owns"
    harness_snapshots ||--o{ missions : "pins_for"
    missions ||--o{ tasks : "decomposes"
    missions ||--o{ loop_evaluations : "evaluates"
    tasks |o--o{ loop_evaluations : "optionally_for"
    projects ||--o{ graph_runs : "owns_rev03"
    tasks |o--o{ graph_runs : "optional_task_rev03"
    graph_runs ||--o{ graph_node_executions : "executes"
    graph_runs ||--o{ checkpoints : "saves"
    graph_runs ||--o{ tool_invocations : "logs"
    graph_node_executions ||--o{ tool_invocations : "invokes"
    projects ||--o{ approval_requests : "scopes"
    harness_change_requests |o--o{ approval_requests : "target_change_rev04"
    graph_runs |o--o{ approval_requests : "target_run_rev04"
    graph_node_executions |o--o{ approval_requests : "target_node_rev04"
    approval_requests ||--o{ approval_decisions : "records"
    projects |o--o{ audit_events : "audits"
    projects |o--o{ execution_locks : "guards"
    graph_runs |o--o{ execution_journal : "journals_run_rev07"
    harness_change_requests |o--o{ execution_journal : "journals_change_rev07"
    projects |o--o{ event_stream : "emits"
    idempotency_keys {
        text idempotency_key PK
        text command_name
        text status
    }
```

---

## 5. 상태 기계 및 REV-02/03/04/06/07 구현 매핑

| Review ID | 요구사항 | 구현 위치 | 테스트 검증 |
|---|---|---|---|
| **REV-02** | 단일 승인 명령 `GrantApproval` / `DenyApproval` (경쟁 명칭 배제) | `crates/gantry-app/src/commands.rs` (`ApprovalCommand`, `GrantApprovalCommand`, `DenyApprovalCommand`) | `approval_command_uses_canonical_rev02_names` |
| **REV-03** | `graph_runs.project_id NOT NULL FK`, `task_id NULLABLE FK` | `migrations/0001_initial_schema.sql`, `crates/gantry-graph/src/lib.rs` (`GraphRunDescriptor`) | `rev03_graph_runs_requires_project_id_and_allows_null_task_id` |
| **REV-04** | 20개 정규 테이블 전체 + `approval_requests` 전용 Nullable FK 3종 + `CHECK(=1)` | `migrations/0001_initial_schema.sql`, `crates/gantry-storage/src/migrations.rs` | `fresh_migration_creates_all_20_canonical_tables_and_enables_wal_and_fk`, `rev04_approval_requests_enforces_exactly_one_valid_target_fk` |
| **REV-06** | `ChangeRequestStatus`에서 `Drafting` 배제 + `ApprovalMode` (`DirectUserCommit` / `ExplicitGate`) 구분 | `crates/gantry-domain/src/lifecycle.rs`, `migrations/0001_initial_schema.sql` | `change_request_lifecycle_excludes_drafting_and_enforces_flow`, `rev06_change_request_rejects_drafting_and_enforces_unique_and_transaction_rollback` |
| **REV-07** | `execution_journal` 대상 일반화(`journal_scope` + `run_id`/`change_id` + `CHECK`) + `GraphRunStatus::NeedsIntervention` | `migrations/0001_initial_schema.sql`, `crates/gantry-domain/src/lifecycle.rs`, `crates/gantry-domain/src/ids.rs` (`JournalScope`) | `graph_run_supports_rev07_needs_intervention_transitions`, `rev07_execution_journal_enforces_scope_and_target_combinations` |

---

## 6. 마이그레이션 전략 및 연결 구성

- **단일 DB 경로 해석**: `gantry-adapters::LocalPathsAdapter::resolve_database_path`가 1) 명시적 인자(`--db`), 2) 환경변수 `GANTRY_DB_PATH`, 3) OS 로컬 앱 데이터 경로(`%LOCALAPPDATA%\gantry\runtime.db` / `$XDG_DATA_HOME/gantry/runtime.db`) 순으로 결정하며 CLI와 Desktop이 동일 함수를 공유한다.
- **연결별 필수 PRAGMA**: `SqliteStorage::open_connection`은 매 연결마다 `busy_timeout = 5000ms`, `PRAGMA foreign_keys = ON`(적용 후 `= 1` 재조회 검증), 파일 DB 대상 `PRAGMA journal_mode = WAL` + `PRAGMA synchronous = NORMAL`을 적용한다.
- **트랜잭션 및 마이그레이션**: `schema_migrations(version, name, checksum_sha256, applied_at)`로 버전을 추적하며, 미적용 마이그레이션은 `BEGIN IMMEDIATE` 트랜잭션 안에서 1회만 적용한다. 이미 적용된 버전은 SHA-256 체크섬 일치 여부를 검증하고 건너뛴다.

---

## 7. 인터페이스 조립 및 공유 Application 계약

- **공유 계약 (`gantry-app`)**: `PlatformApi` trait (`get_platform_info`, `get_storage_status`) + `PlatformApp::new(Arc<dyn StoragePort>)` 팩터리 + `RequestContext` + `AppError`.
- **CLI (`apps/cli`)**: `gantry --version`, `gantry [--db <PATH>] platform info [--json]`, `gantry [--db <PATH>] storage status [--json]` 모두 `PlatformApp`을 호출한다.
- **Desktop (`apps/desktop`)**:
  - `src-tauri`: `DesktopAppState::initialize`가 `LocalPathsAdapter` + `SqliteStorage` + `PlatformApp`을 조립하고 `#[tauri::command]` `get_platform_info`, `get_storage_status`가 얇게 위임한다. `capabilities/default.json`은 `core:default`만 허용하며 FS/Shell 플러그인을 부여하지 않는다.
  - `ui`: React + TypeScript가 `@tauri-apps/api/core`의 `invoke`로만 백엔드를 호출하며 SQLite 접근이나 업무 로직이 없다.
- **Hybrid Engine Seam (`ADR-0003`)**: 현재는 Embedded Library 모드(`PlatformApp`)를 구현했으며, `PlatformApi`의 모든 입출력이 Serde JSON 직렬화 가능하도록 설계해 향후 Phase 5 Local IPC 어댑터를 계약 변경 없이 얹을 수 있다. Cross-process IPC와 Local Engine 데몬은 이번 Mission 범위 밖이다.

---

## 8. 미해결 결정 및 아키텍처 기준선 대비 참고 사항

- **레이아웃 정합 메모**: Mission 01 허용 경로 명세에 따라 `apps/cli`, `apps/desktop/src-tauri`, `apps/desktop/ui` 구조를 채택했다(패키지명은 승인된 `gantry-*` 9종 100% 일치).
- **후속 Mission 이월 항목(보존)**: `REV-01`(Mission 03/04), `REV-02` CLI 편의 매핑(Mission 02), `REV-05` Engine 싱글톤 임대(Mission 05), `REV-06` 적용 파이프라인(Mission 02), `REV-08` Windows Atomic Apply(Mission 02), `REV-09` DecisionNode 표현식/예산(Mission 03), `REV-10` Rollback Command & Settings UI(Mission 02/05).
- **런타임 GUI 윈도우 수동 실행**: 자동화 환경에서는 `gantry-desktop` 바이너리 컴파일/링크, `DesktopAppState` 통합 테스트, 프론트엔드 프로덕션 빌드(`tsc --noEmit && vite build`)까지 검증했으며, 실제 대화형 창 띄우기 확인은 사용자가 데스크톱 세션에서 `cargo run -p gantry-desktop`으로 수행할 수 있다.
