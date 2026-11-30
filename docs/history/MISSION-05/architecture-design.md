# Mission 05 — Local Engine Process Daemon & IPC Architecture Design

- Document ID: `EP-M05-ARCH-001`
- Mission ID: `MISSION-05` (`Phase A — ARCHITECTURE & ADR / DESIGN ONLY`)
- Baseline Commit: `bab4e5fd00ebc5a30e1044fd09f41f01e5b0783d` (`master` / `origin/master`)
- Date: `2026-11-26` (Approved `2026-11-26` via [phase-a-approval.md](../../missions/MISSION-05/phase-a-approval.md))
- Status: **`ACCEPTED` (Phase A 의사결정 승인 완료 — Phase B 구현은 별도 승인 전 미착수)**
- Related ADRs (모두 `ACCEPTED`):
  - [ADR-0007](../../decisions/ADR-0007-local-engine-process-and-singleton-ownership.md) — Local Engine Process Model & Singleton Ownership
  - [ADR-0008](../../decisions/ADR-0008-ipc-transport-security-and-protocol-envelope.md) — Local IPC Transport, Security Boundary & Protocol Envelope
  - [ADR-0009](../../decisions/ADR-0009-sqlite-runtime-ownership-and-client-boundary.md) — SQLite Runtime Ownership, Client Access Boundary & Lock Hierarchy
  - [ADR-0010](../../decisions/ADR-0010-daemon-lifecycle-recovery-shutdown-and-event-reconnect.md) — Daemon Lifecycle, Crash Recovery, Shutdown & Event Reconnect

---

## 1. Current-State Baseline (기준선 `bab4e5f` 실사 결과)

Mission 00~04에서 확립된 현재 구현(`HEAD = bab4e5f`)은 다음과 같은 인프로세스(Embedded) 실행 구조를 갖는다.

1. **9개 Rust Workspace 크레이트 (`Cargo.toml`)**:
   - `crates/gantry-domain`, `crates/gantry-harness`, `crates/gantry-graph`, `crates/gantry-loop`, `crates/gantry-app`, `crates/gantry-storage`, `crates/gantry-adapters`, `apps/cli` (`gantry-cli`), `apps/desktop/src-tauri` (`gantry-desktop`).
2. **이중 Composition Root에 의한 독립 DB 연결**:
   - `apps/cli/src/main.rs`와 `apps/desktop/src-tauri/src/lib.rs` (`DesktopAppState::initialize`)가 각기 독립적으로 `LocalPathsAdapter::resolve_database_path(db_override)`를 호출해 DB 경로(`--db` > `GANTRY_DB_PATH` > `%LOCALAPPDATA%\gantry\runtime.db`)를 해석하고, 각 프로세스 내부에서 `SqliteStorage::open_and_migrate`와 `PlatformApp::with_runtime`을 생성한다.
3. **기존 안전장치 및 남아 있는 구조적 한계**:
   - `SqliteStorage` (`crates/gantry-storage/src/sqlite.rs`)는 WAL 모드, `PRAGMA foreign_keys = ON`, `busy_timeout`, `BEGIN IMMEDIATE` 트랜잭션, Forward-Only 마이그레이션(`0001`~`0004`)을 강제한다.
   - `execution_locks` (`fencing_token`, 120s TTL), `idempotency_keys`, `event_stream` (`event_seq: i64`), `execution_journal`, `checkpoints`, `M03-HARDEN-01` (비멱등 Tool 자동 재시도 금지), Mission 04 `F04-01`~`F04-04` 및 Addendum 02/03 `RS-01`~`RS-03` (`MissionLockGuard -> GraphRunLockGuard`)가 이미 작동 중이다.
   - 하지만 **상주 데몬이 부재**하므로 ① Tauri 창을 닫으면 실행 주체가 즉시 소멸하고, ② CLI와 GUI가 동시에 같은 DB를 열 때 실시간 인메모리 이벤트 푸시 없이 `poll_event_stream` 폴링에 의존하며, ③ `REV-05`에 예약된 `system:engine:singleton` 프로세스 싱글톤 락이 아직 구현되지 않았다.

---

## 2. Goals and Non-Goals

### 2.1 Goals (Mission 05 Phase A 설계 확정 범위)
1. **단일 런타임 권위 확립**: 정규화된 DB/프로필 ID(`profile_hash`)당 정확히 1개의 최소 권한 사용자 `gantry-daemon` (`apps/daemon`)만 SQLite 쓰기·읽기, 마이그레이션, 워커 구동, 복구를 소유한다.
2. **동등한 Thin 클라이언트 전환**: `gantry-cli`(`apps/cli`)와 `gantry-desktop`(`apps/desktop/src-tauri`)은 동일한 `PlatformApi` 계약을 유지하되 `LocalIpcClient`로 전환하여 정상 운영/복구 시 데몬을 우회한 직접 SQLite 접근을 완전히 제거한다(`OQ-M05-04`).
3. **장기 실행 생존성 및 실시간 동기화**: 클라이언트 연결 종료가 Mission/Task/GraphRun을 취소하지 않으며, 다중 클라이언트가 영속 권위 `event_stream(event_seq)` + Bounded Push Hub 알림 최적화로 실시간 상태와 재연결 Catch-up/재동기화를 공유한다.
4. **Windows 우선 보안 경계**: Named Pipe 커널 SDDL ACL(현재 사용자 SID 전용), `PIPE_REJECT_REMOTE_CLIENTS`, `FILE_FLAG_FIRST_PIPE_INSTANCE`, **Pre-Handshake OS 클라이언트 SID/PID 검증**, 비밀 물질 수준 256-bit `session_token` 보호, 크기 제한 프레이밍을 강제한다.
5. **Fail-Closed 복구 및 안전 종료**: 기존 `M03-HARDEN-01`, `F04-01`~`F04-04`, `RS-01`~`RS-03`, `REV-05` 불변량과 `OQ-M05-05` 3건 락 정렬을 유지하고, `--drain --timeout 30s` 실패 시 강제 종료 없이 종료를 중단한다(`OQ-M05-02`).

### 2.2 Non-Goals (명시적 범위 제외)
- 상용 LLM Provider(OpenAI, Anthropic, Gemini, Ollama) 실구현 및 OS Keychain 연동 (**Mission 06** 범위; 본 설계에서는 IPC Secret 경계만 확정).
- Phase B에서의 `--force-stop` 구현 (`OQ-M05-02`: 별도 안전 설계 및 승인 전 제외).
- Phase B에서의 `--offline-readonly` 직접 DB 진단 명령/모드 (`OQ-M05-04`: 별도 ADR/설계 전 제외).
- 원격 네트워크 데몬(mTLS/gRPC/HTTP 서버) 노출 (별도 미래 ADR 승인 전까지 금지).
- 도메인/애플리케이션/스토리지/런타임 **비즈니스 로직 크레이트** 신설 (`apps/daemon` 얇은 엔트리포인트 패키지만 허용).
- SQLite 스키마 변경 또는 신규 Migration 파일 추가 (Phase A 금지; Phase B 구현 자체도 별도 명세/범위/단계별 승인 필요).

---

## 3. System & Process Component Architecture

```mermaid
flowchart TB
    subgraph Clients["Client Processes (Thin Shells — Zero Direct SQLite)"]
        CLI["gantry-cli (apps/cli)\nClient & Engine Management (start/status/stop)"]
        subgraph Desktop["gantry-desktop (Tauri 2)"]
            UI["React + TS WebView\n(LoopWorkspace / Graph Studio)"]
            TauriHost["DesktopAppState\n(Thin Tauri IPC Bridge)"]
            UI <-->|"Tauri invoke & gantry/event"| TauriHost
        end
        IpcCli1["LocalIpcClient\n(PlatformApi impl)"]
        IpcCli2["LocalIpcClient\n(PlatformApi impl)"]
        CLI --> IpcCli1
        TauriHost --> IpcCli2
    end

    subgraph SecurityBoundary["Windows Kernel, OS Identity & Token IPC Boundary"]
        Pipe["Windows Named Pipe\n\\\\.\\pipe\\gantry-engine-{profile_hash}\nSDDL User-SID + No Remote + FirstInstance + Pre-Handshake SID/PID"]
        TokenFile["User-ACL Session Secret & Discovery\nengine-{profile_hash}.token / .runtime.json"]
    end

    IpcCli1 <-->|"4B LE Frame + JSON + Secret Token"| Pipe
    IpcCli2 <-->|"4B LE Frame + JSON + Secret Token"| Pipe
    CLI -.->|"Read Discovery & Token"| TokenFile
    TauriHost -.->|"Read Discovery & Token"| TokenFile

    subgraph EngineDaemon["Local Engine Daemon (apps/daemon / gantry-daemon — Sole Runtime Authority)"]
        OSLock["OS Singleton Guard\nNamed Mutex + lockfile"]
        IpcSrv["LocalIpcServer\n(OS SID/PID Gate + Handshake + Frame Bounds)"]
        Dispatcher["Command & Query Dispatcher\n(PlatformApi + Engine Control)"]
        WorkerPool["Execution Worker Pool\n(Loop / Graph / Harness Apply)"]
        Heartbeat["Lease Heartbeat Manager\n(singleton / mission / run TTL)"]
        Recovery["Startup 9-Step Recovery\n(Fail-Closed Classification)"]
        EventHub["Bounded Event Hub\n(Notification Optimization — Resync on Gap/Overflow)"]
        Core["PlatformApp + Existing Core Crates\n(domain / harness / graph / loop)"]

        IpcSrv --> Dispatcher
        Dispatcher --> Core
        Dispatcher --> WorkerPool
        WorkerPool --> Core
        Heartbeat --> Core
        Recovery --> Core
        Core --> EventHub
        EventHub -->|"Bounded Push Stream"| IpcSrv
    end

    Pipe <--> IpcSrv
    EngineDaemon -->|"Write Discovery & User-ACL Token"| TokenFile

    subgraph PersistenceAndExt["Authoritative Storage & Future Mission 06 Boundary"]
        SQLite[("SQLite WAL Runtime DB\n(Sole Owner = gantry-daemon)\nlocks / journal / event_stream(event_seq)")]
        GitFS["Project Workspaces & Harness\n(Filesystem + Git SoT)"]
        Keychain["Future Mission 06 Boundary\nOS Keychain / Live LLM Providers\n(Daemon-Internal Only — Never Over IPC)"]
    end

    Core <-->|"RW Pool + BEGIN IMMEDIATE"| SQLite
    Core <-->|"Read/Validate/Atomic Apply"| GitFS
    Core -.->|"SecretRef Lookup Only"| Keychain
```

### 3.1 프로세스 모델 및 패키지 배치 결론 (`OQ-M05-01` 승인)
- **인스턴스 스코프**: **정규화된 런타임 DB 경로 + 현재 Windows 사용자 SID** 기준 1개(`profile_hash = SHA-256(user_sid + "\0" + canonical_db_path)[0..16]`).
  - 동일 DB에 여러 프로젝트가 등록되어 있고 CLI 2개 + Tauri 창 2개가 열려 있어도 모두 **동일 `gantry-daemon` 1개**에 연결된다.
  - `--db <PATH>` 또는 `--profile <NAME>`(`%LOCALAPPDATA%\gantry\profiles\<name>\runtime.db`)를 사용하면 `profile_hash`가 달라져 테스트/실험 환경이 완전히 격리된다.
- **권한 모델**: 최소 권한 Per-User 백그라운드 프로세스(`CREATE_NO_WINDOW | DETACHED_PROCESS`). Windows Service(`SCM`)는 배제한다.
- **패키징 결정 (`OQ-M05-01` 확정)**:
  - **별도의 얇은 `apps/daemon` 실행 패키지(`gantry-daemon` / Windows `gantry-daemon.exe`)** 를 둔다.
  - `apps/daemon`은 순수 애플리케이션 엔트리포인트 / Composition Root 전용이며 어떠한 비즈니스 로직도 중복하지 않고 기존 `gantry-app`, `gantry-storage`, `gantry-domain`, `gantry-adapters` 계약을 재사용한다.
  - 새로운 도메인·애플리케이션·스토리지·런타임 **비즈니스 로직 크레이트는 생성하지 않는다**.
  - `gantry-cli`는 관리/클라이언트 인터페이스(`gantry engine start|status|stop`)만 담당하며 데몬 서버 구현을 소유하지 않는다.
  - 전송 중립 IPC 계약(`IpcTransport`, `LocalIpcClient`, `LocalIpcServer`, Envelope DTO)은 `gantry-app::ipc`에, Windows Named Pipe / OS Mutex / OS SID 검증 구현은 `gantry-adapters::ipc`에 둔다.

---

## 4. Lifecycle State Machine & Core Sequences

### 4.1 Daemon Lifecycle State Machine (`OQ-M05-02`, `OQ-M05-03` 반영)

```mermaid
stateDiagram-v2
    [*] --> Starting: "Spawn gantry-daemon"
    Starting --> Recovering: "OS Mutex + SQLite QuickCheck + Singleton Lease Acquired"
    Starting --> FailedClosed: "DB Corrupt / Singleton Conflict / Pipe Squatting"
    Recovering --> Ready: "9-Step Recovery Complete + Token/Runtime Metadata Published"
    Recovering --> FailedClosed: "Integrity Failure / Lock Uncertainty"
    Ready --> Draining: "stop --drain --timeout 30s OR 15m Idle Check Passed"
    Draining --> Stopped: "Safe Quiescence & Lock Release Verified"
    Draining --> Ready: "30s Drain Timeout OR Lock/Side-Effect Uncertain (Abort Shutdown)"
    Ready --> FailedClosed: "Fatal Storage Error or Renewal Failure"
    FailedClosed --> [*]
    Stopped --> [*]
```

### 4.2 Sequence 1 — Daemon Startup, Singleton Acquisition & 9-Step Recovery

```mermaid
sequenceDiagram
    participant Daemon as "gantry-daemon (Starting)"
    participant OS as "Windows Kernel (Mutex / Pipe / FS)"
    participant DB as "SQLite WAL (gantry-storage)"
    participant Rec as "Recovery APIs (App + Loop + Graph)"

    Daemon->>Daemon: "1. Resolve DB Path + Compute profile_hash"
    Daemon->>OS: "2. CreateMutexW(Local\\GantryEngine-{hash}) + LockFileEx"
    alt "Mutex Already Held by Live Daemon"
        OS-->>Daemon: "ERROR_ALREADY_EXISTS"
        Daemon-->>Daemon: "Exit Without DB Touch"
    else "Mutex Acquired"
        Daemon->>DB: "3. Open RW + Enforce WAL/FK/busy_timeout + PRAGMA quick_check"
        Daemon->>DB: "4. Verify / Apply Approved Migrations (0001..0004)"
        Daemon->>DB: "5. Inspect & Claim system:engine:singleton (REV-05)"
        Daemon->>Rec: "6. Scan Stale Leases, ApplyIntent, Orphan GraphRuns, In-Flight Tools"
        Rec->>DB: "Classify NeedsIntervention (Non-Idempotent) / Paused / Rollback"
        Daemon->>OS: "7. Bind Named Pipe (SDDL User-SID + FIRST_PIPE_INSTANCE)"
        Daemon->>OS: "8. Atomic Write .token (Secret, User ACL) & .runtime.json"
        Daemon->>Daemon: "9. Start Heartbeat Loop + Seed EventHub -> Ready"
    end
```

### 4.3 Sequence 2 — Client Auto-Start, OS Check, Handshake & Decoupled Execution

```mermaid
sequenceDiagram
    actor User
    participant Client as "CLI or Tauri Desktop (LocalIpcClient)"
    participant FS as "Profile Runtime Dir (.runtime.json / .token)"
    participant Pipe as "Windows Named Pipe"
    participant Daemon as "gantry-daemon (PlatformApp + Workers)"
    participant DB as "SQLite WAL"

    User->>Client: "StartMission(mission_id, idempotency_key)"
    Client->>FS: "Read runtime.json + protected session_token"
    alt "Missing or Stale Health Check"
        Client->>Daemon: "Single-Flight Spawn gantry-daemon --mode auto"
        Note over Client,Daemon: "Concurrent spawners race safely on OS Named Mutex"
        Daemon-->>Client: "Ready (.runtime.json published)"
    end
    Client->>Pipe: "Connect"
    Daemon->>Pipe: "Pre-Handshake OS Identity Check (Client User SID & PID)"
    Client->>Daemon: "Handshake(protocol_version=1.0, session_token)"
    Daemon->>Daemon: "Constant-Time Token Check (Never Log/Expose Token)"
    Daemon-->>Client: "HandshakeAck(daemon_instance_id, latest_event_seq=N)"
    Client->>Daemon: "IpcRequest(StartMission, correlation_id, idempotency_key)"
    Daemon->>DB: "Idempotency Check + Acquire mission:{id} Lock (daemon owner)"
    Daemon->>DB: "Persist Executing + Append Event(seq=N+1)"
    Daemon-->>Client: "IpcResponse(MissionSummary, seq=N+1)"
    Note over Client,Daemon: "Closing Tauri Window or CLI Disconnect Does Not Cancel Execution"
    Client--xPipe: "Client Disconnects"
    Daemon->>Daemon: "Continue Worker Execution & Renew Lease Heartbeat"
    Daemon->>DB: "Persist Checkpoints, Journal & Events(seq=N+2..)"
```

### 4.4 Sequence 3 — Event Subscription, Backpressure & Sequence-Gap / Overflow Resync

```mermaid
sequenceDiagram
    participant Client as "GUI / CLI Client"
    participant Hub as "Daemon Bounded Event Hub (Optimization, cap=256)"
    participant DB as "SQLite event_stream (Authoritative event_seq)"

    Client->>Hub: "SubscribeEvents(project_id, after_seq=100)"
    Hub->>DB: "poll_event_stream(project_id, after_seq=100, limit)"
    DB-->>Hub: "Authoritative Events 101..115"
    Hub-->>Client: "Replay Events 101..115 (Client deduplicates seq <= last_seen)"
    Hub-->>Client: "Switch to Live Push (seq >= 116)"

    alt "Queue Overflow (> 256) OR Sequence Gap Detected"
        Hub-->>Client: "StreamControl(SnapshotResyncRequired, latest_seq=520)"
        Hub--xClient: "Close Live Stream (Workers & DB Unaffected)"
        Client->>Hub: "Reconnect + Authoritative Snapshot Queries & poll_event_stream"
        Client->>Hub: "SubscribeEvents(after_seq=520)"
    end
```

### 4.5 Sequence 4 — Graceful Shutdown (`Refuse Busy` vs `--drain --timeout 30s` Abort Policy)

```mermaid
sequenceDiagram
    actor Operator
    participant Daemon as "gantry-daemon (Ready)"
    participant Workers as "Active Mission / Graph Workers"
    participant DB as "SQLite WAL"

    Operator->>Daemon: "gantry engine stop (Default)"
    alt "Active Execution / Tool / Recovery / Blocking Work Exists"
        Daemon-->>Operator: "Error: ENGINE_BUSY_ACTIVE_WORK (Refuse)"
    end

    Operator->>Daemon: "gantry engine stop --drain --timeout 30s"
    Daemon->>Daemon: "State -> Draining (Reject New Mutations with ENGINE_DRAINING)"
    Daemon->>Workers: "Request Cooperative Quiescence to Durable Recoverable Boundary"
    alt "All Work Reaches Verified Safe Boundary & Locks Released Within 30s"
        Workers->>DB: "Persist Verified Boundary (Paused/WaitingApproval Unaltered)"
        Daemon->>DB: "Release system:engine:singleton & Active Ownership Locks"
        Daemon-->>Operator: "Stopped Cleanly"
    else "30s Timeout Expires OR Quiescence/Lock/Side-Effect Uncertain"
        Daemon->>Daemon: "Abort Shutdown -> Transition Back to Ready (Keep Daemon Alive)"
        Daemon-->>Operator: "Error: ABORT_SHUTDOWN_UNCERTAIN (Never Force-Terminate)"
    end
```

### 4.6 Sequence 5 — Daemon Crash & Fail-Closed Recovery on Next Boot

```mermaid
sequenceDiagram
    participant OldDaemon as "gantry-daemon #1 (Pid 1111)"
    participant OS as "Windows Kernel"
    participant DB as "SQLite WAL"
    participant NewDaemon as "gantry-daemon #2 (Pid 2222)"

    OldDaemon->>DB: "Hold system:engine:singleton + run:R1 (Non-Idempotent ToolStarted)"
    OldDaemon--xOS: "Unexpected Kill / Power Loss (Mutex & Pipe Released by Kernel)"
    NewDaemon->>OS: "Acquire OS Named Mutex (Succeeds) + Bind Pipe"
    NewDaemon->>DB: "PRAGMA quick_check + Read system:engine:singleton (Pid 1111)"
    NewDaemon->>OS: "Verify Pid 1111 Dead -> Increment Fencing Token & Claim Singleton"
    NewDaemon->>DB: "Inspect run:R1 Journal Tail (ToolStarted without ToolCompleted)"
    NewDaemon->>DB: "NEVER Retry Non-Idempotent Tool -> Mark R1 NeedsIntervention"
    NewDaemon->>DB: "Emit RecoveryRequiredDetected(seq=K) + Orphan Scan (F04-01/RS-03)"
    NewDaemon->>NewDaemon: "Publish runtime.json -> Transition Recovering -> Ready"
```

---

## 5. Process & Data Ownership Matrix

| 데이터 / 상태 자산 | 유일 권위 소유자 (SoT) | 클라이언트(`gantry-cli` / `gantry-desktop`) 접근 방식 | 비고 및 불변량 |
|---|---|---|---|
| **Harness / Graph 구성 파일** | **Filesystem + Git** (`ADR-0005`) | IPC `PlatformApi` Query/ChangeGovernance 경유 (WebView 직접 쓰기 금지) | `gantry-daemon`만 Atomic Apply 및 파생 인덱스 갱신 수행 |
| **SQLite 런타임 DB (`runtime.db`)** | **`gantry-daemon` 1개** (`ADR-0009`) | IPC 전용 (직접 `SQLITE_OPEN_READ_WRITE` 및 `READ_ONLY` **모두 금지**) | `OQ-M05-04`: Phase B에 `--offline-readonly` 직접 조회 모드 없음 |
| **OS Keychain 비밀 (`secret_ref`)** | **OS Credential Manager / Env** (Mission 06) | 접근 불가 (`secret_ref` 메타 문자열만 조회) | 평문 비밀은 절대 IPC/DB/로그/이벤트에 포함하지 않음 |
| **256-bit `session_token`** | **`gantry-daemon` 생성 / 보호 세션 파일** | 핸드셰이크 전달용 읽기만 허용 | 비밀 물질 취급: 로그·진단·오류·DB·`runtime.json` 노출 절대 금지 |
| **Execution Locks (`execution_locks`)** | **SQLite + 데몬 하트비트 루프** | 직접 소유 불가 (`owner_id` = 데몬 인스턴스/워커) | 클라이언트 파이프 해제 시에도 락 유지; 갱신 실패 시 Fail-Closed |
| **영속 이벤트 스트림 (`event_stream`)** | **SQLite (`event_seq: i64`)** | IPC `SubscribeEvents` / `poll_event_stream` | Tauri 창 종료 시 삭제/중단 없음; Bounded Hub는 알림 최적화 전용 |
| **실행 워커 & 취소 토큰** | **`gantry-daemon` 프로세스 메모리** | IPC `CancelMission` / `CancelGraphRun`으로 제어 | 데몬 종료 시 메모리 태스크는 소멸하며 DB 상태만 생존 |
| **UI 뷰 모델 캐시 (`last_seen_seq`)** | **클라이언트 메모리** | 로컬 UI 렌더링 전용 | 재연결, 갭, `SnapshotResyncRequired` 시 항상 서버 스냅샷으로 재동기화 |

---

## 6. Lock Hierarchy, Lease Heartbeat & Concurrency Invariants

### 6.1 전역 4단계 락 획득 순서 (`ADR-0009` §2, `OQ-M05-05`)
모든 다중 락 경로는 반드시 아래 오름차순 총순서(Total Order)를 따라야 한다. 하위 레벨 락을 보유한 상태에서 상위 레벨 락을 획득하는 것은 금지된다.

1. **`Level 1`: `system:engine:singleton`** — 데몬 부트 시 획득, 생존 중 상시 하트비트 유지.
2. **`Level 2`: `project:{project_id}:harness`** — Harness 스캔·인덱스·Atomic Apply·Change 적용 복구 시 보유.
3. **`Level 3`: `mission:{mission_id}`** — `MissionLockGuard` (Mission 상태 전이, Task 관리, Task-linked GraphRun 시작·재개·취소·거부 직렬화).
4. **`Level 4`: `run:{run_id}` (다중 Run 시 `run_id` 사전순 오름차순)** — `GraphRunLockGuard` (단독 또는 Task-linked GraphRun 구동·복구·재개·취소·거부, `cancel_mission` Step A/B/C 직전 all-or-nothing 선획득).

> **Fail-Closed 불변 원칙**: 요구되는 락의 획득이나 소유권 검증에 실패하면 어떤 실행, 취소, 또는 관련 상태 변이도 진행해서는 안 된다.

### 6.2 비약화(Non-Weakening) Lease 하트비트 계약
- `system:engine:singleton`은 **TTL `30s` / Heartbeat `10s`** 로 유지한다.
- `project:*:harness`, `mission:*`, `run:*`는 기존 **`120s` TTL** 계약을 유지하면서, 장기 워커가 **`30s` 주기**로 신규 `StoragePort::renew_execution_lock(key, owner_id, fencing_token, ttl_secs)`를 호출한다.
- **불변 조건**: `owner_id`와 `fencing_token` 정체성을 그대로 검증(`WHERE resource_key = ?1 AND owner_id = ?2 AND fencing_token = ?3 AND expires_at >= now`)하며 기존 펜싱 계약을 절대 약화시키지 않는다.
- 갱신 실패(0행 갱신, 불일치, DB 오류) 또는 갱신 상태 불확실 시 즉시 **Fail-Closed**로 해당 실행을 중단한다.

### 6.3 `RS02-AUDIT-01` 락 정렬 작업 항목 (`OQ-M05-05` — Phase B-3 포함 확정)
별도 승인될 Phase B-3 범위에서 기존 `RS02-AUDIT-01` 회귀 테스트 커버리지를 유지한 채 다음 3가지 락 정렬을 모두 반영한다.

1. **`start_graph_run(task_id=...)`**:
   - Task에 연결된(`task_id = Some(...)`) `GraphRun`은 `run:{run_id}` 락을 획득하기 **전에** 부모 `mission:{mission_id}` 락으로 생성을 직렬화한다.
   - Mission/Task 관계를 검증하고 종단 상태 또는 시작 불가능 상태의 Mission에서는 생성을 거부한다.
   - `task_id = NULL`인 단독 Graph Studio 실행은 독립적으로 유지되며 Mission 락을 획득하지 않는다. Mission 취소와 경합해 task-linked orphan을 생성해서는 안 된다.
2. **`resume_graph_run`**:
   - 상태 전이, Gate Node 상태 갱신, Journal 기록, Checkpoint 기록, 또는 실행 메타데이터 변이 **이전에** 정규 순서로 부모 `mission:{mission_id}` 락(task-linked 시)과 `run:{run_id}` 락을 선획득한다.
   - 특히 `WaitingApproval` 게이트 상태 갱신이나 `"InterventionResolved"` 저널 엔트리가 `run:{run_id}` 락 소유권 확보보다 앞서서는 안 된다.
3. **`cancel_graph_run` 및 `deny_approval`**:
   - task-linked 취소/거부 변이는 GraphRun·Node·승인 관련 실행 상태를 변경하기 **전에** (해당 시) 부모 `mission:{mission_id}` 락 → `run:{run_id}` 락 순으로 직렬화한다.
   - 승인 거부 결정(`approval_decisions`) 영속화는 `resume_graph_run` 또는 `cancel_mission`과 경합하지 않도록 조율한다.

---

## 7. IPC Security Model & Threat Model (`mission.md` §3.8 & `phase-a-approval.md` §3)

| 위협 시나리오 | 공격 경로 및 영향 | 통제 메커니즘 (Control) | Fail-Closed 동작 |
|---|---|---|---|
| **타 로컬 Windows 사용자 접근** | 동일 머신의 다른 계정이 Named Pipe에 접속 시도 | Pipe 생성 시 SDDL DACL로 현재 사용자 SID만 허용(`Everyone`/`ANONYMOUS` 배제) **+ Pre-Handshake OS Client User SID 검증** | 커널 `ERROR_ACCESS_DENIED` + 서버 Pre-Handshake 연결 즉시 차단 |
| **원격 네트워크/SMB 접근** | UNC 경로(`\\host\pipe\...`)를 통한 외부 접속 시도 | `PIPE_REJECT_REMOTE_CLIENTS` 플래그 + SDDL `NETWORK(NU)` 명시 거부 | 커널 수준 즉시 거부 |
| **Endpoint Squatting / Spoofing** | 악성 프로세스가 먼저 `\\.\pipe\gantry-engine-{hash}`를 생성해 트래픽 가로채기 | 서버 첫 인스턴스 생성 시 `FILE_FLAG_FIRST_PIPE_INSTANCE` 필수 적용 + OS Named Mutex + `.token` 검증 | 파이프 선점 감지 시 즉시 기동 중단(`PIPE_ENDPOINT_CONFLICT`) |
| **동일 사용자 내 비인가 프로세스** | 같은 계정의 타 프로세스가 오형식 JSON·무단 Command 전송 | Pre-Handshake PID/프로세스 정체성 평가 + 사용자 ACL 보호 파일 **256-bit `session_token`** 상수 시간 검증 + Actor 사칭 거부 | OS 검증 또는 핸드셰이크 실패 시 즉시 Disconnect |
| **256-bit `session_token` 유출** | 로그·진단 번들·에러 메시지·`runtime.json`을 통한 토큰 탈취 | 토큰을 비밀 물질로 지정: 보호된 토큰 파일 외 평문 저장 금지, 로그/진단/`AppError`/`event_stream` 출력 금지 | Redaction 및 직렬화 차단 |
| **메시지 크기 고갈 / 요청 플러드** | 초대형 길이 프리픽스 또는 무수한 동시 파이프 연결로 OOM/DoS 유발 | `MAX_HANDSHAKE_FRAME = 64 KiB`, `MAX_FRAME = 4 MiB`, `MAX_CONCURRENT_CONNECTIONS = 64`, `HANDSHAKE_TIMEOUT = 2s` | 헤더 길이 초과 즉시 할당 없이 소켓 종료 |
| **Path Traversal / Profile Confusion** | `--profile ..\..\victim` 또는 상대 경로로 타 DB/파이프 혼동 | 프로필명 regex `^[a-z0-9][a-z0-9_-]{0,31}$` + Windows Canonical Path + `profile_hash` 해시 파이프명 | 유효성 실패 시 기동/접속 거부 |
| **API Key 등 Secret 유출** | Mission 06 자격증명이 IPC 요청·응답·이벤트·오류·로그로 노출 | `secret_ref` 간접 참조만 IPC 통과, OS Keychain 해석은 `gantry-daemon` 내부 한정, Redaction 필터 | 비밀 패턴 탐지 시 `[REDACTED]` 치환 |
| **무단 Mission / Harness / Tool 실행** | WebView/CLI가 승인·정책 게이트를 우회하려는 시도 | Tauri WebView는 직접 IPC/DB/FS 접근 불가, 모든 실행은 `gantry-daemon` 내 `PlatformApp` 게이트 통과 | `PolicyViolation` / `StaleHashConflict` 차단 |

---

## 8. Failure Mode & Fail-Closed Matrix (`mission.md` §§3.5–3.7, `OQ-M05-02`)

| 장애 / 경계 상황 | 탐지 방법 | 상태 전이 & 영속 처리 | 사용자/클라이언트 오류 계약 | 복구 조치 |
|---|---|---|---|---|
| **SQLite DB 손상 또는 파일 접근 불가** | `open_connection` 실패 또는 `PRAGMA quick_check != "ok"` | `Starting -> FailedClosed` | `STORAGE_CORRUPT_OR_UNAVAILABLE` | `.runtime.json` 미생성, 수동 점검 안내 후 종료 |
| **Stale / 오형식 `.runtime.json` 또는 Pipe** | `EngineHealth` 실패 + OS PID 비활성 + Mutex 미보유 | Stale 아티팩트 제거 후 신규 `gantry-daemon` 기동 | 일시 `ENGINE_STALE_ENDPOINT` | Pipe 선점(`FIRST_PIPE_INSTANCE` 실패) 시 `PIPE_ENDPOINT_CONFLICT` 중단 |
| **Lock 소유권 불확실성 / 갱신 실패** | 이전 `pid` 생존 의심 또는 `renew_execution_lock` 0행/오류 | 해당 워커 즉시 중단, `Recovering` 시 자동 인수 거부 | `LOCK_OWNERSHIP_UNCERTAIN` / `LockConflict` | 이전 소유자 종료 확인 후 수동 점검/재기동 |
| **Drain 30s 초과 또는 정지 불확실성 (`OQ-M05-02`)** | `--drain --timeout 30s` 내 안전 경계/락 해제 미입증 | **`Draining -> Ready` 복귀 (종료 중단)**, 강제 종료 금지 | `ABORT_SHUTDOWN_UNCERTAIN` | 데몬 생존 유지; 진행 작업 완료/명시 일시정지 후 재시도 |
| **중단된 비멱등 Tool 부작용 (`M03-HARDEN-01`)** | Journal 꼬리가 `ToolStarted` 상태이고 `ToolCompleted` 부재 (`is_idempotent = false`) | **`NeedsIntervention` 전환** (`RecoveryRequiredDetected` 발행) | `NEEDS_INTERVENTION` | **자동 재시도 금지**, 사용자 검수 후 명시적 재개/취소 |
| **Journal / Checkpoint 해시 불일치** | `execution_journal.prev_hash` 또는 Checkpoint `state_digest` 검증 실패 | 해당 Mission/Run `NeedsIntervention` 격리 | `JOURNAL_INTEGRITY_VIOLATION` | 자동 재개 차단, 감사 기록 후 운영자 개입 요구 |
| **미지원 프로토콜 버전 / OS 신원 불일치** | `protocol_version.major` 불일치 또는 OS SID/PID 검증 실패 | 연결 수락 불가(서버 상태 불변) | `UNSUPPORTED_PROTOCOL_VERSION` / 즉시 차단 | 호환 클라이언트 및 정상 사용자 세션으로 재접속 |
| **구독자 큐 Overflow 또는 Sequence Gap** | 인메모리 큐(256건) 포화 또는 `event_seq` 연속성 갭 감지 | 해당 구독자 연결만 `SnapshotResyncRequired` 송신 후 종료 | `SNAPSHOT_RESYNC_REQUIRED` | Snapshot Query + `poll_event_stream` 재조회 후 `after_seq` 재구독 |
| **활성 작업 중 기본 Shutdown 요청 (`OQ-M05-02`)** | 비정지 실행/Tool/복구/종료차단 작업 1건 이상 존재 | `Ready` 유지(거부) | `ENGINE_BUSY_ACTIVE_WORK` | `--drain --timeout 30s` 사용 안내 |
| **Idle 15분 도달 (Auto-Spawn 데몬, `OQ-M05-03`)** | 클라이언트 0명 + 엔진 비활동 15분 + 안전 확인 통과 | `Ready -> Draining -> Stopped` (영속 `WaitingApproval`/`Paused` 유지) | 정상 종료 (다음 클라이언트 실행 시 Auto-Spawn) | 연결/엔진 활동 시 타이머 리셋; 문서화 설정 계약만 허용 |
| **클라이언트 파이프 연결 단절** | Read EOF / `ERROR_BROKEN_PIPE` | 구독자 핸들만 제거; 워커/Lock/DB 실행 유지 | 클라이언트 재연결 시 `idempotency_key` 또는 `SubscribeEvents`로 복구 | 취소로 해석하지 않음 |

---

## 9. Phased Implementation Plan & Acceptance Criteria (별도 구현 명세/승인 후 Phase B 착수)

> 본 문서는 **Phase A 설계 승인 결과**를 기록하며, 아래 Phase B 실행에는 **별도의 구현 명세, 범위 승인, 단계별(Gate-by-Gate) 실행 승인**이 필요하다 (`phase-a-approval.md` §6).

| 단계 | 범위 | 주요 변경 대상 (예정) | 수용 기준 (Acceptance Criteria) |
|---|---|---|---|
| **Phase B-1: IPC 계약 & Storage 하트비트** | `gantry-app::ipc` Envelope/Codec/Client/Server, `StoragePort::renew_execution_lock` (기존 펜싱/소유자 정체성 불약화) | `crates/gantry-app`, `crates/gantry-storage` | Frame bounds·버전 협상·`renew_execution_lock` 불일치/실패 시 Fail-Closed 단위 테스트 통과 |
| **Phase B-2: Windows Transport & `apps/daemon`** | `apps/daemon`(`gantry-daemon.exe` 얇은 엔트리포인트), Windows Named Pipe(SDDL, `FIRST_PIPE_INSTANCE`, Pre-Handshake OS SID/PID), Named Mutex, 256-bit 비밀 Token, `gantry engine start/status/stop`, 9단계 부트 복구, Refuse + 30s Drain(Abort, `--force-stop` 제외), 15m Idle TTL, Hybrid Event Hub | `Cargo.toml`(thin `apps/daemon`), `crates/gantry-adapters`, `apps/daemon`, `apps/cli` | 동시 Auto-Spawn 경합, 타 사용자 ACL & OS SID/PID 차단, 토큰 비노출, 30s Drain Timeout Abort, 비멱등 Tool 크래시→`NeedsIntervention` 테스트 통과 |
| **Phase B-3: `RS02-AUDIT-01` 락 정렬 & Client Cutover** | `OQ-M05-05` 3건(`start_graph_run(task_id=...)`, `resume_graph_run`, `cancel_graph_run`/`deny_approval` 락 정렬), `gantry-cli`와 `gantry-desktop` `LocalIpcClient` 전환(`--offline-readonly` 미포함), `LoopWorkspace` Event Reconnect/Gap Resync | `crates/gantry-app`, `apps/cli`, `apps/desktop/src-tauri`, `apps/desktop/ui` | CLI/Desktop 직접 DB 오픈 0건 검증, `RS02-AUDIT-01` 기존+신규 동시성 회귀 통과, 창 닫기 후 Run 지속 & 재연결 E2E 통과 |
| **Phase B-4: 통합 안정성 & 배압 검증** | Slow Client Queue Overflow & Sequence Gap Resync, 다중 프로필 `--db` 병렬 `gantry-daemon`, 15m Idle TTL(문서화 설정 계약만) 검증 | `crates/gantry-storage/tests/*`, CLI/UI E2E | 전체 Rust 테스트 + Vitest + Windows 파이프 보안/크래시/드레인 회귀 100% 통과 |
