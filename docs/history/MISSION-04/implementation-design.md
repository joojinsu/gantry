# Mission 04 — 구현 설계서 (Implementation Design)

- Document ID: `EP-IMPL-M04-01`
- Mission ID: `MISSION-04` (`Engineering Loop Runtime & Mission/Task Orchestration`)
- Baseline Commit: `534c0df` (`master` / `origin/master`)
- Date: 2026-11-26
- Status: `IMPLEMENTED & VERIFIED`

---

## 1. Crate / 모듈 책임 및 비순환 의존성 DAG

기존 승인된 9개 `gantry-*` 패키지를 그대로 유지했으며(10번째 Crate 미생성, 패키지명 변경 없음, 비동기 런타임/워크플로 프레임워크/상용 LLM SDK 미도입), 역방향 의존성 없이 비순환 DAG를 보존했다(`cargo tree --workspace --depth 1` 검증 완료).

```mermaid
flowchart TB
    CLI["gantry-cli\n(Composition Root + mission/task/loop CLI)"]
    UI["apps/desktop/ui\n(React + TS: LoopWorkspace 7 Views + Cursor poll_events)"]
    Tauri["gantry-desktop (src-tauri)\n(Thin Tauri 2 Bridge -> PlatformApi)"]

    App["gantry-app\n(PlatformApi + loop_dto + loop_service Orchestrator\n+ Graph Runtime + Recovery + Event Cursor)"]

    Loop["gantry-loop\n(planning + evaluation + retry_safety\n+ REV-01 LoopValidatingRunner)"]
    Graph["gantry-graph\n(Schema v1, REV-09 Expr, 8-Stage Compiler, Pure Scheduler)"]
    Harness["gantry-harness\n(Harness Core + REV-01 AuthoritativeHarnessValidator)"]

    Storage["gantry-storage\n(SQLite WAL, Migration v1..v4, loop_repository)"]
    Adapters["gantry-adapters\n(LocalFs, BuiltinToolExecutor + scope_key, MockAgentProvider)"]
    Domain["gantry-domain\n(Typed IDs: TaskAttemptId/EvaluationId,\nMissionStatus/TaskStatus/EvaluationVerdict, ValidatorPort)"]

    UI --> Tauri
    Tauri --> App
    CLI --> App
    CLI --> Storage
    CLI --> Adapters
    Tauri --> Storage
    Tauri --> Adapters

    Storage --> App
    Storage --> Loop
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

### 계층별 소유권 경계

| Layer / Crate | Mission 04 책임 | 명시적 제외(비소유) |
|---|---|---|
| `gantry-domain` | `TaskAttemptId`(`att`), `EvaluationId`(`evl`), `EvaluationVerdict`, `MissionStatus`(12상태), `TaskStatus`(9상태) 전이 테이블 | DB SQL, 그래프 스케줄링, 툴 실행 |
| `gantry-loop` | `planning`(`build_and_validate_mission_plan`, `plan_hash` SHA-256), `retry_safety`(`assess_retry_safety` Fail-Closed 규칙), `evaluation`(`evaluate_task_attempt`), `LoopValidatingRunner`(`REV-01`) | `GraphRun` 노드 스케줄링, SQLite 트랜잭션, 락 획득 |
| `gantry-app` | `loop_dto`, `loop_service`(`PlatformApi` 오케스트레이터, 순차 Task 디스패치, `GraphRun` 연계, 미연결 orphan `GraphRun` fail-closed 차단, `ValidatorPort` 호출, 평가, `mission:{id}` 락/펜싱, pause/resume/cancel/recovery) 및 `#[cfg(feature = "test-fault-injection")]` 전용 테스트 페일포인트(`start_mission_with_fault_hook`) | 그래프 내부 노드 스케줄링 복제 금지, 비멱등 툴 재실행 금지, 프로덕션 빌드에 테스트 페일포인트 노출 금지 |
| `gantry-storage` | Additive Migration v4(`0004_mission_04_engineering_loop.sql`), `loop_repository.rs`, Optimistic Concurrency(`version`), `idx_task_attempts_single_active` 강제 | 비즈니스 전이 규칙·재시도 안전 판단 |
| `gantry-adapters` | `gantry.mock.flaky@1.0.0`의 선택적 `input["scope_key"]` 지원(Cross-GraphRun 멱등 재시도 테스트용; 기존 `run_id:key` 기본 동작 보존) | Loop 상태 변경 |
| `apps/cli`, `apps/desktop` | `PlatformApi` thin wrapper (`mission` / `task` / `loop` CLI 및 `LoopWorkspace` 7개 뷰) | 독립 비즈니스 로직·직접 SQLite 접근 |

---

## 2. State Machine & `0001_initial_schema.sql` 정합성 (§4.4)

`migrations/0001_initial_schema.sql`의 `missions.status` CHECK(12상태), `tasks.status` CHECK(9상태), `loop_evaluations.verdict` CHECK(4종)과 `gantry_domain` 열거형을 **1:1로 일치**시켰다.

### 2.1 `MissionStatus` (12 Canonical States)

| 상태 (`Rust` / `SQL`) | 의미 | 허용 전이 대상 |
|---|---|---|
| `Requested` | 생성 직후 (`plan_frozen_at = NULL`) | `Analyzing`, `Cancelled` |
| `Analyzing` | Project/Harness Snapshot 유효성 검증 | `Planning`, `Blocked`, `Paused`, `Failed`, `Cancelled` |
| `Planning` | 순차 Task 계획 검증 및 `plan_hash` 동결 | `Executing`, `Blocked`, `Paused`, `Failed`, `Cancelled` |
| `Executing` | 활성 `Task`의 `GraphRun` 디스패치/대기 | `Validating`, `Evaluating`, `Blocked`, `Paused`, `Failed`, `Cancelled` |
| `Validating` | `REV-01` 단일 `ValidatorPort` 실행 단계 | `Evaluating`, `Blocked`, `Paused`, `Failed`, `Cancelled` |
| `Evaluating` | 결정론적 판정(`Pass`/`Retryable`/`Escalation`/`Terminal`) | `Executing`, `Completed`, `Retrying`, `Blocked`, `Paused`, `Failed`, `Cancelled` |
| `Retrying` | `SafeToRetry` + 예산 충족 시 다음 Attempt 준비 | `Planning`, `Executing`, `Blocked`, `Paused`, `Failed`, `Cancelled` |
| `Blocked` | `WaitingApproval`, `NeedsIntervention`, 복구 대기 | `Planning`, `Executing`, `Paused`, `Failed`, `Cancelled` |
| `Paused` | 협력적 일시정지 (`paused_from_status` 기록) | `Analyzing`, `Planning`, `Executing`, `Validating`, `Evaluating`, `Retrying`, `Blocked`, `Cancelled` |
| `Completed` *(Terminal)* | 모든 Task `Completed` | 없음 |
| `Failed` *(Terminal)* | 재시도/예산/검증/계약 실패 | 없음 |
| `Cancelled` *(Terminal)* | 취소됨 (`GraphRun` 취소 전파 완료) | 없음 |

### 2.2 `TaskStatus` (9 Canonical States) & `EvaluationVerdict`

- `TaskStatus`: `Pending` → `Queued` → `Running` → `Validating` → `Completed | Retrying | Blocked | Failed | Cancelled`; `Blocked` → `Queued | Running | Failed | Cancelled`; `Retrying` → `Queued | Running | Blocked | Failed | Cancelled`.
- `EvaluationVerdict`: `Pass`, `RetryableFailure`, `EscalationRequired`, `TerminalFailure`.

---

## 3. Graph Runtime & `REV-01` ValidatorPort 통합

1. **책임 경계 준수**: Engineering Loop는 `Task` (`seq_no` 오름차순) 단위로만 조율하며, 각 `TaskAttempt`는 반드시 `PlatformApp::start_graph_run_impl` / `resume_graph_run_impl` / `cancel_graph_run_impl`를 통해 Graph Runtime에 위임한다. Loop가 노드를 직접 스케줄링하지 않는다.
2. **단일 활성 `TaskAttempt` (`idx_task_attempts_single_active`) 및 Orphan `GraphRun` Fail-Closed 방어 (F04-01)**:
   - 하나의 `Task`에는 동시에 `is_active = 1`인 Attempt가 최대 1개만 존재한다. 시작/재개 시 미종결 `active_attempt`가 이미 존재하면 새 Attempt·`GraphRun`을 생성하지 않고 기존 `GraphRun` 상태를 기준으로 재진입/복구한다.
   - `start_graph_run_impl` 실행 후 `insert_task_attempt` 직전 크래시로 인해 `graph_runs.task_id = ?` 행은 존재하나 `task_attempts` 행이 누락된 orphan 상태가 발생하면, `StoragePort::list_orphan_graph_runs_for_task`(SQL left anti-join: `LEFT JOIN task_attempts a ON a.run_id = r.run_id WHERE r.task_id = ?1 AND a.run_id IS NULL`)로 탐지한다.
   - `advance_mission_locked`, `inspect_mission_recovery_impl`, `recover_mission_impl`, `resume_mission_impl`, `inspect_retry_safety_impl`가 신규 실행 전 전 Task를 검사하며, orphan 발견 시 `Mission`/`Task`를 `Blocked` (`ORPHAN_GRAPH_RUN_REQUIRES_INTERVENTION`) 및 `NeedsIntervention`/`RequiresIntervention`으로 Fail-Closed 차단하고 원본 `GraphRun`과 저널·체크포인트·효과 증거를 손대지 않은 채 추가 `GraphRun`/`TaskAttempt`/외부 부작용을 금지한다.
   - `crates/gantry-app/Cargo.toml`의 `test-fault-injection` 피처는 `crates/gantry-storage/Cargo.toml`의 `[dev-dependencies]`에서만 활성화되어 `gantry-cli`·`gantry-desktop` 프로덕션 바이너리에 포함되지 않는다.
3. **`WaitingApproval` 고속 경로**: `GraphRunStatus::WaitingApproval` 시 `task_attempts.status = 'WaitingApproval'`, `is_active = 1`로 유지하고 Task/Mission을 `Blocked`로 전환하며 미완성 `LoopEvaluation` 행을 성급히 생성하지 않는다. 사용자가 `grant_approval`(`REV-02`) 후 `resume_mission`을 호출하면 동일 Attempt의 `GraphRun`을 재개한 뒤 `Blocked → Running → Validating → Evaluating`으로 단일 완성 평가를 기록한다.
4. **`REV-01` 단일 `ValidatorPort`**:
   - Loop `Validating` 단계는 `LoopValidatingRunner::execute_validating_phase(self.validator.as_ref(), ...)`를 호출해 Graph `ValidatorNode`와 동일한 `AuthoritativeHarnessValidator`를 실행한다.
   - `validation_reports`는 `0001_initial_schema.sql`의 XOR 제약(`change_id` XOR `run_id`)을 준수하여 `run_id = Some(attempt.run_id)`로 기록한다.
   - `execution_policy.skip_duplicate_same_validator = true`이고 동일 `run_id`에 같은 `validator_id`의 보고서가 이미 존재하면 중복 실행 없이 해당 보고서를 재사용한다.

---

## 4. Fail-Closed `RetrySafetyAssessment` 및 `M03-HARDEN-01` 보존

`crates/gantry-loop/src/retry_safety.rs`의 `assess_retry_safety`는 전체 Task 재시도(`start_graph_run` 재호출 전) 허용 여부를 아래 순서로 판정하며 **어느 하나라도 불안전하거나 불명확하면 `SafeToRetry`를 절대 반환하지 않는다**:

1. **중단/개입/취소된 `GraphRun`**: `Cancelled` → `NotRetryable`; `NeedsIntervention` / `Interrupted` / `Recovering` 또는 `ExecutionJournal`/`Checkpoint` 누락·손상·역전·진행 중(`incomplete_intent`) → `RequiresIntervention`; `WaitingApproval` → `NotRetryable` (`NOT_RETRYABLE_WAITING_APPROVAL`, 명시적 `GrantApproval`/`DenyApproval` 대기).
2. **비멱등 부작용 이력 (`side_effect_class != Idempotent`)**: 완료되었거나 불확실한 비멱등 노드/Tool 실행이 1건이라도 발견되면(`non_idempotent_effect_observed == true`) → `RequiresIntervention` (`INTERVENTION_NON_IDEMPOTENT_EFFECT_ALREADY_OCCURRED` 또는 `INTERVENTION_VALIDATION_FAILED_AFTER_SIDE_EFFECT`), 자동 재시도 영구 차단.
3. **Graph 컴파일·정책·예산 종단 오류**: `BudgetExceeded` (`REV-09`), `TOOL_NON_IDEMPOTENT_RETRY_UNSAFE` (`M03-HARDEN-01`), 정책/권한/승인/스키마 거부 (`policy_or_approval_denied`), 검증 실패(`validation_failed`, `NOT_RETRYABLE_VALIDATION_FAILURE`) → `NotRetryable`.
4. **명시적 `SafeToRetry` 조건**: 이전 `GraphRun`이 `Failed` 상태이면서 명시적 일시 오류 코드(`is_retryable_error_code`: `TOOL_TRANSIENT_FAILURE`, `TOOL_TIMEOUT`, `NODE_TIMEOUT`, `PROVIDER_TRANSIENT`, `PROVIDER_TIMEOUT`, `PROVIDER_RATE_LIMITED`, `TRANSIENT_FAILURE`, `PRE_SIDE_EFFECT_TRANSIENT`)에 해당하고, `evidence_complete == true`이며 `validation_failed == false` 및 비멱등 효과·미완결 비멱등 intent가 **0건**일 때만 `SafeToRetry` 반환. `GraphRun::Succeeded` 이후 Loop `Validating` 실패(`validation_failed`)는 `SafeToRetry`로 간주하지 않고 비멱등 효과 여부에 따라 `RequiresIntervention` 또는 `NotRetryable` (`NOT_RETRYABLE_VALIDATION_FAILURE`)로 처리한다.
5. **명시적 `request_task_retry` 2차 방어**: `RequestTaskRetryInput` (`task_id`, `rationale`)은 오직 `RetrySafetyDecision::SafeToRetry`와 남은 Task/Mission 예산이 모두 충족될 때만 재시도를 스케줄링하며, `RequiresIntervention` / `NotRetryable` 포함 비안전 판정은 예외·수동 우회 플래그 없이 무조건 `RETRY_NOT_SAFE_OR_BUDGET_EXHAUSTED`로 거부하고 `RetryDenied` 이벤트 및 `loop.retry.denied` 감사를 기록한다. `Paused` 상태 Mission에서의 유효한 안전 재시도는 F04-03에 따라 `Paused → Retrying → Executing`으로 재개된다.

---

## 5. 락 순서, 펜싱, 트랜잭션, 복구 및 Idempotency

- **락 순서 (Deadlock Prevention)**: Loop 오케스트레이터는 항상 `mission:{mission_id}` (`MissionLockGuard`)를 외부에서 선획득·유지(`fencing_token` 증가, `DROP` 시 해제)하며 `start_graph_run`은 내부에서 `run:{run_id}`를 획득한다. Graph Runtime은 `mission:*` 락을 절대 획득하지 않는다.
- **짧은 DB 쓰기 트랜잭션**: 모든 SQLite 쓰기 트랜잭션(`in_immediate_transaction`)은 상태/패치 영속화에만 사용되며, `start_graph_run`, `ValidatorPort::validate`, Provider/Tool 실행 중에는 DB 쓰기 락을 점유하지 않는다.
- **Idempotency & Concurrency**: `create_mission`, `create_task`, `start_mission`, `advance_mission`, `pause_mission`, `resume_mission`, `cancel_mission`, `request_task_retry`, `recover_mission` 모두 `idempotency_keys`(24h TTL, 정규 JSON 요청 본문 SHA-256 해시 일치 검증)를 지원한다. 특히 `create_mission`과 `create_task`는 생성 시 `mission_id`/`task_id`와 타임스탬프를 해시에서 제외하고 클라이언트 입력 필드(`graph_inputs`/`validation_payload` 키 정규화 포함)만 해싱하며, `insert_mission_impl` / `insert_task_impl`의 SQLite `IMMEDIATE` 트랜잭션 안에서 엔티티 삽입과 `idempotency_keys` 완료 기록을 원자적으로 커밋한다. `mission_runtime_state.version` / `task_runtime_bindings.version`으로 Optimistic Concurrency를 강제한다.
- **Snapshot Immutability**: `create_mission` 시 `snapshot_id`가 고정되며 시작 후 Workspace Harness 파일 변경이나 신규 스캔으로 기존 Mission의 Snapshot/Plan이 오염되지 않는다(`plan_hash` 동결 이후 `reorder_tasks` 거부).

---

## 6. Additive Migration v4, CLI & Desktop GUI

- **`migrations/0004_mission_04_engineering_loop.sql`**:
  1. `mission_runtime_state`: `plan_origin`, `plan_hash`, `plan_frozen_at`, `retries_used`, `default_validator_id`, `execution_policy_json`, `active_task_id`, `pause_requested`, `paused_from_status`, `blocked_reason`, `last_error_code`, `last_error_message`, `fencing_token`, `started_at`, `completed_at`.
  2. `task_runtime_bindings`: `max_attempts`, `graph_path`, `graph_id`, `graph_version`, `graph_definition_digest`, `graph_inputs_json`, `granted_permissions_json`, `validator_id`, `validation_payload_json`, `latest_run_id`, `latest_evaluation_id`, `latest_validation_report_id`, `blocked_reason`, `last_error_code`, `last_error_message`, `version`.
  3. `task_attempts`: `attempt_id`, `mission_id`, `task_id`, `attempt_no`, `run_id (UNIQUE ON DELETE RESTRICT)`, `status`, `is_active`, partial unique index `idx_task_attempts_single_active ON task_attempts(task_id) WHERE is_active = 1`, 검증/평가/RetrySafety 메타데이터.
  4. `loop_evaluation_details`: `evaluation_id (PK -> loop_evaluations)`, `run_id`, `attempt_id`, `validation_report_id`, `validation_status`, `validation_digest`, `retry_safety_decision`, `retry_allowed`, `retry_reason`, `reason_code`, `stage`, `next_mission_status`, `next_task_status`.
- **CLI (`apps/cli`)**: 전역 `--idempotency-key`, `mission {create,list,show,history,validate,start,pause,resume,cancel,status,recovery,recover}`, `task {create,list,show,update,reorder,bind-graph,attempts,retry}`, `loop {status,advance,evaluations,retry-safety}`.
- **Desktop GUI (`apps/desktop`)**: `src-tauri/src/lib.rs`에 Mission 04 thin Tauri 커맨드 **23종**(`create_mission`, `list_missions`, `get_mission`, `update_mission`, `validate_mission_plan`, `start_mission`, `advance_mission`, `pause_mission`, `resume_mission`, `cancel_mission`, `inspect_mission_recovery`, `recover_mission`, `create_task`, `list_tasks`, `get_task`, `update_task`, `reorder_tasks`, `bind_task_graph`, `list_task_attempts`, `request_task_retry`, `get_loop_status`, `list_loop_evaluations`, `inspect_retry_safety`) 등록 + `apps/desktop/ui/src/LoopWorkspace.tsx` 7개 뷰(Mission List/Create, Mission Detail/Plan Freeze/Task Controls, Ordered Task Sequence/Reorder, Active/Historical TaskAttempt Timeline, Validation & Evaluation Evidence, Retry Safety Badge/Blocked Action, Cursor `poll_events` Live Timeline). *(수동 Desktop GUI 창 시각 검증: 헤드리스 환경에서 `NOT PERFORMED`)*
- **이월 항목 (Mission 05+)**: `REV-05` (Local Engine Process & IPC Daemon), `REV-10 Part 2` (Live LLM Provider Adapters, Keychain Secret Store), Keyed Non-Idempotent Tool Retry (`M03-HARDEN-01` 이월 계약).
