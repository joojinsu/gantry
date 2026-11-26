# Mission 03 — 완료 보고서

- Mission ID: `MISSION-03`
- Mission Name: `Graph Runtime, Tool Registry & Agent Provider Contracts`
- Status: **PASS**
- Start Date: 2026-11-25
- Completion Date: 2026-11-25
- Repository Root: `C:\projects_ai\gantry`
- Working Mode: `IMPLEMENTATION + TESTING + DOCUMENTATION`
- Baseline Commit: `a68f2ea` (`a68f2ea7ea90f5de7af383645269c54080ef0cbf`, `master` == `origin/master`; `92e3654` Mission 00, `5517914` Mission 01, `a68f2ea` Mission 02 보존)

---

## 1. Final Verdict

**최종 판정: `PASS`**

Gantry Engineering Platform의 **Graph Runtime(정규 JSON v1, 8단계 정적 컴파일러, ADR-0006 7종 노드, 제한 병렬·BoundedLoop·체크포인트·크래시 복구), `REV-09` 안전 표현식 및 예산 초과 종단 실패 전이, `REV-01` 단일 `ValidatorPort`, Tool Registry, 오프라인 Mock Agent Provider 계약, SQLite Additive Migration v3, CLI 및 Tauri 2 + React Desktop GUI(`Graph Studio`, `Tools & Providers`)** 를 구현하고 모든 자동화 품질·테스트·빌드 게이트를 통과했다.

- **Rust 검증**: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace` (**47 passed, 0 failed, 0 ignored**), `cargo tree --workspace --depth 1`, `cargo build -p gantry-cli`, `cargo build -p gantry-desktop` **전건 Exit Code `0`**.
- **Desktop UI 검증**: `npm --prefix apps/desktop/ui test` (**4 passed, 0 failed**), `npm --prefix apps/desktop/ui run build` (`tsc --noEmit && vite build`) **Exit Code `0`**.
- **수동 Desktop GUI 창 시각 스모크 테스트**: 헤드리스 에이전트 환경 특성상 **`NOT PERFORMED`** — 자동화 UI 테스트, TypeScript 검사, Vite 빌드, Tauri 2 Windows 바이너리 링크와 명확히 구분해 보고한다.
- **Git Commit / Push**: 규칙에 따라 **미수행** (사용자 검토 및 명시적 승인 대기).

---

## 2. Repository Root, Baseline & Preflight Result

- **Repository Root**: `C:\projects_ai\gantry` (Gantry 저장소 확인; GOAD / 기존 Python Harness 아님)
- **Baseline / Current `HEAD`**: `a68f2ea7ea90f5de7af383645269c54080ef0cbf` (`master` == `origin/master` `https://github.com/joojinsu/gantry.git`)
- **사전 이력 확인**: `92e3654` (Mission 00), `5517914` (Mission 01), `a68f2ea` (Mission 02) 보존.
- **Preflight 워킹 트리**: Clean (사용자 배치 명세 `docs/missions/MISSION-03/mission.md` 1건만 존재).
- **툴체인 확인**: `rustc 1.100.0`, `cargo 1.100.0`, `rustfmt 1.11.0-stable`, `clippy 0.1.100`, `Node v24.20.0`, `npm 11.19.0`.
- **9개 Crate 비순환 DAG**: 기존 9개 패키지 유지(10번째 Crate 미생성, 이름 변경 없음, 역방향 의존 0건).

---

## 3. Implemented Graph Runtime & Actual 7 Node Types

ADR-0006 및 `0001_initial_schema.sql`의 표준 7종 노드 타입을 모두 보존·실행 구현했다(`crates/gantry-graph/src/schema.rs`, `crates/gantry-app/src/graph_service.rs`):

1. `AgentNode`: 공급자 중립 `AgentProviderPort` 호출, 구조화 출력 스키마 검증, 토큰 사용량 회계, Agent 제안 Tool 호출의 Application 계층 독립 권한 검증.
2. `ToolNode`: 핀 고정 `tool_id@version` 해석, 실행 시점 최소 권한 검사, 입·출력 스키마 검증, 민감정보 Redaction, `tool_invocations` 영속화.
3. `ValidatorNode`: 단일 권위 `ValidatorPort`(`REV-01`) 위임 및 `validation_reports(run_id=...)` 기록.
4. `ApprovalGateNode`: 해시 바인딩 `approval_requests(node_exec_id=...)` 생성 후 `WaitingApproval` 일시정지; 명시적 `GrantApproval` 없이는 재개 차단, `DenyApproval` 시 `Cancelled`.
5. `DecisionNode`: `REV-09` 안전 표현식 평가로 `true_branch` / `false_branch` 선택, 미선택 브랜치 `Skipped` 표시.
6. `ParallelJoinNode`: 2개 이상 입력 팬인 필수, `AllSuccess` / `FailFast` / `Quorum { min_success }` 합류.
7. `BoundedLoopNode`: `max_iterations`(상한 100), `continue_expr`, `loop_timeout_ms`, 선택적 `token_budget`, 중첩 깊이 ≤ 2, `loop_path` 영속화.

*(별도 비실행 구조 노드 없음 — 진입/종단 노드는 in-degree/out-degree 0 기반으로 컴파일러가 산출한다.)*

---

## 4. Graph Definition Canonicalization, Compiler, Expression Grammar & Budget Rules

- **정규화**: `canonicalize_graph_definition`이 노드/엣지/포트/JSON 키를 재귀 정렬해 결정론적 `definition_digest`(`sha256:`) 및 `compiled_plan_hash` 산출.
- **8단계 정적 컴파일러 (`gantry-graph::compiler`)**: 미지원 `schema_version` 거부, 중복 ID/누락 참조/포트 타입 불일치 거부, Kahn 위상 정렬로 일반 사이클·자기 루프 차단(`GRAPH_CYCLE_DETECTED`), 도달 불가능 노드 차단, Tool/Provider 카탈로그 정적 검증(노드 미실행, 비밀 미해석).
- **안전 표현식 문법 (`gantry-graph::expr`, `REV-09`)**: `or`/`and`/`not`/괄호/비교(`==`,`!=`,`<`,`<=`,`>`,`>=`)/`exists(path)`/리터럴/경로(`$.inputs.*`, `$.nodes.*`, `$.loop.*`, `$.budget.*`, RFC 6901)만 허용. 암묵적 형변환 금지, 누락 경로 구조화 오류, 적대적 입력(`eval(...)`, SQL/쉘 인젝션, `__proto__`) 파싱 차단, 길이(1024B)/깊이(16)/연산(128) 상한 강제.
- **예산 초과 전이 (`REV-09`)**: `max_tokens`, `max_steps`, `max_elapsed_ms`, `max_total_loop_iterations`, `max_parallelism` 초과 시 절대 `WaitingApproval`로 전환하지 않고 종단 `Failed` (`error_code = "BudgetExceeded"`)로 전이.

---

## 5. Scheduler, Concurrency, Retry, Timeout & Cancellation

- 준비된 독립 노드 배치는 `std::thread::scope`로 `budget.max_parallelism` 이하 병렬 실행.
- SQLite 트랜잭션은 외부 Tool / Provider / Validator 호출 중 절대 점유하지 않고(짧은 `BEGIN IMMEDIATE` 의도 기록 → 연결 해제 → 외부 실행 → 짧은 결과/저널/체크포인트 기록) 실행.
- 재시도는 일시적 오류 + 멱등 연산(또는 명시적 `idempotency_key_template` + `allow_non_idempotent_with_key=true`)에 한해 `max_attempts <= 5`로 제한.
- 노드/런 타임아웃, 협력적 취소(`cancel_graph_run`, 저널·체크포인트 보존), `idempotency_keys` 기반 중복 실행 방지를 구현·검증.

---

## 6. Run Snapshot, Journal, Checkpoint, Event, Lock & Recovery

- **불변 스냅샷 (`graph_run_snapshots`)**: 정의 JSON, 다이제스트, 컴파일러 버전, 핀된 Tool/Provider, 입력 다이제스트, 예산을 런 생성 시 고정 — 이후 디스크 그래프 수정이 기존 Run을 변경하지 않음.
- **체크포인트 (`checkpoints`)**: `schema_version = 1`, `512 KiB` 상한, SHA-256 무결성 검증(변조 시 거부).
- **저널 & 락/펜싱**: `execution_journal` (`JournalScope::GraphRun` 해시 체인) + `execution_locks` (`run:<run_id>`, 단조 증가 `fencing_token` 검증으로 stale worker 차단).
- **크래시 복구 (`inspect_graph_recovery` / `recover_graph_run`)**:
  - 깨끗한 경계 또는 멱등 `NodeIntent` → 안전 재개/재실행(`SafeToResume` / `SafeToReplay`).
  - 비멱등 `NodeIntent`(예: `gantry.mock.workspace_write` 부작용 발생 후 크래시) → **절대 맹목 재실행하지 않고** `NeedsIntervention` 전이 + `RecoveryRequiredDetected` 이벤트 및 감사 기록.
- **커서 기반 이벤트 캐치업**: `poll_events(project_id, after_seq, limit)`로 단절된 클라이언트의 누락 이벤트 순차 재생.

---

## 7. Tool Registry & Execution Safety

- `tool_registry` 테이블 + `gantry-app` 서비스(등록, 중복 버전 충돌 차단, 조회, 정의 검증, 사유 필수 활성화/비활성화).
- 실행 시점 입·출력 `SimpleSchema` 및 `max_output_bytes` 검증, 최소 권한 검사(`TOOL_PERMISSION_DENIED`), 민감 키 및 인라인 토큰(`Bearer `, `sk-`, `ghp_`, `AIza`) 자동 Redaction.
- 안전 내장/테스트 도구 5종만 제공(`gantry.echo`, `gantry.harness.read_summary`, `gantry.mock.workspace_write`[인메모리 테스트 더블], `gantry.mock.flaky`, `gantry.mock.slow`); 비제한 쉘·스크립트·디스크 쓰기·외부 네트워크 도구 0건.

---

## 8. Agent Provider & Model Contracts (No Live Providers)

- 공급자 중립 `AgentProviderPort` / `AgentProviderProfile` / `ProviderCapabilities` / `NormalizedProviderError` 구현.
- **실제 상용 LLM Provider 호출·SDK·외부 네트워크 접근·실제 API 키: 0건** — 오프라인 결정론적 `MockAgentProvider`(`mock-default`, `mock-no-tools`)로만 테스트.
- `secret_ref`는 `keychain://` 또는 `env://`만 허용하며, 조회 DTO(`ProviderProfileRecord`)·CLI·GUI·로그에는 마스킹된 형태(`keychain://***_key`)만 노출.

---

## 9. `REV-01` ~ `REV-10` Traceability Matrix

| ID | 상태 | 근거 / 테스트 증거 |
|---|---|---|
| **REV-01** | **RESOLVED (M03)** | `gantry_domain::ValidatorPort` + `gantry_harness::AuthoritativeHarnessValidator`를 Graph `ValidatorNode`와 `gantry_loop::LoopValidatingRunner`가 공유 — `mission_03_runtime::rev01_graph_validator_node_and_loop_validating_phase_share_authoritative_validator` 통과 |
| **REV-09** | **RESOLVED (M03)** | `gantry-graph::expr` 안전 표현식 + `check_budget_exceeded` → `Failed(BudgetExceeded)` — `gantry_graph::tests::rev09_*` 및 `mission_03_runtime::retry_timeout_budget_exhaustion_approval_gate_cancel_and_idempotency` 통과 |
| **REV-02** | **RESOLVED (M01+M02+M03)** | `GrantApproval` / `DenyApproval` 단일 명령이 ChangeRequest와 Graph `ApprovalGateNode` 모두에서 동작 검증 |
| **REV-03** | **RESOLVED (M01+M03)** | `graph_runs.project_id NOT NULL FK` + standalone `task_id = NULL` 실행 검증 |
| **REV-04** | **RESOLVED (M01+M02+M03)** | 20개 정규 테이블 + `approval_requests` 전용 Nullable FK (`change_id`, `node_exec_id`) 실사용 검증 |
| **REV-06** | **RESOLVED (M01+M02)** | `Drafting` 배제 및 `DirectUserCommit`/`ExplicitGate` 유지(회귀 0건) |
| **REV-07** | **RESOLVED (M01+M02+M03)** | `execution_journal` `HarnessChange` + `GraphRun` 양 스코프 및 `NeedsIntervention` 검증 |
| **REV-08** | **RESOLVED (M02)** | Windows Atomic Apply & 9단계 복구 전체 회귀 테스트 통과 |
| **REV-10** | **PARTIALLY RESOLVED (M02) / SPLIT** | Part 1(Governed Rollback 및 비비밀 뷰) 유지; Part 2(OS Keychain / Secret 설정 UI) **Mission 05** 이월 |
| **REV-05** | **DEFERRED (M05)** | Local Engine Process 싱글톤 임대(`system:engine:singleton`) 및 IPC 핸드오프 — **Mission 05** 이월 |

---

## 10. SQLite Migration Decision (v3)

- **신규 추가 마이그레이션**: `migrations/0003_mission_03_graph_tool_provider.sql` (Additive, Checksummed, Transactional, Idempotent).
- **기존 마이그레이션 불변성**: `0001_initial_schema.sql` 및 `0002_mission_02_harness_governance.sql` **바이트 단위 변경 0건**.
- **추가 테이블 (4개)**: `graph_run_snapshots`, `graph_node_execution_details`, `tool_registry`, `agent_provider_profiles` (명시적 인덱스 및 CHECK/FK 제약 포함).
- **실제 v2 → v3 업그레이드 검증**: `mission_03_runtime::upgrade_from_mission_02_v2_database_preserves_existing_data_and_applies_v3`에서 Mission 02 v2 DB에 저장된 프로젝트·Harness 인덱스가 v3 업그레이드 후 무손실 보존됨을 검증.

---

## 11. CLI & Desktop GUI Feature Summary and Verification Boundary

- **CLI**: `gantry graph list|show|validate|run|runs|status|trace|cancel|resume|recovery|recover`, `gantry tool list|show|validate|enable|disable`, `gantry provider list|show|validate` (`--json` 지원, 기존 `platform`/`storage`/`project`/`harness`/`change`/`approval` 정상 유지).
- **Desktop GUI**: 19개 신규 thin Tauri 명령 + `GraphStudioWorkspace.tsx`(편집·검증·토폴로지·실행·라이브 모니터·`WaitingApproval` 명시적 승인·`NeedsIntervention` 해결·커서 이벤트 캐치업) + `CatalogWorkspace.tsx`(Tool 카탈로그·스키마·활성화 토글·Provider 프로파일·마스킹된 `secret_ref`).
- **검증 경계**:
  - 자동화 UI 테스트 (`vitest run` **4/4**), `tsc --noEmit && vite build`, Tauri Rust 테스트 및 Windows 바이너리 링크: **PASS**.
  - 수동 Windows 데스크톱 창 시각 스모크 테스트: **`NOT PERFORMED`** (헤드리스 세션 한계).

---

## 12. Exact Validation Commands, Exit Codes & Test Counts

| # | Command | Exit Code | Result / Count |
|---|---|---|---|
| 1 | `cargo fmt --all -- --check` | `0` | **PASS** (diff 0) |
| 2 | `cargo check --workspace --all-targets` | `0` | **PASS** (9 packages, 0 warnings) |
| 3 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | `0` | **PASS** (0 warnings) |
| 4 | `cargo test --workspace` | `0` | **PASS — 47 passed, 0 failed, 0 ignored** (`gantry-domain` 10, `gantry-graph` 6, `gantry-harness` 5, `gantry-adapters` 5, `gantry-app` 1, `gantry-desktop` 1, `gantry-cli/cli_smoke` 3, `gantry-storage/schema_foundation` 6, `gantry-storage/mission_02_governance` 4, `gantry-storage/mission_03_runtime` 6) |
| 5 | `cargo tree --workspace --depth 1` | `0` | **PASS** (9 crates, acyclic DAG, 0 reverse deps) |
| 6 | `cargo build -p gantry-cli` | `0` | **PASS** |
| 7 | `cargo build -p gantry-desktop` | `0` | **PASS** (Tauri 2 Windows binary linked) |
| 8 | `npm --prefix apps/desktop/ui test` | `0` | **PASS — 4 passed, 0 failed** (`src/App.test.tsx`) |
| 9 | `npm --prefix apps/desktop/ui run build` | `0` | **PASS** (`tsc --noEmit && vite build`, 1.81s) |
| 10 | Live CLI smoke (`gantry --version`, `--db <TEMP> storage status`, `tool list`, `provider list`, `graph recovery`, temp DB 삭제) | `0` | **PASS** (WAL, FK=true, 20/20 tables, v1+v2+v3) |

---

## 13. Complete File Inventory & Counts

- **Created (21개 + 사용자 배치 명세 1개 = Untracked 22개)**:
  - Rust (17): `crates/gantry-domain/src/validation.rs`, `crates/gantry-harness/src/validator_port.rs`, `crates/gantry-loop/src/validating.rs`, `crates/gantry-graph/src/{compiler,expr,limits,provider,scheduler,schema,tools}.rs`, `crates/gantry-adapters/src/{mock_provider,mock_tools}.rs`, `crates/gantry-app/src/{graph_dto,graph_service}.rs`, `crates/gantry-storage/src/graph_repository.rs`, `crates/gantry-storage/tests/mission_03_runtime.rs`, `migrations/0003_mission_03_graph_tool_provider.sql`
  - Desktop UI (2): `apps/desktop/ui/src/GraphStudioWorkspace.tsx`, `apps/desktop/ui/src/CatalogWorkspace.tsx`
  - Docs (2): `docs/history/MISSION-03/implementation-design.md`, `docs/history/MISSION-03/final-report.md`
  - 사용자 배치 명세 (1, 별도 보존): `docs/missions/MISSION-03/mission.md`
- **Modified (32개)**:
  - `Cargo.lock`, `crates/gantry-domain/{Cargo.toml,src/{lib,lifecycle,models}.rs}`, `crates/gantry-harness/src/lib.rs`, `crates/gantry-loop/{Cargo.toml,src/lib.rs}`, `crates/gantry-graph/{Cargo.toml,src/lib.rs}`, `crates/gantry-adapters/{Cargo.toml,src/lib.rs}`, `crates/gantry-app/src/{dto,lib,ports,service}.rs`, `crates/gantry-storage/{Cargo.toml,src/{lib,migrations,repository}.rs,tests/{mission_02_governance,schema_foundation}.rs}`, `apps/cli/{src/main.rs,tests/cli_smoke.rs}`, `apps/desktop/src-tauri/src/lib.rs`, `apps/desktop/ui/src/{App.tsx,App.test.tsx,api.ts,styles.css,types.ts}`, `docs/PROJECT_STATE.md`, `docs/history/mission-index.md`
- **Deleted**: **0개**
- **불변 기록 보존**: Mission 00/01/02 이력·ADR 및 `migrations/0001_initial_schema.sql`, `migrations/0002_mission_02_harness_governance.sql` 변경 **0건**.

---

## 14. Security Limitations, Technical Debt & Deferred Items

- **상태명 참고**: `GraphRunStatus::Succeeded`가 `0001_initial_schema.sql` 및 Mission 00 Diagram 7에서 승인된 완료 상태(`is_completed() == true`)다.
- **오프라인 Mock 전용**: 상용 LLM Provider 어댑터(OpenAI/Anthropic/Gemini/Ollama) 및 OS Keychain 비밀 저장소는 의도적으로 미구현 상태이며 추후 승인된 Mission에서 도입한다.
- **기존 유지보수 참고**: `serde_yaml 0.9` deprecation(Mission 02 `gantry-harness::parser` 내 캡슐화) 및 `apps/desktop/ui` devDependency(`vitest`/`jsdom`) `npm audit` 3건(프로덕션 번들 미포함).
- **이월 범위**: Engineering Loop 전체 오케스트레이션(Mission 04), Local Engine Process IPC 데몬 및 `REV-05` / `REV-10 Part 2`(Mission 05).

---

## 15. Git Status Confirmation

- **Baseline `HEAD`**: `a68f2ea` (`a68f2ea7ea90f5de7af383645269c54080ef0cbf`) 변경 없음.
- **`git add` / `git commit` / `git push` / `git reset`**: **미수행**.
- **`git diff --check`**: Exit Code `0` (공백/충돌 오류 0건).
- 무시 대상 빌드 산출물(`target/`, `apps/desktop/ui/node_modules/`, `apps/desktop/ui/dist/`, `apps/desktop/src-tauri/gen/`) 외 임시 DB·비밀 파일 **0건**.

---

## 16. Next Mission Proposal (Mission 04)

- **제안 Mission 04 — Engineering Loop Runtime & Mission/Task Orchestration**:
  - 범위: Mission/Task 전체 생명주기(`Requested → Analyzing → Planning → Executing → Validating → Evaluating → Retrying/Blocked/Paused → Completed/Failed/Cancelled`), Task 스케줄링, Loop 평가(`loop_evaluations`) 및 재계획/재시도 정책, `GraphRuntime` 및 `REV-01` `ValidatorPort` 통합, CLI/GUI Mission 제어 워크스페이스.
  - 선행 조건: 사용자의 Mission 03 보고서·설계서·Git Diff 검토, Mission 03 Git 커밋/푸시 승인(선택), 및 **Mission 04 명시적 착수 승인**.

**Mission 04는 시작하지 않고 여기서 중단한다.**

---

## 17. Addendum `M03-HARDEN-01`: Non-Idempotent Tool Retry Fail-Closed Hardening (2026-11-26)

### 17.1 감사 갭 및 보완 조치 요약
- **이전 상태(보존)**: 기존 Mission 03 기준선(§1~§16, 47/47 테스트)에서는 `allow_non_idempotent_with_key = true`와 비어 있지 않은 `idempotency_key_template`이 설정되면 비멱등 Tool(`is_idempotent = false`)의 `max_attempts > 1` 재시도를 허용했으나, `ToolExecutor`의 종단간 `idempotency_key` 중복 방지(deduplication)는 미구현 상태였다.
- **보수적 Fail-Closed 보완(`M03-HARDEN-01`)**:
  - **`crates/gantry-graph/src/compiler.rs`**: `NodeConfig::Tool`이 비멱등 Tool에 `max_attempts > 1`을 설정하면 `allow_non_idempotent_with_key`·`idempotency_key_template` 설정 여부와 무관하게 무조건 `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE` 진단 오류를 반환하도록 강화(`enforce_catalog == false`일 때도 카탈로그에 알려진 비멱등 Tool 또는 `allow_non_idempotent_with_key && max_attempts > 1` 거부).
  - **`crates/gantry-graph/src/schema.rs`**: `RetryPolicy::allow_non_idempotent_with_key` 및 `idempotency_key_template` 필드는 스키마 호환성 및 향후 재개방을 위해 유지하되 fail-closed 우회 불가 정책을 주석으로 명시.
  - **`crates/gantry-app/src/graph_service.rs`**:
    1. `execute_single_node` 진입 시 `NodeConfig::Tool`의 `!is_idempotent && max_attempts > 1`을 감지하면 `ToolExecutorPort::invoke` 호출 전 즉시 펜싱 검증 후 `graph_node_executions`(`Failed`, `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE`), `execution_journal`(`NodeFailed`), 감사 로그(`tool.retry.denied`)를 기록하고 실패 반환(사전 컴파일·직렬화·오래된 `Queued` 런 방어).
    2. `execute_single_node`의 `can_retry` 조건에서 `|| node.retry.allow_non_idempotent_with_key` 제거(`is_idempotent` 노드만 자동 재시도 가능).
    3. `execute_tool_call`에도 `max_attempts`를 전달해 `executor.invoke(&req)` 직전 `!tool_def.is_idempotent && max_attempts > 1` 2차 차단 + `tool.retry.denied` 감사 로그 기록.
  - **Keyed Retry 현재 상태**: `ToolExecutor` 종단간 중복 방지 구현 및 §10.3 재개방 계약(5개 선행 조건) 충족 전까지 **미지원/이월(Deferred)** 유지.
  - **수동 데스크톱 GUI 창 시각 검증**: **`NOT PERFORMED`**.

### 17.2 `M03-HARDEN-01` 7종 결정론적 테스트 증명 (§3.4)
- `gantry_graph::tests::compiler_unconditionally_rejects_non_idempotent_tool_retries_even_with_key` 및 `mission_03_runtime::m03_harden_01_non_idempotent_tool_retry_fail_closed_compiler_runtime_and_recovery`에서 7개 케이스 전건 검증 완료:
  1. 비멱등 Tool + `max_attempts = 2` + `allow_non_idempotent_with_key = false` → 컴파일 `Fail`(`TOOL_NON_IDEMPOTENT_RETRY_UNSAFE`) 및 실행 차단.
  2. 비멱등 Tool + `max_attempts = 2` + `allow_non_idempotent_with_key = true` + 비어 있지 않은 `idempotency_key_template` → 컴파일 `Fail`(`TOOL_NON_IDEMPOTENT_RETRY_UNSAFE`) 및 실행 차단.
  3. 비멱등 Tool + `max_attempts = 1` → 컴파일 `Pass` 및 단일 실행 `Succeeded`.
  4. 멱등 Tool + `max_attempts = 3` → 컴파일 `Pass` 및 실행 `Succeeded`.
  5. 사전 저장된 `Queued` 런(`allow_non_idempotent_with_key = true` + 키 템플릿 포함) 재개 시 런타임이 `ToolExecutorPort::invoke` 호출 전 즉시 거부 (`Failed`, `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE`, `workspace_write_count` 변화 0, `tool_invocations` 0건, `tool.retry.denied` 감사 로그 기록).
  6. 일시 오류(`gantry.mock.flaky`)를 겪는 멱등 Tool(`max_attempts = 3`) → 1회 실패 후 재시도 2회차 `Succeeded`.
  7. 비멱등 Tool 부작용 후 크래시(`AfterSideEffectBeforePersist`, `allow_non_idempotent_with_key = true` 포함) → `NeedsIntervention` 분류 및 무재생 에스컬레이션 유지.

### 17.3 `M03-HARDEN-01` 사후 전체 검증 결과 (Exit Codes & Counts)

| # | Command | Exit Code | Result / Count |
|---|---|---|---|
| 1 | `cargo fmt --all -- --check` | `0` | **PASS** |
| 2 | `cargo check --workspace --all-targets` | `0` | **PASS** (0 warnings) |
| 3 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | `0` | **PASS** (0 warnings) |
| 4 | `cargo test --workspace` | `0` | **PASS — 49 passed, 0 failed, 0 ignored** (`gantry-adapters` 5, `gantry-app` 1, `gantry-cli/cli_smoke` 3, `gantry-desktop` 1, `gantry-domain` 10, `gantry-graph` 7, `gantry-harness` 5, `gantry-storage/mission_02_governance` 4, `gantry-storage/mission_03_runtime` 7, `gantry-storage/schema_foundation` 6) |
| 5 | `cargo test --test mission_03_runtime` | `0` | **PASS — 7 passed, 0 failed** |
| 6 | `cargo build -p gantry-cli` | `0` | **PASS** |
| 7 | `cargo build -p gantry-desktop` | `0` | **PASS** |
| 8 | `npm --prefix apps/desktop/ui test` | `0` | **PASS — 4 passed, 0 failed** (`src/App.test.tsx`) |
| 9 | `npm --prefix apps/desktop/ui run build` | `0` | **PASS** (`tsc --noEmit && vite build`, 1.06s) |

- **Git 경계 확인**: `HEAD` `a68f2ea` 유지, `git add`/`commit`/`push`/`reset` 미수행, `migrations/0001~0003` 무수정, 신규 Crate/Migration 없음, Mission 04 미착수.
