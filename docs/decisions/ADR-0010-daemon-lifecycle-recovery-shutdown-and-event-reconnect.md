# ADR-0010 — Daemon Lifecycle, Crash Recovery, Graceful Shutdown, and Event Reconnect

- Status: ACCEPTED
- Date: 2026-11-26
- Approved Date: 2026-11-26 (per `docs/missions/MISSION-05/phase-a-approval.md`, `OQ-M05-02`, `OQ-M05-03`, §§2–3)
- Decision Owner: User
- Related Missions: MISSION-05
- Supersedes: None
- Superseded By: None

> **구현 경계 참고:** 본 ADR의 승인은 Phase A 아키텍처/의사결정 확정만을 의미하며, 실제 `gantry-daemon` 수명주기/복구/Event Hub 구현은 별도의 Phase B 명세 및 실행 승인 이후에 착수한다.

## Context

[ADR-0007](ADR-0007-local-engine-process-and-singleton-ownership.md)~[ADR-0009](ADR-0009-sqlite-runtime-ownership-and-client-boundary.md)에 따라 `gantry-daemon`(`apps/daemon`)이 SQLite와 런타임 실행의 유일한 소유자가 되면, 데몬 프로세스 자신의 기동·크래시 복구·종료·유휴 자동 종료·재접속 계약이 플랫폼 전체의 안정성을 결정한다. 특히 다음 시나리오들이 명확하게 구분되고 결정론적으로 동작해야 한다.

1. CLI 또는 Tauri 창이 닫힐 때의 연결 종료 vs 사용자가 명시적으로 요청하는 작업 취소 또는 데몬 종료.
2. 활성 Mission/GraphRun이 진행 중일 때의 정상 종료(Graceful Shutdown) 정책 — 30초 드레인 한계 초과·락 불확실 시 종료 중단 및 강제 종료(`--force-stop`) 배제 (`OQ-M05-02`).
3. 자동 기동(Auto-spawn) 데몬의 15분 유휴 자동 종료 조건과 영속 정지 상태(`WaitingApproval`, `Paused`) 처리 (`OQ-M05-03`).
4. 데몬 강제 종료(`kill`/`taskkill /F`), OS 로그아웃, 시스템 재부팅 이후 다음 기동 시 Stale Lock·미완료 Harness Apply·고아 GraphRun(`F04-01`/`RS-03`)·중단된 비멱등 Tool(`M03-HARDEN-01`)의 Fail-Closed 분류.
5. 영속 `event_seq` 원본과 Bounded Push Hub의 관계, 배압, 순번 갭/오버플로우 시 스냅샷 재동기화.

## Decision Drivers

- 클라이언트 연결 해제는 **절대** 작업 취소나 데몬 강제 종료로 이어져서는 안 된다.
- 정상 종료 시 영속 가능 안전 경계·락 해제·부작용 정합성을 입증하지 못하거나 30s 드레인 타임아웃을 넘기면 절대 강제 종료하지 말고 종료를 취소해 데몬을 살려 두어야 한다 (`OQ-M05-02`).
- 데몬 크래시 이후 재기동 시 중단된 비멱등 Tool 부작용을 절대 무음 재시도하지 않고 `NeedsIntervention`으로 격리해야 한다(`M03-HARDEN-01`, `REV-07`).
- 데몬은 복구 분류가 완료되기 전까지 클라이언트 요청을 수락(`Ready`)해서는 안 된다.
- 영속 `event_stream(event_seq)`을 유일한 권위 이력으로 유지하고, 인메모리 Bounded Push Hub는 알림 최적화로만 동작하며 오버플로우 또는 시퀀스 갭 발생 시 반드시 스냅샷/이벤트 재동기화를 요구해야 한다 (`phase-a-approval.md` §3).

## Considered Options

### Option A — 6상태 수명주기 + Single-Flight 자동 기동 + Refuse-by-Default / Safe 30s Drain(Abort on Timeout/Uncertainty, No `--force-stop` in Phase B) + 15분 Auto Idle TTL + 9단계 Fail-Closed 복구 + Hybrid `event_stream`/Bounded Push Hub [승인안]
- Advantages:
  - 데몬 수명주기를 `Starting -> Recovering -> Ready -> Draining -> Stopped / FailedClosed`로 명시 모델링하되, `Draining` 중 30s 초과·비정지 불확실성 감지 시 `Draining -> Ready`로 종료를 중단(Abort Shutdown)하여 데이터 손상 및 강제 중단을 원천 차단한다.
  - `WaitingApproval`, `Paused` 등 검증된 영속 일시정지 상태는 종료를 위해 임의로 취소·재작성하지 않고 DB에 보존하며 재연결·재개를 유지한다.
  - Phase B에서 `--force-stop`을 제외해 안전 설계 없는 강제 종료 경로를 남기지 않는다.
  - Auto-spawn 데몬은 클라이언트 0 및 비활성 상태 15분 지속 시(영속 `WaitingApproval`/`Paused`는 내구성 계약 검증 시 상주 불요) 안전 확인 후 자발 종료해 리소스를 회수한다.
  - SQLite `event_stream(event_seq: i64)`을 권위 원본으로 유지하면서 Bounded Push Hub(`cap=256`)로 저지연 알림을 제공하고, 오버플로우·갭 시 `SnapshotResyncRequired`로 무손실 회복한다.
- Disadvantages:
  - 클라이언트(`gantry-cli`, `gantry-desktop`)가 Pipe 재연결, 커서 추적(`last_seen_seq`), `SnapshotResyncRequired` 시 스냅샷 재조회 상태 머신을 구현해야 한다.
  - 30s 내 안전 경계에 도달하지 못하는 장기 실행 작업 중에는 `stop --drain --timeout 30s`가 종료를 거부(중단)하므로 사용자가 해당 작업을 명시적으로 일시정지·취소한 뒤 종료해야 한다.
- Risks:
  - 유휴 타임아웃 설정은 문서화된 설정 계약으로만 허용해야 하며, 미문서화 환경변수 오버라이드가 생기지 않도록 구성 스키마를 엄격히 통제해야 한다.

### Option B — 수동 기동 전용 데몬 + 클라이언트 순수 폴링 (Push Hub 없음)
- Advantages:
  - 서버 내 구독자 큐·배압·재연결 상태 관리가 없어 데몬 구현이 단순하다.
- Disadvantages:
  - 실시간성이 저하되고 IPC 폴링 트래픽이 증가하며 UX가 악화된다.
- Risks:
  - 장기 실행 GUI 반응성 저하 및 불필요한 주기적 DB 조회 부하.

### Option C — 종료 시 항상 `--force-stop` 허용 / 무제한 인메모리 이벤트 큐
- Advantages:
  - 종료가 즉시 끝나고 단기 이벤트 드롭이 없다.
- Disadvantages:
  - `OQ-M05-02` 승인 원칙에 정면으로 반하며 불필요한 `NeedsIntervention`·Harness 롤백·OOM 위험을 유발한다.
- Risks:
  - 런타임 정합성 훼손 및 메모리 고갈.

### 비교 평가 매트릭스

| 평가 기준 | Option A (Refuse 기본 + 30s Safe Drain Abort + 15m Idle + Hybrid Hub) | Option B (수동 + 폴링 전용) | Option C (`--force-stop` + 무제한 큐) |
|---|---|---|---|
| **종료 안전성 (`OQ-M05-02`)** | **최고** (불확실·시간초과 시 종료 중단, 무음 취소 없음) | 높음 | 위험 (강제 중단 남용) |
| **리소스 회수 (`OQ-M05-03`)** | **최적** (15분 무활동/무클라이언트 안전 종료) | 수동 관리 부담 | — |
| **Fail-Closed 복구 일관성** | **완전 보장** (`Ready` 전 9단계 검증) | 동일 수준 가능 | 복구 빈도 급증 |
| **실시간성 & 메모리/커서 정합성** | **최고** (`event_seq` 권위 + Bounded Push + Resync) | 낮음 (폴링 지연) | OOM 위험 |

## Decision

**Option A** 계약을 채택한다 (`phase-a-approval.md` `OQ-M05-02`, `OQ-M05-03`, §§2–3 승인).

### 1. 데몬 수명주기 상태 & 자동 기동 (Auto-Start)
- **수명주기 상태**: `Starting` → `Recovering` → `Ready` ↔ `Draining` → `Stopped` (기동·복구·치명 오류 시 `FailedClosed`).
  - `Draining -> Ready`: `--drain --timeout 30s`에서 30초 초과, 안전 정지 미입증, 락 불확실성, 또는 부작용 불확실성 감지 시 종료를 중단하고 `Ready`로 복귀해 데몬을 유지한다.
- **클라이언트 Single-Flight 자동 기동**:
  1. 클라이언트는 `engine-{profile_hash}.runtime.json`을 읽고 Named Pipe로 OS 신원 검증·`Handshake`·`EngineHealth`를 시도한다.
  2. 연결 성공 시 `LocalIpcClient` 세션을 사용한다.
  3. 파일 부재 또는 Stale 판정(PID 미존재 + Pipe 미존재) 시 클라이언트는 `gantry-daemon --mode auto`를 Detached(`CREATE_NO_WINDOW`)로 기동하고 최대 5초간 준비 완료(`Ready`)를 대기한다.
  4. 여러 클라이언트가 동시에 기동을 시도해도 OS Named Mutex([ADR-0007](ADR-0007-local-engine-process-and-singleton-ownership.md)) 경쟁에서 승리한 1개만 부팅하며 나머지는 승자의 `runtime.json`과 Pipe가 게시되기를 기다려 동일 인스턴스에 붙는다.

### 2. 클라이언트 해제 vs 명시적 종료 vs Idle TTL vs OS 이벤트 (`OQ-M05-02`, `OQ-M05-03`)
| 이벤트 | 데몬 반응 | 작업(Mission/GraphRun) 및 락 상태 |
|---|---|---|
| **CLI `Ctrl+C` (구독 중)** | 프롬프트/컨벤션에 따라 클라이언트만 분리(명시적 취소 요청 시에만 `Cancel*` 전송) | 명시적 `Cancel*` 커맨드를 보내지 않는 한 **실행 계속 유지** |
| **Tauri 창 닫기 / 클라이언트 크래시** | Named Pipe 연결 및 해당 구독자 핸들만 정리 | **실행 계속 유지**, 모든 Lock 소유권은 데몬 `instance_id`에 그대로 보존 |
| **새 클라이언트 재접속** | 핸드셰이크 후 `latest_event_seq` 기준 상태 조회 및 구독 재개 | 진행 중 상태를 실시간 관찰/제어 가능 |
| **`gantry engine stop` (기본 — `OQ-M05-02`)** | 비정지(non-quiescent) 실행, Tool 활동, 복구, 또는 종료 차단 작업이 1건이라도 존재하면 **종료 거부** (`ENGINE_BUSY_ACTIVE_WORK`) | 작업 무중단 유지 (`Ready` 지속) |
| **`gantry engine stop --drain --timeout 30s` (`OQ-M05-02`)** | `Draining` 진입(신규 변이/시작 명령 `ENGINE_DRAINING` 거부) 후 협력적 드레인 요청. 진행 작업이 **영속·복구 가능한 안전 경계**에 도달하고 관련 Run/Mission 소유권 락이 안전 해제된 경우에만 `Stopped`로 종료. **30초 만료·정지 미입증·락/부작용 불확실 시 종료 중단(`ABORT_SHUTDOWN_UNCERTAIN`) 및 데몬 생존(`Draining -> Ready`) — 강제 종료 금지** | 검증된 `WaitingApproval`/`Paused` 상태는 DB에 그대로 보존(종료를 위해 임의 취소·재작성 금지) |
| **Phase B `--force-stop`** | **Phase B 범위에서 제외 (`OUT OF SCOPE`)** — 미구현 | 별도 안전 설계 및 명시적 승인 전까지 금지 |
| **Auto-Spawn Idle Shutdown (`OQ-M05-03`)** | `--mode auto`로 기동된 데몬에서 연결된 클라이언트 0명 및 진행 중 엔진 활동(활성 워커/Tool 실행/복구/미해결 락/비정지 작업) 0건이 **연속 15분** 지속되면 사전 안전 검증 후 `Draining -> Stopped` 종료. 신규 클라이언트 접속 또는 엔진 활동 시 타이머 즉시 리셋. 타임아웃 변경은 **문서화된 설정 계약으로만 허용(미문서화 환경변수 오버라이드 금지)** | 내구성·재연결·복구 계약이 검증된 영속 정지 상태(`WaitingApproval`, `Paused`) 자체만으로는 데몬을 상주시킬 필요 없음 |
| **OS 로그오프 / 재부팅 / `kill -9`** | (`WM_QUERYENDSESSION`/Console Control 수신 시 짧은 안전 정지 시도, 불가 시 프로세스 종료; Windows 커널이 Mutex/Pipe 핸들 회수) | 메모리 내 Rust Task는 즉시 소멸됨을 인정하고, 영속 DB 기록을 기반으로 다음 데몬 기동 시 9단계 복구로 분류 |

### 3. 결정론적 9단계 기동 및 크래시 복구 시퀀스
데몬은 다음 9단계를 엄격한 순서로 완수한 **뒤에만** `Ready`를 게시하고 Named Pipe 요청을 수락한다(`mission.md` §3.6 매핑).

1. **Resolve Profile Identity**: DB 경로 정규화, 사용자 SID 결합 및 `profile_hash` 산출.
2. **Acquire Process Singleton Ownership**: OS Named Mutex(`Local\GantryEngine-{profile_hash}`) 및 `engine-{profile_hash}.lock` 획득(선점 존재 시 실패/대기 규칙 적용).
3. **Open Storage & Integrity Verify**: SQLite 파일 오픈(WAL, `foreign_keys = ON`, `busy_timeout`), `PRAGMA quick_check` 실행. 오류/손상 시 **즉시 Fail-Closed 중단**.
4. **Verify / Apply Approved Migrations**: 이미 승인된 Migration(`0001..0004` 등)만 적용 및 체크섬 검증(체크섬 불일치/미지 상위 버전 시 **Fail-Closed 중단**).
5. **Reconcile `system:engine:singleton` Lease (`REV-05`)**: 기존 `system:engine:singleton` 레코드 검사. 이전 `pid` 및 OS Mutex가 명백히 소멸했음을 검증한 뒤 새 `owner_id`와 증가된 `fencing_token`으로 인수(불확실 시 Fail-Closed).
6. **Inspect & Classify Stale Runtime State (기존 복구 API 호출)**:
   - 상태 전이: `Recovering` 진입.
   - 만료되거나 사망한 이전 데몬 소유의 `project:*:harness`, `mission:*`, `run:*` lease 조사.
   - **미완료 Harness Apply (`ApplyIntent` without `ApplyCommitted`/`ApplyRolledBack`)**: `ADR-0004` & `REV-08` 9단계 복구로 Post-image 일치 확정 또는 Pre-image 안전 롤백.
   - **고아 GraphRun (`F04-01` / `RS-03`) 및 Active TaskAttempt / Interrupted GraphRun**: 기존 `inspect_mission_recovery` / `inspect_recovery` 로직으로 일관성·체크포인트·저널 해시 체인 검증.
   - **중단된 비멱등 Tool (`M03-HARDEN-01` / `REV-07`)**: `ToolStarted` 이후 `ToolCompleted`가 누락된 비멱등 Tool은 **절대 자동 재시도하지 않고 `NeedsIntervention` 상태로 전환**, `RecoveryRequiredDetected` 이벤트 발행.
   - 안전 체크포인트 경계에서 중단된 멱등 구간과 기존 `WaitingApproval`/`Paused` 상태의 Journal/Checkpoint 계약 검증 및 분류.
7. **Bind IPC Endpoint Securely**: SDDL DACL + `PIPE_REJECT_REMOTE_CLIENTS` + `FILE_FLAG_FIRST_PIPE_INSTANCE` + Pre-Handshake OS SID/PID 검증으로 Named Pipe 바인딩, 256-bit `session_token` 생성, 하트비트 갱신 루프 및 Event Hub 초기화(`latest_event_seq` 시딩).
8. **Publish Readiness Metadata**: `engine-{profile_hash}.token`(비밀 파일, 사용자 ACL)과 `engine-{profile_hash}.runtime.json`을 원자적으로 기록.
9. **Transition to `Ready`**: 클라이언트 핸드셰이크 및 Command/Query/Subscription 수락 시작.

### 4. Fail-Closed 매트릭스 요약
- **DB 손상 / 접근 불가**: 기동 거부(`FailedClosed`), `runtime.json` 미생성, 복구 안내 오류 출력.
- **Stale 또는 오형식 IPC 엔드포인트**: `FILE_FLAG_FIRST_PIPE_INSTANCE` 실패 시 점유 충돌로 기동 거부; `runtime.json` 손상 시 OS Mutex/PID 교차 검증 후 불확실하면 Fail-Closed.
- **Lock 소유권 불확실성**: 이전 PID 생존 의심 또는 `renew_execution_lock` 불일치 시 실행 차단 및 `LOCK_OWNERSHIP_UNCERTAIN` 반환.
- **Drain 30s 만료 또는 정지 불확실성**: 종료 중단(`ABORT_SHUTDOWN_UNCERTAIN`), 데몬 `Ready` 복귀 유지, 강제 종료 금지.
- **중단된 비멱등 Tool 부작용**: 항상 `NeedsIntervention`, 자동 재시도 금지.
- **Journal / Checkpoint 해시 불일치**: 무결성 위반(`JOURNAL_INTEGRITY_VIOLATION`)으로 Run/Mission을 `NeedsIntervention` 격리, 자동 재개 차단.
- **미지원 프로토콜 버전 / OS 신원 검증 실패**: 핸드셰이크 거절/연결 종료.
- **부분 완료된 종료(Partial Shutdown)**: 외부 kill/정전 후 다음 기동 Step 6에서 미정리 Lease·ApplyIntent·미완료 Run을 일반 크래시와 동일하게 스캔·분류.

### 5. 이벤트 전달, 순서 보장, 배압 및 재연결 (Hybrid Model — `phase-a-approval.md` §3 반영)
- **권장 방식 — Hybrid (SQLite 영속 `event_stream` 권위 이력 + 데몬 인메모리 Bounded Push Hub 알림 최적화)**:
  1. **커서 소유권 (Authoritative History)**: SQLite `event_stream` 테이블의 단조 증가 정수 `event_seq: i64`가 **유일한 권위 이력(Authoritative History)** 이다. 데몬 내부 Bounded Push Hub는 실시간 저지연 전달을 위한 **알림 최적화 계층**일 뿐이며, 원본 권위를 대체하지 않는다.
  2. **영속 vs 일시(Transient) 이벤트**:
     - 상태 전이·승인 요청/결정·복구 경고·완료/실패 등 UI/CLI 상태 재구성에 필요한 모든 도메인 이벤트는 SQLite `event_stream`에 **영속 저장**한 뒤 커밋 완료 후 Event Hub에 브로드캐스트한다.
  3. **순서 보장**: 전역 `event_seq` 단조 증가 순서가 보장되므로 동일 Mission / 동일 GraphRun 내 이벤트는 발신·영속·수신 순서가 100% 일치한다.
  4. **커서 기반 재연결(Catch-up & Deduplication)**:
     - 클라이언트는 마지막 처리한 `last_seen_seq`를 유지한다.
     - 재연결 시 `SubscribeEvents { filter, after_seq: last_seen_seq }`를 호출한다.
     - 데몬은 먼저 SQLite `poll_event_stream(project_id, after_seq, limit)` 경로로 누락된 영속 이벤트를 배치 재생한 뒤, `last_replayed_seq` 이후 이벤트부터 실시간 브로드캐스트 스트림에 이음매 없이(overlap window에서 `seq <= last_seen_seq` 필터링) 전환한다.
     - 클라이언트는 수신 측에서도 `if event.event_seq <= last_seen_seq { continue; }` 규칙으로 중복 전달을 멱등하게 제거(Deduplicate)한다.
  5. **커서 만료, 시퀀스 갭 및 스냅샷 폴백 (`SnapshotResyncRequired`)**:
     - 다음 중 **하나라도** 발생하면 반드시 스냅샷/이벤트 재동기화를 요구한다: ① 구독자 큐 overflow, ② 수신/재생 과정의 **시퀀스 갭(Sequence Gap, 예: 기대한 다음 연속 `event_seq` 불일치 또는 보존 경계 이탈)** 감지, ③ `after_seq < earliest_retained_seq`.
     - 서버는 `SnapshotResyncRequired` 제어 프레임을 전송하고(또는 클라이언트가 갭 탐지 시 즉시 재동기화 진입), 클라이언트는 `GetMissionDetail` / `GetGraphRunTrace` / `ListApprovals` 등 authoritative Query API와 `poll_event_stream`으로 최신 스냅샷을 재조회하고 `latest_event_seq`로 커서를 재설정한 뒤 재구독한다.
  6. **느린 클라이언트와 배압(Backpressure)**:
     - 구독자별 유한 인메모리 버퍼(예: `capacity = 256`)를 사용한다.
     - 버퍼가 가득 차면 **절대 DB 쓰기나 Graph/Loop 워커를 대기시키지 않고**, 해당 구독자 연결만 `Lagged`로 표시해 `SnapshotResyncRequired`를 마지막 제어 프레임으로 보낸 뒤 스트림을 닫는다. 클라이언트 창이 닫히거나 느려져도 백그라운드 실행과 영속 `event_stream`은 전혀 영향을 받지 않는다.

## Positive Consequences

- CLI나 Desktop 창 종료/재시작과 무관하게 장기 실행 Mission과 GraphRun이 데몬에서 안전하게 지속되며, 재접속 시 `event_seq` 기준 무손실 Catch-up과 갭/오버플로우 시 스냅샷 복원이 보장된다.
- 30s Drain 타임아웃·불확실 시 종료 중단(`Draining -> Ready`) 및 `--force-stop` 배제로 정상 운영 중 강제 중단에 의한 상태 훼손 위험이 없다.
- Auto-spawn 데몬의 15분 유휴 종료와 기동 9단계 복구가 결합되어 백그라운드 자원 낭비와 복구 레이스를 모두 막는다.

## Negative Consequences

- `Draining` 상태에서 활성 장기 실행이 30s 내 안전 경계에 도달하지 못하면 사용자가 명시적으로 작업을 일시정지/취소한 뒤 다시 종료를 요청해야 한다.
- 클라이언트(`LoopWorkspace.tsx` Tauri 브리지 및 CLI 라이브 스트리머)가 `SubscribeEvents`, `event_seq` 중복 제거, 시퀀스 갭/오버플로우 감지 및 `SnapshotResyncRequired` 재동기화 상태 기계를 구현해야 한다.

## Risks and Mitigations

- **Security & Failure Implications**:
  - *무한 복구 루프*: 기동 복구 단계에서 `NeedsIntervention`으로 격리된 Run/Tool은 다음 재기동에서도 동일하게 `NeedsIntervention`으로 유지되어 무한 재시도나 중복 부작용을 일으키지 않는다.
  - *자동 기동 실패 시 무한 재시도*: 클라이언트는 Auto-spawn 최대 1회(5초 대기) 후 실패하면 명확한 진단 메시지와 함께 Fail-Closed 종료한다.
  - *미문서화 유휴 타임아웃 우회*: 15분 유휴 TTL 변경은 문서화된 설정 계약 스키마에서만 검증·허용하고 환경변수 우회를 금지한다.
- **Compatibility & Migration Implications**:
  - Mission 03/04에서 이미 구현된 `event_stream` 테이블과 `poll_event_stream` 계약, `RecoveryInspection`/`MissionRecoveryInspection`/`GraphRecoveryInspection` DTO를 그대로 재사용하므로 SQLite 스키마 변경 없이 구현할 수 있다.
- **Acceptance Criteria (별도 승인 후 Phase B 구현 시)**:
  1. 실행 중인 GraphRun이 있는 상태에서 Tauri Desktop 창을 닫았다 다시 열어도 Run이 계속 진행되고 `after_seq` 재연결로 누락 없이 이벤트가 복원됨을 E2E로 검증한다.
  2. 비멱등 Tool 실행 도중 데몬 프로세스를 강제 종료(`TerminateProcess` / `kill`)한 뒤 재기동하면, 복구 완료 전까지 파이프 요청을 받지 않으며 복구 후 해당 Run이 자동 재시도 없이 `NeedsIntervention`으로 전환됨을 검증한다.
  3. 활성 작업 중 `gantry engine stop`은 거부되고, `gantry engine stop --drain --timeout 30s`는 안전 경계 도달 시 정상 종료되며 30s 초과/불확실 시 강제 종료 없이 `Ready` 유지(Abort)됨을 검증한다. `WaitingApproval`/`Paused`가 종료 시 임의 취소되지 않음도 검증한다.
  4. Auto-spawn 데몬이 15분 무활동/무클라이언트 시 안전 확인 후 종료되며, 새 연결 시 타이머가 리셋되고, 미문서화 환경변수 오버라이드가 없음을 검증한다.
  5. 느린 구독자 오버플로우 및 시퀀스 갭 상황에서 백그라운드 Run 지연 없이 `SnapshotResyncRequired` 기반 스냅샷/커서 재동기화가 수행됨을 검증한다.
- **Explicit Deferred Items**:
  - `--force-stop` 명령/메커니즘 (Phase B 제외; 향후 별도 안전 설계 및 명시적 승인 필요).
  - `event_stream` 장기 보존 정책 및 자동 아카이브/프루닝(TTL 삭제 도입 시 `earliest_retained_seq` 추적 필수).
  - Windows Restart Manager 또는 자동 OS 업데이트 재시작 후 자동 재기동 등록(옵트인 정책 필요).

## Future Considerations

- 향후 `event_stream` 보존 기간 제한(Retention Pruning)을 도입하더라도 이미 설계된 `SnapshotResyncRequired` 계약으로 클라이언트가 무중단 복구할 수 있다.

## Evidence and References

- `docs/missions/MISSION-05/mission.md` §§3.5, 3.6, 3.7, 5, 6
- `docs/missions/MISSION-05/phase-a-approval.md` (`OQ-M05-02`, `OQ-M05-03`, §§2–3)
- `docs/architecture/cli-gui-contract.md` §4
- `docs/architecture/governance-security-recovery.md` §6
- `crates/gantry-app/src/graph_service.rs`, `crates/gantry-app/src/loop_service.rs`, `apps/desktop/ui/src/LoopWorkspace.tsx`
