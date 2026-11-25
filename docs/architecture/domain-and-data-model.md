# Engineering Platform — Domain & Data Model

- Document ID: EP-ARCH-004
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0001`, `ADR-0005`, `ADR-0006`

---

## 1. 데이터 분류 및 Source of Truth 원칙

플랫폼의 데이터는 **구성 데이터(Configuration Data)** 와 **런타임·운영 데이터(Runtime & Operational Data)** 로 엄격히 분리한다. 동일 데이터에 대해 파일시스템과 SQLite가 동시에 원본(Source of Truth) 역할을 갖는 **이중 소유권(Dual Ownership)** 을 금지한다(`ADR-0005`).

| 데이터 범주 | 대표 항목 | Source of Truth | 보조 저장소 역할 | 변경 방식 |
|---|---|---|---|---|
| **구성 데이터 (Configuration)** | Harness Manifest, Skill, Policy, Validator Spec, Reference Docs, Adapter Config, Graph Definition 템플릿 | **Local Filesystem + Git** | SQLite는 검색·호환성 검사용 **파생 인덱스/해시 캐시**만 저장(재구축 가능) | 직접 편집 또는 Change Request 승인 후 원자적 파일 적용 + Git 커밋 |
| **런타임 상태 (Runtime State)** | 등록된 Project 메타포인터, Mission, Task, Graph Run, Node Execution, Checkpoint | **SQLite** | 없음 (필요 시 Export/Report로 파일 내보내기) | `gantry-app` 트랜잭션 |
| **거버넌스·감사 (Governance & Audit)** | Harness Change Request 워크플로 상태, Approval 불변 기록, Execution Lock, Execution Journal, Audit Events | **SQLite** | 아카이브/백업 스냅샷 | Append-Only / 트랜잭션 |
| **비밀 정보 (Secrets)** | LLM API Key, Git/외부 토큰 | **OS Keychain / 환경변수** | SQLite 및 Git에는 **참조 키 이름(`secret_ref`)만** 저장 | OS 자격증명 관리 |

---

## 2. Engineering Loop 도메인 모델

Engineering Loop는 사용자 요청을 목표 달성까지 관리하는 상위 상태 기계다.

### 2.1 핵심 엔티티
- **Mission**: 최상위 엔지니어링 작업 단위(`mission_id`, `project_id`, `harness_snapshot_hash`, `goal`, `status`, `retry_budget`, `created_by`).
- **Task**: Mission을 구성하는 논리적 작업 단위(`task_id`, `mission_id`, `sequence`, `title`, `acceptance_criteria`, `assigned_graph_ref`, `status`, `attempt_count`).
- **EvaluationResult**: Validation 출력을 바탕으로 목표 달성(`Pass`), 수정 재시도(`RetryableFailure`), 승인/개입 필요(`EscalationRequired`), 회복 불가 실패(`TerminalFailure`)를 판정하는 기록.

### 2.2 Diagram 6 — Engineering Loop Lifecycle

```mermaid
stateDiagram-v2
    [*] --> Requested: CreateMission
    Requested --> Analyzing: StartMission (Pin Harness Snapshot)
    Analyzing --> Planning: Context & Constraints Resolved
    Planning --> Executing: Tasks & Graph Plan Approved/Ready
    Executing --> Validating: Graph Run Completed
    Validating --> Evaluating: Validators & Checks Finished

    Evaluating --> Completed: Acceptance Criteria Met
    Evaluating --> Retrying: Retryable Failure & Budget Remaining
    Evaluating --> Blocked: Policy/Approval/Missing Input Required
    Evaluating --> Failed: Terminal Failure or Retry Budget Exhausted

    Retrying --> Planning: Re-plan with Failure Feedback
    Retrying --> Executing: Retry Same Plan from Checkpoint

    Blocked --> Planning: User Input / Approval Provided
    Blocked --> Cancelled: User Cancels Mission

    Analyzing --> Paused: PauseMission
    Planning --> Paused: PauseMission
    Executing --> Paused: PauseMission (Checkpoint Saved)
    Paused --> Executing: ResumeMission

    Analyzing --> Cancelled: CancelMission
    Planning --> Cancelled: CancelMission
    Executing --> Cancelled: CancelMission
    Validating --> Cancelled: CancelMission

    Completed --> [*]
    Failed --> [*]
    Cancelled --> [*]
```

### 2.3 재시도, 타임아웃, 취소, 체크포인트, 재개
- **재시도(Retry)**: `retry_budget`(최대 반복 횟수)와 `backoff/replan` 정책을 Mission/Task 레벨에서 통제하여 무한 루프를 방지한다.
- **체크포인트 & 재개(Checkpoint & Resume)**: Phase 전환 및 Graph 실행 경계마다 SQLite에 `Checkpoint`를 기록한다. 일시정지(`Paused`) 또는 장애 복구 후에는 마지막 성공 Phase/Node부터 재개한다.
- **Graph Runtime과의 분리**: `Executing` 및 `Validating` 상태 내부의 구체적 노드 실행·병렬화·도구 호출은 `gantry-graph`가 수행하고, `gantry-loop`는 오직 결과 평가와 Mission/Task 상태 전이만 책임진다.

---

## 3. Graph Runtime 도메인 모델

Graph Runtime은 **구조화 제어 흐름 그래프(Structured Typed Control-Flow Graph)** 를 채택한다(`ADR-0006`). 순수 DAG의 한계(검증 실패 시 국소 수정 반복)를 해결하되, 무제한 순환 그래프의 비결정성을 피하기 위해 반복을 **명시적 Bounded Loop 구조**로 제한한다.

### 3.1 핵심 개념
- **GraphDefinition**: 버전 관리되는 선언적 그래프 명세(`graph_id`, `version`, `schema_version`, `input_schema`, `output_schema`, `nodes[]`, `edges[]`, `guards`). Run 시작 시 불변 스냅샷으로 고정된다.
- **Node Types**:
  - `AgentNode`: LLM/Agent Provider 호출(프롬프트 템플릿, 구조화 출력 스키마, 허용 도구 목록).
  - `ToolNode`: 결정론적 Tool 실행(명령/인자 스키마, 권한 등급, Timeout).
  - `ValidatorNode`: Harness Validator 호출 및 통과/실패 구조화 출력.
  - `ApprovalGateNode`: 인간 승인 대기 지점(승인 전 `WaitingApproval` 상태로 체크포인트 저장 및 리소스 해제).
  - `DecisionNode`: 조건 표현식 평가 기반 분기.
  - `ParallelJoinNode`: 병렬 브랜치 합류(`AllSuccess`, `FailFast`, `Quorum`).
  - `BoundedLoopNode`: 내부 서브그래프를 `max_iterations`, `exit_condition`, `loop_timeout` 하에 반복 실행.
- **Edge**: `Sequential`, `Conditional(predicate)`, `ParallelBranch`, `ErrorFallback`.
- **Error Propagation**: 노드 실패 시 `NodeRetryPolicy` → `ErrorFallback` 엣지 → 부모 `BoundedLoopNode` 또는 `GraphRun` 실패 전파 순으로 처리하며, `PolicyViolation`과 `Cancelled`는 자동 재시도 대상에서 제외한다.

### 3.2 Diagram 7 — Graph Execution Lifecycle

```mermaid
stateDiagram-v2
    [*] --> Created: StartGraphRun (Snapshot GraphDefinition)
    Created --> Queued: Static Schema & Policy Pre-Check Passed
    Queued --> Running: Acquire Execution Lock

    state Running {
        [*] --> Scheduling
        Scheduling --> NodeExecuting: Dispatch Ready Nodes (Seq/Cond/Parallel)
        NodeExecuting --> Checkpointing: Node Completed / Failed
        Checkpointing --> Scheduling: Next Ready Nodes Exist
        Checkpointing --> [*]: Terminal Condition Reached
    }

    Running --> WaitingApproval: ApprovalGateNode Reached (Release Active Worker)
    WaitingApproval --> Running: Approval Granted (Re-acquire Lock)
    WaitingApproval --> Cancelled: Approval Denied or Expired

    Running --> Cancelling: CancelGraphRun / Timeout
    Cancelling --> Cancelled: Subprocesses Terminated & Journal Flushed

    Running --> Interrupted: Process Crash / Lease Lost
    Interrupted --> Recovering: Recovery Coordinator Invoked
    Recovering --> Running: Resume from Last Valid Checkpoint
    Recovering --> Failed: Unrecoverable Invariant / Compensation Done

    Running --> Succeeded: Output Schema Validated
    Running --> Failed: Unhandled Error / Guard Exceeded

    Succeeded --> [*]
    Failed --> [*]
    Cancelled --> [*]
```

---

## 4. SQLite 도메인 스키마 설계

본 섹션은 논리 스키마 영역과 핵심 엔티티·관계를 정의한다. 실제 DDL 및 Migration 스크립트는 구현 Mission에서 작성한다.

### 4.1 6개 논리 스키마 영역

1. **Registry & Harness Index**: `projects`, `harness_snapshots`, `harness_artifact_index` (파일시스템 SoT의 해시·메타데이터 파생 인덱스)
2. **Harness Change Governance**: `harness_change_requests`, `change_request_items`, `validation_reports`
3. **Engineering Loop**: `missions`, `tasks`, `loop_evaluations`
4. **Graph Runtime & Trace**: `graph_runs`, `graph_node_executions`, `checkpoints`, `tool_invocations`
5. **Governance & Approvals**: `approval_requests`, `approval_decisions`, `audit_events`
6. **Reliability & Concurrency**: `execution_locks`, `execution_journal`, `event_stream`, `idempotency_keys`

### 4.2 Diagram 9 — SQLite Domain Relationship

```mermaid
erDiagram
    PROJECTS ||--o{ HARNESS_SNAPSHOTS : "pins"
    PROJECTS ||--o{ HARNESS_CHANGE_REQUESTS : "proposes"
    PROJECTS ||--o{ MISSIONS : "owns"
    PROJECTS ||--o{ EXECUTION_LOCKS : "guards"

    HARNESS_CHANGE_REQUESTS ||--o{ CHANGE_REQUEST_ITEMS : "contains"
    HARNESS_CHANGE_REQUESTS ||--o{ VALIDATION_REPORTS : "validated_by"
    HARNESS_CHANGE_REQUESTS ||--o| APPROVAL_REQUESTS : "requires"

    MISSIONS ||--o{ TASKS : "decomposes_into"
    MISSIONS }o--|| HARNESS_SNAPSHOTS : "uses"
    TASKS ||--o{ GRAPH_RUNS : "executes_via"

    GRAPH_RUNS ||--o{ GRAPH_NODE_EXECUTIONS : "runs"
    GRAPH_RUNS ||--o{ CHECKPOINTS : "saves"
    GRAPH_RUNS ||--o{ EXECUTION_JOURNAL : "appends"
    GRAPH_RUNS ||--o{ APPROVAL_REQUESTS : "pauses_for"

    APPROVAL_REQUESTS ||--o{ APPROVAL_DECISIONS : "recorded_by"

    PROJECTS {
        text project_id PK
        text name
        text root_path UK
        text adapter_profile
        text status
        text created_at
    }
    HARNESS_SNAPSHOTS {
        text snapshot_id PK
        text project_id FK
        text manifest_version
        text content_digest
        text created_at
    }
    HARNESS_CHANGE_REQUESTS {
        text change_id PK
        text project_id FK
        text origin_type
        text status
        text plan_hash
        text created_at
    }
    MISSIONS {
        text mission_id PK
        text project_id FK
        text snapshot_id FK
        text status
        integer retry_budget
        integer version
    }
    TASKS {
        text task_id PK
        text mission_id FK
        integer seq_no
        text status
        integer attempt_count
    }
    GRAPH_RUNS {
        text run_id PK
        text task_id FK
        text graph_id
        text graph_version
        text status
        integer current_seq
    }
    GRAPH_NODE_EXECUTIONS {
        text node_exec_id PK
        text run_id FK
        text node_id
        integer attempt
        text status
        text output_digest
    }
    CHECKPOINTS {
        text checkpoint_id PK
        text run_id FK
        integer journal_seq
        text state_json
        text state_digest
    }
    EXECUTION_LOCKS {
        text resource_key PK
        text owner_id
        integer fencing_token
        text heartbeat_at
        text expires_at
    }
    EXECUTION_JOURNAL {
        integer journal_seq PK
        text run_id FK
        text entry_type
        text payload_json
        text prev_hash
    }
    APPROVAL_REQUESTS {
        text approval_id PK
        text subject_type
        text subject_id
        text bound_hash
        text status
        text expires_at
    }
    APPROVAL_DECISIONS {
        text decision_id PK
        text approval_id FK
        text decision
        text actor
        text rationale
        text decided_at
    }
    AUDIT_EVENTS {
        integer audit_seq PK
        text correlation_id
        text actor
        text action
        text target_ref
        text outcome
        text created_at
    }
```

---

## 5. SQLite 운영·무결성·보존 전략

| 항목 | 설계 기준 |
|---|---|
| **연결 Pragma (필수)** | `PRAGMA journal_mode = WAL;`, `PRAGMA foreign_keys = ON;`, `PRAGMA synchronous = NORMAL;` (고위험 승인/저널 커밋 구간은 필요 시 `FULL` 옵션 검토), `PRAGMA busy_timeout = 5000;` |
| **Migration** | 단조 증가 버전 번호 기반 순방향 SQL Migration(`schema_migrations`), 실행 전 자동 스냅샷 백업, 앱 기동 시 스키마 버전 불일치 감지 및 안전 중단 |
| **트랜잭션 경계** | 모든 쓰기 트랜잭션은 `BEGIN IMMEDIATE`로 시작하여 쓰기 락 업그레이드 데드락을 방지. 외부 LLM/Tool 호출은 절대 SQLite 트랜잭션 내부에서 수행하지 않음 |
| **동시 접근** | Local Engine Process 모드에서는 단일 Writer 풀 + 다중 Reader 연결; Embedded 폴백에서는 WAL + `BEGIN IMMEDIATE` + `execution_locks` 임대 테이블로 비즈니스 레벨 상호 배제 |
| **Backup & Restore** | SQLite Online Backup API 또는 `VACUUM INTO`를 사용해 WAL 일관성을 유지한 핫 백업 생성. 복원 시 `PRAGMA integrity_check` 및 스키마 버전 검증 후 교체 |
| **무결성 검사** | 기동 시 `PRAGMA quick_check` 수행, 주기적/명시적 명령으로 `PRAGMA integrity_check` 및 Journal 해시 체인 검증 제공 |
| **Retention & Compaction** | `audit_events`와 `approval_decisions`는 기본 무기한 보존(삭제 금지, 아카이브만 허용). 대용량 `event_stream`, 오래된 `checkpoints`, `tool_invocations` 출력은 보존 정책(예: 완료 후 30일 또는 최근 N회 실행)에 따라 압축/정리하고 주기적으로 `PRAGMA wal_checkpoint(TRUNCATE)` 수행 |
