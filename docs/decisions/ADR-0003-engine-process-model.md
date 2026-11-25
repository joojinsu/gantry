# ADR-0003 — Engine Process Model (Library Core + Optional Local Engine Process Hybrid)

- Status: ACCEPTED
- Date: 2026-11-25
- Decision Owner: User
- Related Missions: MISSION-00
- Supersedes: None
- Superseded By: None

## Context

Engineering Platform은 CLI와 Desktop GUI가 동시에 실행될 수 있고, 장기 실행(Long-running) Engineering Loop 및 Graph Run이 GUI 창을 닫은 뒤에도 지속되어야 하며, 단일 SQLite DB에 대한 동시 접근·실시간 이벤트 전달·장애 복구·높은 테스트 용이성을 동시에 만족해야 한다.

`docs/missions/MISSION-00/mission.md` Section 4.3은 다음 세 가지 프로세스 모델을 비교하고 권장안을 결정할 것을 요구한다.
1. CLI와 Tauri Backend가 동일 Rust Library를 각각 포함 (Embedded Only)
2. 독립 Engine Process와 IPC (Daemon Only)
3. Library Core + 선택적 Engine Process Hybrid

## Decision Drivers

- CLI와 GUI 동시 실행 시 상태 동기화 및 실시간 이벤트 전달 품질
- SQLite 쓰기 경합(`SQLITE_BUSY`) 최소화 및 데이터 무결성
- Desktop GUI 종료 후에도 장기 실행 작업 지속(Survivability)
- 비정상 종료(Crash) 시 Stale Execution 감지 및 복구 단순성
- 단위/통합 테스트 용이성과 초기 구현 복잡도 통제 및 단계적 전환 비용

## Considered Options

### Option A — Embedded Rust Library Only (CLI와 Tauri가 각각 코어 내장)
- Advantages:
  - 초기 구현 복잡도가 가장 낮고 IPC 프로토콜·프로세스 생명주기 관리가 불필요.
  - 배포가 단순하고 인프로세스 디버깅·테스트가 매우 쉬움.
- Disadvantages:
  - GUI 창을 닫으면 GUI 프로세스가 시작한 장기 Graph Run이 함께 종료됨.
  - CLI와 GUI가 동시에 실행될 때 실시간 이벤트 스트리밍이 불가능하고 SQLite 폴링에 의존해야 함.
  - 다중 프로세스가 SQLite에 동시 쓰기를 시도해 `SQLITE_BUSY` 경합과 락 관리 부담이 증가.
- Risks:
  - 장기 실행 지속성 및 CLI/GUI 실시간 동시 실행 요구사항을 구조적으로 충족하기 어려움.

### Option B — Mandatory Standalone Engine Process + IPC (처음부터 상주 데몬 필수)
- Advantages:
  - 단일 엔진 프로세스가 SQLite 쓰기를 완전 직렬화하고 메모리 내 Event Hub로 CLI/GUI에 밀리초 단위 실시간 스트리밍 제공.
  - GUI 종료와 무관하게 장기 실행 작업이 지속됨.
- Disadvantages:
  - 단발성 오프라인 CLI 명령(`harness validate`, `project list`)조차 데몬 자동 기동·소켓 탐색·인증·좀비 프로세스 정리에 의존해 초기 구현과 운영 복잡도가 급증.
  - 초기 핵심 도메인(Harness/Loop/Graph) 검증보다 IPC·데몬 오케스트레이션 디버깅에 비용이 집중됨.
- Risks:
  - Windows Named Pipe / Unix Domain Socket 크로스 플랫폼 데몬 관리 이슈가 초기 마일스톤을 지연시킬 위험.

### Option C — Library Core + Optional Local Engine Process Hybrid [권장안]
- Advantages:
  - 모든 업무 로직은 IPC를 전혀 모르는 순수 Rust 라이브러리(`gantry-app` + `gantry-domain` + 엔진 크레이트)로 구현되어 인프로세스 테스트가 극도로 빠르고 결정론적임.
  - 단일 전송 중립 계약 `PlatformApi` 아래 `InProcessAdapter`와 `LocalIpcClient` 두 어댑터만 교체하므로 Embedded → Local Engine 전환 비용이 사실상 0에 가까움.
  - 단발성 CLI 명령·CI·초기 Phase 1~4는 `InProcessAdapter`(SQLite WAL + Lease Lock)로 단순하게 동작하고, 장기 실행·GUI 종료 후 지속·CLI/GUI 동시 실시간 동기화가 필요한 시점(Phase 5+)에 `gantry engine serve` 로컬 프로세스 모드를 활성화함.
  - Local Engine 실행 중에는 단일 프로세스 쓰기 직렬화 + 실시간 Event Hub 팬아웃 + 커서 기반 재연결을 모두 확보.
- Disadvantages:
  - 두 실행 모드(`InProcess`와 `LocalIpc`) 모두 SQLite WAL + Lease Lock 계약을 준수해야 하므로 초기부터 `PlatformApi` 경계와 `event_seq` 영속 이벤트 설계를 엄격히 지켜야 함.
- Risks:
  - Embedded CLI 프로세스와 실행 중인 Local Engine 프로세스가 우연히 동시에 DB를 수정할 위험(자동 엔진 감지 + Execution Lock으로 방지 필요).

### 비교 평가 매트릭스

| 평가 기준 | Option A (Embedded Only) | Option B (Daemon Only) | Option C (Hybrid — 권장) |
|---|---|---|---|
| **CLI/GUI 동시 실행** | 낮음 (폴링 의존) | 높음 | **높음** (Engine 연결 시 실시간, 미기동 시 Lock 안전 폴백) |
| **SQLite 동시 접근** | 중간 (`BUSY` 경합 위험) | 높음 (단일 Writer) | **높음** (Engine 시 단일 Writer + 항상 WAL/Lease 보호) |
| **실시간 이벤트 전달** | 낮음 | 높음 | **높음** (Sequenced Event Hub + 커서 Catch-up) |
| **GUI 종료 후 작업 지속** | 불가 | 가능 | **가능** (Local Engine Process 호스팅) |
| **장애 복구** | 중간 | 높음 | **높음** (SQLite Journal/Checkpoint/Lease 기반 동일 복구 로직) |
| **테스트 용이성** | 매우 높음 | 중간 (IPC 셋업 필요) | **매우 높음** (코어는 전부 In-Process 테스트 + IPC 계약 테스트 분리) |
| **초기 복잡도 / 전환 비용** | 최저 / 향후 전환 비용 큼 | 초기 복잡도 높음 | **초기 복잡도 낮음 + 전환 비용 매우 낮음** |

## Decision

**Option C — Library Core + 선택적 Local Engine Process Hybrid** 모델을 채택한다.

구체 규칙:
1. 모든 업무 로직은 순수 Rust 라이브러리(`gantry-app`)에 구현하며 전송 방식에 독립적인 `PlatformApi` Trait을 정의한다.
2. 클라이언트의 기본 연결 우선순위는 다음과 같다:
   - 실행 중인 로컬 Engine 소켓(Unix Domain Socket / Windows Named Pipe)이 감지되고 세션 토큰 인증에 성공하면 **`LocalIpcClient`** 로 자동 연결한다.
   - 장기 실행(`StartMission`, `StartGraphRun`) 요청 시 필요하면 로컬 Engine 프로세스를 자동 기동(Auto-spawn)하여 GUI 종료 후에도 작업이 지속되게 한다.
   - 단발성 조회/검증, CI 헤드리스 실행, 테스트 환경에서는 **`InProcessAdapter`** 를 직접 사용한다.
3. 두 모드 모두 SQLite WAL + `execution_locks`(Lease + Fencing Token) + 영속 `event_stream(event_seq)`를 공유하여 데이터 정합성과 커서 기반 재연결을 보장한다.

## Positive Consequences

- Mission 01~04 단계에서 IPC/데몬 복잡성 없이 핵심 Harness·Loop·Graph·Recovery 엔진을 신속하고 안정적으로 구현·검증할 수 있다.
- Mission 05에서 `LocalIpcServer`/`LocalIpcClient`만 추가하면 CLI와 GUI 코드 변경 없이 장기 실행 지속성과 실시간 멀티-클라이언트 동기화를 획득한다.
- 모든 코어 통합 테스트가 네트워크/소켓 없이 빠르게 실행된다.

## Negative Consequences

- `PlatformApi`의 모든 입출력과 이벤트가 초기부터 직렬화 가능(Serde JSON)하고 `event_seq` 커서를 포함하도록 설계 규율을 유지해야 한다.
- Windows Named Pipe와 Unix Domain Socket의 권한/인증 토큰 관리를 `gantry-app::ipc`에서 크로스 플랫폼으로 추상화해야 한다.

## Risks and Mitigations

- **위험 1 (Engine 실행 중 외부 Embedded 프로세스의 동시 쓰기 충돌)**:
  - 완화: 모든 클라이언트가 기본으로 활성 Engine 소켓을 우선 탐색·연결하도록 하고, 강제 Embedded 실행 시에도 `execution_locks`(Lease + Fencing Token)와 `BEGIN IMMEDIATE`로 쓰기 충돌을 차단.
- **위험 2 (Local IPC 무단 접근)**:
  - 완화: 로컬 TCP 포트 대신 OS 사용자 전용 권한의 UDS(0600) / Windows Named Pipe(Current User ACL)를 사용하고, 엔진 기동 시 발급되는 세션 토큰을 로컬 권한 제한 파일로 교환.
- **위험 3 (Idle Engine 프로세스 누적)**:
  - 완화: 활성 Run과 활성 구독자가 모두 0인 상태가 유휴 TTL(예: 15분) 지속되면 엔진이 깔끔하게 자발 종료(Graceful Shutdown).

## Future Considerations

- 향후 원격 실행 노드나 팀 공유 서버가 필요해지면 `PlatformApi` Trait 위에 `RemoteGrpcClient` / `RemoteHttpClient` 어댑터를 추가해 클라이언트 변경 없이 확장할 수 있다.

## Evidence and References

- `docs/missions/MISSION-00/mission.md` Section 4.3
- `docs/architecture/system-architecture.md` Section 3~4
- `docs/architecture/cli-gui-contract.md` Section 4~5
- `docs/architecture/governance-security-recovery.md` Section 6, 8
