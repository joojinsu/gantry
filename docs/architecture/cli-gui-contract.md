# Engineering Platform — CLI & Desktop GUI Shared Application Contract

- Document ID: EP-ARCH-003
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0002`, `ADR-0003`, `ADR-0004`

---

## 1. 인터페이스 역할 분리

CLI와 Desktop GUI는 서로 다른 사용자 워크플로에 최적화하되, **동일한 Rust Application 계약(`gantry-app::PlatformApi`)** 을 소비하는 동등한 클라이언트다.

| 인터페이스 | 주요 역할 | 금지되는 책임 |
|---|---|---|
| **Rust CLI (`gantry-cli`)** | 스크립팅·자동화·CI 친화적 명령 실행, JSON/Table 출력, 터미널 라이브 스트리밍, 비대화형 승인 토큰 전달, 로컬 Engine Daemon 실행(`engine serve`) | SQLite 직접 쿼리, Harness 파일 직접 수정/적용, 정책/검증 우회 |
| **Desktop GUI (`gantry-desktop`)** | 프로젝트/Harness 시각적 탐색·직접 편집·AI 자연어 변경 요청·Diff/영향 분석 검토, 시각적 Graph Editor, Loop 실시간 모니터, Approval Center, Audit/Recovery 콘솔 | React/TypeScript 내 정책·검증·상태 전이 판정, WebView에서 직접 파일시스템·프로세스·DB 접근 |

---

## 2. 공통 Application API 모델 (Command / Query / Event)

`gantry-app`은 CQRS 스타일의 명확한 3분류 계약을 제공한다. 모든 요청/응답 DTO는 Rust 타입으로 정의되며 JSON 직렬화(Serde)를 통해 Local IPC 및 Tauri IPC에서 동일하게 사용된다.

### 2.1 공통 메타데이터 봉투 (Request Envelope)

```text
RequestContext {
  correlation_id: Uuid,
  idempotency_key: Option<String>,     // 쓰기/실행 Command 재전송 안전성 보장
  actor: ActorRef,                     // CliUser | GuiUser | SystemRecovery | Agent(run_id)
  client_id: String,                   // 클라이언트 인스턴스 식별자
  expected_version: Option<u64>,       // 낙관적 동시성 제어(OCC)용
}
```

### 2.2 Command 계약 (상태 변경 및 실행)

| 도메인 | 주요 Command | 특징 |
|---|---|---|
| **Project** | `RegisterProject`, `UpdateProjectBinding`, `ArchiveProject`, `ReindexProjectHarness` | 파일시스템 경로 유효성·어댑터 호환성 검증 |
| **Harness** | `CreateHarnessArtifact`, `ProposeDirectHarnessEdit`, `RequestAiHarnessChange`, `ValidateChangeRequest`, `ApproveChangeRequest`, `RejectChangeRequest`, `ApplyChangeRequest` | 직접 편집과 AI 변경 모두 변경 요청/검증/원자적 적용 경로를 경유(세부 통제는 `ADR-0004`) |
| **Loop** | `CreateMission`, `StartMission`, `PauseMission`, `ResumeMission`, `CancelMission`, `RetryMissionStep` | 비동기 장기 실행, `run_id` 즉시 반환 + 이벤트 스트림 추적 |
| **Graph** | `SaveGraphDefinition`, `ValidateGraphDefinition`, `StartGraphRun`, `CancelGraphRun`, `ResumeGraphRun` | CLI와 GUI Graph Editor가 동일한 `GraphDefinition` DTO 및 검증기 사용 |
| **Governance & Recovery** | `GrantApproval`, `DenyApproval`, `InspectStaleExecutions`, `RecoverRun`, `ReleaseExpiredLock`, `CreateDbBackup` | 감사 로그 필수 기록, 해시 바인딩 검증 |

### 2.3 Query 계약 (부작용 없는 읽기)

| 도메인 | 주요 Query |
|---|---|
| **Project / Harness** | `ListProjects`, `GetProjectDetail`, `GetHarnessTree`, `ReadHarnessArtifact`, `CheckHarnessCompatibility`, `ListChangeRequests`, `GetChangeRequestDiff` |
| **Loop / Graph** | `ListMissions`, `GetMissionDetail`, `ListGraphDefinitions`, `GetGraphDefinition`, `GetGraphRunTrace`, `ListCheckpoints` |
| **Governance / Ops** | `ListPendingApprovals`, `GetApprovalDetail`, `QueryAuditEvents`, `ListActiveLocks`, `GetEngineHealth` |

### 2.4 Event & Subscription 계약 (실시간 동기화)

모든 상태 변화는 단조 증가하는 `event_seq: i64`(SQLite 영속 시퀀스 기준)를 가진 도메인 이벤트로 발행된다.

- **Subscription 필터**: `SubscriptionFilter { project_id?, mission_id?, run_id?, categories: [Harness | Loop | Graph | Approval | Lock | System], after_seq: i64 }`
- **대표 이벤트**:
  - `HarnessIndexUpdated`, `ChangeRequestPlanned`, `ChangeRequestValidated`, `ChangeRequestApplied`
  - `MissionStateChanged`, `TaskStateChanged`
  - `GraphRunStarted`, `GraphNodeStateChanged`, `AgentOutputChunk`, `ToolExecutionLogged`, `CheckpointSaved`, `GraphRunFinished`
  - `ApprovalRequested`, `ApprovalResolved`
  - `ExecutionLockChanged`, `RecoveryRequiredDetected`

### 2.5 표준 오류 계약 (`AppError`)

CLI 종료 코드와 GUI 토스트/배너가 일관되게 동작하도록 오류를 구조화한다.

- `ValidationFailed { violations[] }`
- `PolicyViolation { rule_id, path_or_tool, reason }`
- `ApprovalRequired { approval_id, scope_hash }`
- `StaleHashConflict { expected_hash, actual_hash }` (편집/승인 이후 파일 변경 감지)
- `LockConflict { resource_key, holder_info, expires_at }`
- `NotFound`, `Cancelled`, `Timeout`, `StorageError`, `ExternalProviderError`, `InternalInvariantViolation`

---

## 3. Diagram 4 — CLI / GUI Application Flow

```mermaid
sequenceDiagram
    actor User
    participant Client as CLI (gantry-cli) or GUI (React + Tauri)
    participant Api as PlatformApi (In-Process / Local IPC)
    participant App as gantry-app UseCase & Governance
    participant Engine as gantry-harness / gantry-loop / gantry-graph
    participant Store as gantry-storage (SQLite WAL)
    participant Bus as Event Hub (Sequenced)

    User->>Client: Action (e.g. RequestAiHarnessChange / StartMission)
    Client->>Api: Command + RequestContext (correlation_id, idempotency_key)
    Api->>App: Dispatch Command
    App->>Store: Check Idempotency & Acquire Execution Lock
    App->>Engine: Plan / Validate / Execute
    Engine-->>App: Plan/Diff or Async Run Handle
    App->>Store: Persist State + Journal + Event(seq=N) + Audit
    App->>Bus: Publish Event(seq=N)
    App-->>Api: CommandResult (IDs, Status, current_seq=N)
    Api-->>Client: Structured DTO Response

    par Live Event Subscription (CLI & GUI concurrently)
        Bus-->>Client: Stream Events (seq > last_seen_seq)
        Client-->>User: Update Live UI / Terminal Progress
    end
```

---

## 4. 장기 실행, 취소, 구독 및 재연결 (Long-Running & Reconnect)

### 4.1 비동기 실행 핸들 패턴
- `StartMission`, `StartGraphRun`, `RequestAiHarnessChange`(LLM 계획 생성 포함) 같은 장기 작업은 동기 블로킹으로 완료를 기다리지 않고, 영속 레코드 생성 직후 `operation_id` / `run_id`와 현재 `event_seq`를 반환한다.
- CLI는 기본적으로 해당 `run_id`의 이벤트 스트림에 자동 구독해 진행률을 표시하며, `--detach` 옵션 시 즉시 반환한다.

### 4.2 협력적 취소 (Cooperative Cancellation)
1. CLI(`Ctrl+C` 또는 `run cancel <id>`) 또는 GUI(`Cancel` 버튼)가 `CancelGraphRun` / `CancelMission` Command를 호출한다.
2. `gantry-app`은 SQLite의 해당 Run 상태를 `Cancelling`으로 영속화하고 메모리 내 `CancellationToken`을 트리거한다.
3. 실행 중인 Agent 스트림 및 Tool 서브프로세스는 취소 신호를 받아 안전하게 중단되며(Timeout 내 미종료 시 강제 프로세스 트리 종료), 마지막 일관된 Checkpoint와 `Cancelled` 최종 상태를 Journal에 기록한다.

### 4.3 커서 기반 재연결 (Cursor-Based Catch-up)
- 클라이언트는 마지막으로 처리한 `last_seen_seq`를 보관한다.
- GUI 창을 닫았다가 다시 열거나, Local Engine 연결이 끊겼다가 재연결되면 클라이언트는 `Subscribe(after_seq = last_seen_seq)`를 호출한다.
- 서버(`gantry-app`)는 먼저 SQLite 이벤트/저널 테이블에서 `seq > last_seen_seq`의 누락 이벤트를 순서대로 재생(Catch-up)한 뒤, 실시간 Broadcast 스트림으로 이음매 없이 전환한다. (누락 구간이 보존 윈도우를 초과한 경우 `SnapshotResyncRequired` 이벤트를 내려 클라이언트가 Query로 최신 스냅샷을 재조회하게 한다.)

---

## 5. CLI와 GUI의 동시 실행 및 상태 동기화

### 5.1 권장 시나리오: Local Engine Process 공유
- GUI 실행 중 사용자가 별도 터미널에서 CLI를 호출하면, CLI는 로컬 Engine 소켓(존재 및 헬스체크 통과 시)에 자동 연결한다.
- 두 클라이언트는 동일한 `gantry-app` 인스턴스와 Event Hub를 공유하므로, CLI에서 승인하거나 실행한 Mission 상태가 GUI 화면에 밀리초 단위로 반영된다.

### 5.2 폴백 시나리오: Embedded 모드 동시 접근
- Local Engine Process가 기동되지 않은 상태(예: 초기 개발 단계 또는 오프라인 단독 실행)에서 CLI와 GUI가 동시에 SQLite DB를 열 수 있다.
- 이 경우 다음 3중 안전장치로 정합성을 보장한다.
  1. **SQLite WAL + `busy_timeout`**: 읽기 동시성 확보 및 짧은 쓰기 경합 대기.
  2. **Execution Lock (Lease)**: 동일 프로젝트/Harness/Run에 대한 동시 변이 작업 차단(`LockConflict` 반환).
  3. **버전/시퀀스 감지**: GUI는 유휴 시 저빈도 `GetLatestEventSeq` 체크 또는 파일 변경 감시로 외부 CLI 변경을 감지해 상태를 갱신한다.

---

## 6. GUI 자연어 Harness 변경 요청의 계약 흐름

GUI에서 사용자가 자연어로 Harness 수정을 요청할 때 호출되는 표준 API 시퀀스는 다음과 같다(CLI의 `harness propose "..."` 명령과 완전히 동일한 계약).

1. `RequestAiHarnessChange(project_id, prompt, target_scope)` → Change Request 생성(`Drafting` → `Planned`), 변경 계획(`ChangePlan`)과 영향 분석(`ImpactReport`) 생성.
2. `GetChangeRequestDiff(change_request_id)` → 파일별 Unified Diff, 변경 전 SHA-256 해시, 보호 경로 포함 여부 조회.
3. `ValidateChangeRequest(change_request_id)` → Schema/SemVer/Policy/Conflict/Dry-run Validator 실행, 결과(`ValidationReport`) 영속화.
4. `ApproveChangeRequest(change_request_id, approved_plan_hash, rationale)` → 사용자가 Plan·Diff·Validation 결과를 검토한 뒤 해시 바인딩 승인 기록 생성.
5. `ApplyChangeRequest(change_request_id)` → 승인 해시 및 대상 파일의 현재 해시 재검증 후 원자적 파일 적용, SQLite Harness 인덱스 갱신 및 Audit 기록.

---

## 7. Tauri 2 브리지 설계 제약

- `apps/gantry-desktop/src-tauri`는 오직 **Tauri Command 등록, 입력 DTO 역직렬화, `PlatformApi` 호출, 도메인 Event → Tauri Event 포워딩**만 수행한다.
- Tauri 플러그인을 통한 프론트엔드 직접 파일시스템 쓰기(`fs` plugin)나 쉘 실행(`shell` plugin)은 비활성화한다. 모든 파일·실행 작업은 반드시 `gantry-app`의 정책·승인 게이트를 통과해야 한다.
