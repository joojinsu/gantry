# Mission 03 — 구현 설계서 (Implementation Design)

- Document ID: `EP-IMPL-M03-01`
- Mission ID: `MISSION-03` (`Graph Runtime, Tool Registry & Agent Provider Contracts`)
- Baseline Commit: `a68f2ea` (`master` / `origin/master`)
- Date: 2026-11-25
- Status: `IMPLEMENTED & VERIFIED`

---

## 1. Crate / 모듈 책임 및 의존성 DAG

기존 승인된 9개 `gantry-*` 패키지를 그대로 유지했으며(10번째 Crate 미생성, 이름 변경 없음), 비순환 의존성 DAG와 역방향 의존 금지 규칙을 준수했다(`cargo tree --workspace --depth 1` 검증 완료).

```mermaid
flowchart TB
    CLI["gantry-cli\n(Composition Root + graph/tool/provider CLI)"]
    UI["apps/desktop/ui\n(React + TS: Graph Studio, Tools & Providers)"]
    Tauri["gantry-desktop (src-tauri)\n(Thin Tauri 2 Bridge + poll_events)"]

    App["gantry-app\n(PlatformApi, Graph Runtime Scheduler,\nTool/Provider Services, Recovery, Cursor Events)"]

    Loop["gantry-loop\n(MissionDescriptor + REV-01 LoopValidatingRunner)"]
    Graph["gantry-graph\n(Schema v1, REV-09 Expr, 8-Stage Compiler,\nTool/Provider Ports, Pure Scheduler & Checkpoint)"]
    Harness["gantry-harness\n(Harness Core + REV-01 AuthoritativeHarnessValidator)"]

    Storage["gantry-storage\n(SQLite WAL, Migration v1..v3, graph_repository)"]
    Adapters["gantry-adapters\n(LocalFs, BuiltinToolExecutor, MockAgentProvider)"]
    Domain["gantry-domain\n(Typed IDs, Lifecycles, SideEffectClass, ValidatorPort)"]

    UI --> Tauri
    Tauri --> App
    CLI --> App
    CLI --> Storage
    CLI --> Adapters
    Tauri --> Storage
    Tauri --> Adapters

    Storage --> App
    Storage --> Graph
    Storage --> Harness
    Storage --> Domain

    Adapters --> App
    Adapters --> Graph
    Adapters --> Harness
    Adapters --> Domain

    App --> Loop
    App --> Graph
    App --> Harness
    App --> Domain

    Loop --> Domain
    Graph --> Domain
    Harness --> Domain
```

- `gantry-domain`: 워크스페이스 내부 의존 0개. `SideEffectClass` 및 `REV-01` 정규 `ValidatorPort` / `ValidatorRequest` / `ValidatorResult` / `ValidationScope` 정의.
- `gantry-harness`: `AuthoritativeHarnessValidator`가 `gantry_domain::ValidatorPort`의 단일 권위 구현을 제공(`crates/gantry-harness/src/validator_port.rs`).
- `gantry-loop`: `LoopValidatingRunner::execute_validating_phase`가 동일 `ValidatorPort`를 호출하는 Mission 04 통합 시임 제공(`crates/gantry-loop/src/validating.rs`, 전체 Loop 엔진은 Mission 04로 이월).
- `gantry-graph`: 순수 Graph Definition v1 스키마, 제한 상한(`limits.rs`), 안전 표현식(`expr.rs`), 8단계 정적 컴파일러(`compiler.rs`), Tool/Provider 계약(`tools.rs`, `provider.rs`), 순수 스케줄러/예산/체크포인트(`scheduler.rs`).
- `gantry-app`: `PlatformApp::with_runtime(...)` 및 `graph_service.rs`에서 실행 스케줄링, 락/펜싱, 멱등성, 크래시 복구, Tool 권한 검증, Agent 제안 Tool 독립 승인, 이벤트 커서 폴링 조율.
- `gantry-storage`: `0003_mission_03_graph_tool_provider.sql` + `graph_repository.rs` (`BEGIN IMMEDIATE`, WAL, `PRAGMA foreign_keys = ON`).
- `gantry-adapters`: `BuiltinToolExecutor` (좁은 범위의 안전 읽기/테스트 더블 전용 — 비제한 쉘/스크립트/네트워크/디스크 쓰기 미제공) 및 `MockAgentProvider` (오프라인 결정론적 목 전용 — 상용 LLM 네트워크/SDK 미도입).

---

## 2. Graph Definition v1 스키마 및 정규화 규칙

- **저장 위치**: 프로젝트 파일시스템 `<root>/.gantry/graphs/*.json` (구성 SoT).
- **스키마 버전**: `schema_version = 1` (`#[serde(deny_unknown_fields)]`, 미지원 버전/미정의 보안 민감 필드는 fail-closed 거부).
- **표준 7종 노드 타입 (ADR-0006 + `0001_initial_schema.sql` CHECK 일치)**:
  1. `AgentNode` (`NodeConfig::Agent`) — Provider Profile 참조, 프롬프트 템플릿, `allowed_tools`, 선택적 `output_schema`, 토큰/타임아웃 제한.
  2. `ToolNode` (`NodeConfig::Tool`) — `tool_id@tool_version` 핀 고정, `input_mapping`, `static_args`, 선택적 `idempotency_key_template`, 타임아웃.
  3. `ValidatorNode` (`NodeConfig::Validator`) — `validator_id`로 단일 `ValidatorPort`(`REV-01`) 위임.
  4. `ApprovalGateNode` (`NodeConfig::ApprovalGate`) — `approval_mode`(`ExplicitGate`/`DirectUserCommit`), `scope_summary`, `ttl_minutes`; 해시 바인딩 `approval_requests` 생성 후 `WaitingApproval` 정지(자동 승인 금지).
  5. `DecisionNode` (`NodeConfig::Decision`) — `REV-09` 안전 표현식으로 `true_branch` / `false_branch` 선택, 미선택 브랜치 `Skipped`.
  6. `ParallelJoinNode` (`NodeConfig::ParallelJoin`) — 2개 이상 입력 엣지 팬인 필수, `AllSuccess` / `FailFast` / `Quorum { min_success }` 정책.
  7. `BoundedLoopNode` (`NodeConfig::BoundedLoop`) — `max_iterations >= 1 && <= 100`, `continue_expr`, `loop_timeout_ms`, 선택적 `token_budget`, 내부 비순환 서브그래프(`body_nodes`, `body_edges`).
- **정규화 및 해시**: `canonicalize_graph_definition`이 노드(`node_id`), 엣지(`edge_id`), 포트(`name`), JSON 객체 키를 재귀적으로 사전순 정렬한 뒤 `sha256:` 다이제스트(`definition_digest`)와 컴파일러 버전+위상 정렬 결합 해시(`compiled_plan_hash`)를 산출한다.

---

## 3. 정적 컴파일러 및 `REV-09` 안전 표현식 계약

### 3.1 8단계 정적 컴파일 파이프라인 (`gantry-graph::compiler`)
`Load → Parse → Schema Validate → Semantic Validate → Type/Port Check → Control-Flow Check → Resource/Budget Check → Compile Plan`
- 정적 검증 단계에서는 노드·Tool·Provider·파일 변경·표현식 평가를 **절대 실행하지 않는다**.
- Kahn 위상 정렬로 일반 사이클 및 자기 루프(`GRAPH_CYCLE_DETECTED`)를 전면 차단하고 도달 불가능 노드(`GRAPH_UNREACHABLE_NODE`), 미선언 포트/타입 불일치(`GRAPH_EDGE_TYPE_MISMATCH`), 등록·활성화되지 않은 Tool/Provider 참조를 거부한다.

### 3.2 `REV-09` 제한 표현식 문법 (`gantry-graph::expr`)
- `eval`, 쉘, JS/Python/WASM/SQL/동적 라이브러리 호출 원천 불가능.
- 허용 연산자: `or`, `and`, `not`, `( ... )`, `==`, `!=`, `<`, `<=`, `>`, `>=`, `exists(<path>)`, 리터럴(`true`/`false`/`null`/정수/실수/문자열), 컨텍스트 경로(`$.inputs.*`, `$.nodes.*`, `$.loop.*`, `$.budget.*` 또는 RFC 6901 `/inputs/...`).
- 엄격한 타입 규칙: 암묵적 형변환 금지(`"5" == 5`는 `ExprError::TypeMismatch`), 누락 경로는 `ExprError::MissingPath`(`exists(...)`만 불리언 반환).
- 자원 상한: 길이 ≤ `1024` bytes, 깊이 ≤ `16`, 평가 연산 ≤ `128` ops.

### 3.3 예산 초과 전이 (`REV-09`)
- `check_budget_exceeded`가 `max_tokens`, `max_steps`, `max_elapsed_ms`, `max_total_loop_iterations`, `max_parallelism` 중 하나라도 초과하면 명시적 `ApprovalGateNode` 없이 절대 `WaitingApproval`로 전이하지 않고, 즉시 종단 **`Failed`** (`error_code = "BudgetExceeded"`)로 전이한다.

---

## 4. `REV-01` 단일 Validator 실행 경로

- **단일 계약**: `gantry_domain::ValidatorPort` (`validate(&ValidatorRequest) -> DomainResult<ValidatorResult>`).
- **단일 구현**: `gantry_harness::AuthoritativeHarnessValidator` (버전 `1.0.0`, 정렬된 진단 목록 + `sha256:` `report_digest`).
- **두 호출 경로 통합**:
  1. Graph `ValidatorNode`: `PlatformApp`의 `self.validator` 호출 (`ValidationScope::GraphValidatorNode`), 결과를 `validation_reports(run_id=...)`에 영속화.
  2. Engineering Loop `Validating` 시임: `gantry_loop::LoopValidatingRunner::execute_validating_phase(app.validator_port().as_ref(), &input)` (`ValidationScope::LoopValidatingPhase`).
- 동일 입력에 대해 두 경로가 동일한 `status`, `diagnostics`, `report_digest`를 생성함을 `mission_03_runtime::rev01_graph_validator_node_and_loop_validating_phase_share_authoritative_validator`에서 증명했다.

---

## 5. 스케줄러, 병렬 실행, 재시도, 취소 및 크래시 복구

- **DB 트랜잭션 경계 (§3.6)**: 외부 Tool / Agent Provider / Validator 호출 중에는 **절대 SQLite 쓰기 트랜잭션을 점유하지 않는다**.
  1. 짧은 `BEGIN IMMEDIATE` 트랜잭션: Fencing 토큰 확인 → `graph_node_executions(Running)` + `execution_journal(NodeIntent)` 기록 → 커밋 및 연결 해제.
  2. 트랜잭션 외부 실행: `ToolExecutorPort` / `AgentProviderPort` / `ValidatorPort` 호출 (병렬 준비 노드는 `std::thread::scope`로 `budget.max_parallelism` 이하 배치 실행).
  3. 짧은 `BEGIN IMMEDIATE` 트랜잭션: Fencing 토큰 재검증 → `tool_invocations`(민감 키/토큰 마스킹) + `graph_node_executions` 갱신 + `NodeCompleted`/`NodeFailed` 저널 + SHA-256 무결성 검증 `checkpoints` 저장 + `event_stream` 기록.
- **불변 스냅샷**: 실행 생성 시 `graph_run_snapshots`에 정규화 JSON, 다이제스트, 컴파일러 버전, 핀된 Tool/Provider 목록, 입력 다이제스트, 예산을 고정하여 실행 중 디스크 파일 변경이 진행 중인 Run을 오염시키지 않는다.
- **상태 전이**: `0001_initial_schema.sql` 및 Mission 00 Diagram 7의 정규 상태 집합(`Created`, `Queued`, `Running`, `WaitingApproval`, `Cancelling`, `Interrupted`, `Recovering`, `NeedsIntervention`, `Succeeded`, `Failed`, `Cancelled`)을 보존하며 `Succeeded`가 완료 상태(`is_completed() == true`)다.
- **크래시 복구**:
  - `execution_journal(GraphRun)` 꼬리에서 미완료 `NodeIntent` 검사.
  - 미완료 `NodeIntent` 없음(`SafeToResume`) 또는 `is_idempotent == true`(`SafeToReplay`): 검증된 최신 체크포인트에서 안전 재개/재실행.
  - 미완료 `NodeIntent`가 `is_idempotent == false`: **절대 맹목적 재실행하지 않고** `Recovering → NeedsIntervention` 전이 + `RecoveryRequiredDetected` 이벤트 및 감사 기록. 운영자의 명시적 `intervention_resolution` 없이는 재개 차단.

---

## 6. Tool Registry & Agent Provider 보안 계약

- **Tool Registry**: `tool_id@version` 스코프(`global` / `project_id`) 고유성, 입·출력 `SimpleSchema` 런타임 검증, 실행 시점 최소 권한 검사(`required_permissions ⊆ granted_permissions`, 미충족 시 `TOOL_PERMISSION_DENIED` + 감사 기록), 비활성화(`Disabled`) Tool 차단, 인자/오류 민감정보 자동 Redaction(`api_key`, `secret`, `token`, `Bearer `, `sk-`, `ghp_`, `AIza`).
- **Agent Provider**: 공급자 중립 `AgentProviderPort` + 오프라인 `MockAgentProvider` 전용(상용 LLM 네트워크 호출 및 SDK 의존성 0건). `secret_ref`는 `keychain://` 또는 `env://`만 허용하며 SQLite 조회/CLI/GUI 응답 DTO(`ProviderProfileRecord`)는 `has_secret_ref`와 마스킹된 `secret_ref_masked`만 노출한다.
- **Untrusted Agent Tool Proposal 방어**: Agent 응답의 `proposed_tool_calls`는 실행 권한이 없는 제안으로 취급되며, `gantry-app`이 노드의 `allowed_tools`, Tool 활성화 상태, 실행 권한, 입·출력 스키마를 독립적으로 재검증한 뒤에만 실행한다(미허용 시 `AGENT_TOOL_PROPOSAL_DENIED`).

---

## 7. SQLite Migration v3 (`0003_mission_03_graph_tool_provider.sql`)

- `0001_initial_schema.sql` (20개 정규 테이블) 및 `0002_mission_02_harness_governance.sql` **바이트 단위 불변 보존**.
- 기존 정규 테이블(`graph_runs`, `graph_node_executions`, `checkpoints`, `tool_invocations`, `validation_reports`, `approval_requests`, `approval_decisions`, `audit_events`, `execution_locks`, `execution_journal`, `event_stream`, `idempotency_keys`) 전면 재사용.
- 추가된 4개 보조 테이블: `graph_run_snapshots`, `graph_node_execution_details`, `tool_registry`, `agent_provider_profiles`.
- 실제 Mission 02 v2 DB에서 v3 업그레이드 시 기존 프로젝트 및 Harness 인덱스가 무손실 보존됨을 통합 테스트로 검증했다.

---

## 8. 문서화된 기본 자원 상한 (`crates/gantry-graph/src/limits.rs`)

| 항목 | 하드 상한 |
|---|---|
| Graph 파일 크기 | `512 KiB` (`MAX_GRAPH_FILE_BYTES`) |
| 노드 / 엣지 수 | `128` / `512` |
| `BoundedLoopNode` 중첩 깊이 | `2` (`MAX_LOOP_NESTING_DEPTH`) |
| 단일 루프 / 누적 루프 반복 상한 | `100` / `200` |
| 표현식 길이 / 중첩 깊이 / 연산 수 | `1024 B` / `16` / `128 ops` |
| 전체 스텝 / 병렬 워커 / 재시도 | `500` / `8` / `5` |
| 노드 타임아웃 / 전체 런 타임아웃 | `300,000 ms` / `1,800,000 ms` |
| 입출력 / Tool 응답 / Provider 응답 / Checkpoint | `256 KiB` / `256 KiB` / `256 KiB` / `512 KiB` |
| 토큰 예산 상한 | `2,000,000` |

---

## 9. CLI & Desktop GUI 계약

- **CLI (`apps/cli/src/main.rs`)**: `gantry graph list|show|validate|run|runs|status|trace|cancel|resume|recovery|recover`, `gantry tool list|show|validate|enable|disable`, `gantry provider list|show|validate` (`--json` 및 결정적 종료 코드 0/1/2/3/4 지원; 기존 `platform`/`storage`/`project`/`harness`/`change`/`approval` 회귀 없음).
- **Desktop GUI (`apps/desktop/src-tauri` + `apps/desktop/ui`)**: 19개 신규 thin Tauri 명령(`poll_events` 커서 기반 재연결 캐치업 포함), `GraphStudioWorkspace.tsx`(정의 편집·정적 검증·시각 토폴로지·실행 스냅샷 확인·라이브 모니터·`WaitingApproval` 명시적 `GrantApproval`/`DenyApproval`·`NeedsIntervention` 해결·커서 이벤트 타임라인), `CatalogWorkspace.tsx`(Tool 카탈로그·스키마·활성화 토글·Provider 프로파일·마스킹된 `secret_ref` 표시). React WebView의 직접 SQLite/FS 접근 0건.

---

## 10. Addendum `M03-HARDEN-01`: Non-Idempotent Tool Retry Fail-Closed Hardening (2026-11-26)

### 10.1 식별된 감사 갭 및 근본 원인
- **컴파일러 갭(`crates/gantry-graph/src/compiler.rs`)**: 초기 Mission 03에서는 `!tool.is_idempotent && max_attempts > 1`이라도 `allow_non_idempotent_with_key = true` 및 비어 있지 않은 `idempotency_key_template`이 선언되면 컴파일을 통과시켰다.
- **런타임 갭(`crates/gantry-app/src/graph_service.rs`)**: `execute_single_node`의 재시도 허용 조건에 `allow_non_idempotent_with_key`가 포함되었으나 템플릿 렌더링·전파·`ToolExecutor` 종단간 중복 방지(deduplication)가 아직 미구현이었으므로, 일시 오류 시 비멱등 부작용이 중복 실행될 잠재 위험이 존재했다.

### 10.2 보완 설계 (보수적 Fail-Closed 정책)
- **정적 컴파일러(`crates/gantry-graph/src/compiler.rs`)**: `NodeConfig::Tool`에서 `!tool.is_idempotent && node.retry.max_attempts > 1`이면 `allow_non_idempotent_with_key` 또는 `idempotency_key_template` 존재 여부와 무관하게 무조건 `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE` 진단 오류를 반환한다(`enforce_catalog == false`인 경우에도 카탈로그에 비멱등으로 알려진 Tool 또는 `allow_non_idempotent_with_key == true && max_attempts > 1` 설정을 차단).
- **스키마 호환성(`crates/gantry-graph/src/schema.rs`)**: `RetryPolicy::allow_non_idempotent_with_key`와 `NodeConfig::Tool::idempotency_key_template` 필드는 JSON 스키마 호환성 및 향후 2단계 재개방을 위해 유지하되, 현재는 우회를 허용하지 않음을 문서화했다.
- **런타임 다층 방어(`crates/gantry-app/src/graph_service.rs`)**:
  1. `execute_single_node` 진입 시 `NodeConfig::Tool`이 `!is_idempotent && max_attempts > 1`이면 `run_node_body` 및 `ToolExecutorPort::invoke` 호출 전에 즉시 펜싱 검증 후 `graph_node_executions`(`Failed`, `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE`), `execution_journal`(`NodeFailed`), 감사 로그(`tool.retry.denied`)를 기록하고 `NodeRunResult::failed`를 반환한다(사전 컴파일·직렬화·오래된 `Queued` 런 방어).
  2. `execute_single_node` 재시도 게이트 `can_retry`에서 `|| node.retry.allow_non_idempotent_with_key`를 제거하여 오직 `is_idempotent` 노드만 재시도 가능하다.
  3. `execute_tool_call`에도 `max_attempts: u32`를 전달하고 `!tool_def.is_idempotent && max_attempts > 1`이면 `executor.invoke(&req)` 직전 `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE` + `tool.retry.denied` 감사 로그로 2차 차단한다.
- **크래시 복구 불변성**: `AfterSideEffectBeforePersist` 이후 비멱등 노드의 `NeedsIntervention` 에스컬레이션 계약은 `allow_non_idempotent_with_key` 값과 무관하게 그대로 유지된다.

### 10.3 향후 Keyed Retry 재개방 계약 (`ToolExecutor` 종단간 중복 방지 요건)
비멱등 Tool 재시도를 향후 별도 승인 Mission에서 재활성화하려면 아래 5가지 선행 조건이 모두 충족되어야 한다:
1. 컴파일 시점뿐 아니라 실행 시점에도 `idempotency_key_template`을 결정론적으로 렌더링(`run_id`/`node_id`/`logical_invocation_id` 기반 — 재시도 회차 간 불변 키, `attempt` 제외).
2. 렌더링된 키를 `ToolInvocationRequest.idempotency_key`로 항상 전달.
3. `ToolExecutorPort` 구현체(또는 영속 tool-invocation deduplication store)가 `(tool_id, tool_version, project_id, run_id, idempotency_key)` 기준 정확히 1회 실행 또는 캐시된 응답 재생을 보장.
4. 재시도 실패·크래시 후에도 동일 `idempotency_key`로 부작용이 1회만 적용됨을 증명하는 통합 테스트 확보.
5. `NeedsIntervention` 크래시 복구 또는 `idempotency_key` 기반 안전 재개 정책의 명시적 설계 승인.
