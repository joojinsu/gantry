# Engineering Platform — System Architecture

- Document ID: EP-ARCH-001
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0001`, `ADR-0002`, `ADR-0003`, `ADR-0005`, `ADR-0006`

---

## 1. 시스템 개요

Engineering Platform은 개발자가 로컬 워크스테이션에서 여러 소프트웨어 프로젝트를 등록하고, 프로젝트별 규칙(Harness)을 관리하며, AI Agent 및 개발 도구를 결합한 엔지니어링 작업(Engineering Loop + Graph Runtime)을 통제된 방식으로 실행·검증·복구하는 통합 플랫폼이다.

시스템은 다음 4개 핵심 구조 축으로 구성된다.

1. **Dual Interface Shell (`gantry-cli`, `gantry-desktop`)**: 사용자와 상호작용하는 얇은 프레젠테이션 계층.
2. **Unified Application & Runtime Core (`gantry-app`, `gantry-loop`, `gantry-graph`, `gantry-harness`, `gantry-domain`)**: 모든 업무 로직, 정책 평가, 실행 제어, 상태 전이, 복구를 담당하는 Rust 코어.
3. **Dual Source of Truth Storage**:
   - **Filesystem / Git**: Project Harness 구성 파일, Graph Definition 파일, 대상 프로젝트 소스 코드.
   - **SQLite (WAL)**: 프로젝트 레지스트리, Harness 인덱스 캐시, Mission/Task/Run 상태, Checkpoint, Append-Only Journal, Execution Lock, Approval, Audit Log.
4. **External Integrations via Adapters (`gantry-adapters`)**: LLM/Agent Provider API, 로컬 개발 도구(컴파일러, 린터, 테스트 러너, Git CLI), OS Keychain.

---

## 2. Diagram 1 — System Context

```mermaid
flowchart TB
    User["Developer / Operator"]
    CLI["Engineering Platform CLI\n(gantry-cli / Rust)"]
    GUI["Engineering Platform Desktop GUI\n(gantry-desktop / Tauri 2 + React + TS)"]
    Core["Engineering Platform Core & Engine\n(Rust: Harness + Loop + Graph + Governance)"]
    GitFS["Project Workspaces & Harness Files\n(Local Filesystem + Git)"]
    SQLite["SQLite Runtime Database\n(WAL Mode, Single Local DB)"]
    LLM["AI Model / Agent Providers\n(External API or Local LLM)"]
    Tools["Local Dev Tools & Validators\n(cargo, git, test runners, linters)"]
    Keychain["OS Secret Store / Env\n(Keychain / Credential Manager)"]

    User -->|"Commands, Scripts, CI"| CLI
    User -->|"Visual Editing, Diff, Approval, Monitor"| GUI
    CLI -->|"PlatformApi (In-Process / Local IPC)"| Core
    GUI -->|"Tauri IPC -> PlatformApi"| Core
    Core -->|"Read/Validate/Atomic Apply Config"| GitFS
    Core -->|"Transactions, Journal, Locks, Audit"| SQLite
    Core -->|"Model Adapter (Prompt / Structured Output)"| LLM
    Core -->|"Sandboxed Tool Adapter (Timeout/Policy)"| Tools
    Core -->|"Resolve Secret Refs"| Keychain
```

---

## 3. 프로세스 및 컨테이너 아키텍처 (Execution Model)

실행 모델의 상세 비교와 결정 근거는 `docs/decisions/ADR-0003-engine-process-model.md`에 기록한다. 핵심 결정은 **Library Core + 선택적 Local Engine Process Hybrid**다.

### 3.1 두 가지 실행 모드, 하나의 계약

| 실행 모드 | 사용 시나리오 | 동작 방식 |
|---|---|---|
| **Embedded In-Process Mode** | 단발성 CLI 명령(`harness validate`, `project list`, 오프라인 조회), 자동화 테스트, 초기 Milestone 1 개발 | `gantry-cli` 또는 `gantry-desktop` Rust 프로세스가 `gantry-app` 라이브러리를 직접 호출하고 SQLite(WAL + Execution Lock)에 접근 |
| **Local Engine Process Mode (`gantry-engine` daemon)** | GUI 종료 후에도 장기 실행(Long-running Loop/Graph) 유지, CLI와 GUI 동시 접속 시 실시간 이벤트 팬아웃 및 단일 쓰기 직렬화 | 로컬 백그라운드 프로세스(`gantry engine serve`)가 `gantry-app` 코어를 호스팅하고 Unix Domain Socket(macOS/Linux) 또는 Named Pipe(Windows)로 로컬 IPC 제공 |

### 3.2 왜 Hybrid 모델인가?

- **단일 코어 재사용**: `gantry-app`은 IPC 전송 계층을 모르는 순수 Rust 라이브러리(`PlatformApi` trait)로 작성되므로 테스트가 빠르고 결정론적이다.
- **단계적 복잡도 통제**: 초기 구현에서는 Embedded 모드로 빠르게 핵심 기능(Harness, Loop, Graph, SQLite, Recovery)을 검증하고, 장기 실행·동시 실시간 구독이 필요한 시점에 동일한 `PlatformApi` 위에 `LocalIpcServer`/`LocalIpcClient` 어댑터만 얹는다.
- **SQLite 쓰기 경합 완화**: Local Engine Process 모드에서는 단일 엔진 프로세스가 SQLite 쓰기 경로를 직렬화하고 메모리 내 이벤트 브로드캐스터를 운영하므로 `SQLITE_BUSY` 경합과 폴링 비용을 크게 줄인다.
- **GUI 생존성 분리**: 사용자가 Desktop GUI 창을 닫더라도 Local Engine Process에서 실행 중인 Graph Run은 중단되지 않으며, 재접속 시 SQLite Journal/Event 시퀀스 커서로 상태를 즉시 복원한다.

---

## 4. Diagram 2 — Container / Process Architecture

```mermaid
flowchart LR
    subgraph ClientLayer["Client Processes"]
        CLIProc["gantry-cli Process\n(Rust Binary)"]
        subgraph DesktopProc["gantry-desktop Process (Tauri 2)"]
            WebView["WebView UI\n(React + TypeScript)\nUntrusted Presentation"]
            TauriHost["Tauri Rust Backend\n(Thin IPC Bridge)\nZero Business Logic"]
            WebView <-->|"Tauri invoke / events"| TauriHost
        end
    end

    subgraph Transport["Transport-Neutral Application Contract (gantry-app)"]
        ApiTrait["PlatformApi Trait\n(Command / Query / EventStream)"]
        InProc["InProcessAdapter\n(Direct Rust Call)"]
        IpcClient["LocalIpcClient\n(UDS / Windows Named Pipe)"]
    end

    subgraph EngineProc["Optional Local Engine Process (gantry engine)"]
        IpcServer["LocalIpcServer\n(Auth Token + Local Socket)"]
        AppSvc["Application Services\n(Governance, Approval, Recovery)"]
        HarnessEng["Harness Engine\n(gantry-harness)"]
        LoopEng["Engineering Loop\n(gantry-loop)"]
        GraphEng["Graph Runtime\n(gantry-graph)"]
        EventBus["In-Process Event Hub\n(Sequenced Broadcast)"]
        Adapters["Infrastructure Adapters\n(gantry-adapters: FS/Git/LLM/Tools)"]
        Storage["SQLite Storage Engine\n(gantry-storage: WAL + Locks + Journal)"]
    end

    subgraph Persistence["Local Persistence & External Systems"]
        DB[("SQLite DB\nruntime.db")]
        WorkspaceFS["Project Files & Harness\n(Filesystem + Git)"]
        Ext["LLM APIs / Local CLI Tools"]
    end

    CLIProc --> ApiTrait
    TauriHost --> ApiTrait
    ApiTrait --> InProc
    ApiTrait --> IpcClient
    InProc -.->|"Embedded Mode (Single-Shot / Tests)"| AppSvc
    IpcClient <-->|"JSON-RPC / Framed Msg over Local IPC"| IpcServer
    IpcServer --> AppSvc
    AppSvc --> HarnessEng
    AppSvc --> LoopEng
    LoopEng --> GraphEng
    AppSvc --> EventBus
    LoopEng --> EventBus
    GraphEng --> EventBus
    HarnessEng --> Adapters
    GraphEng --> Adapters
    AppSvc --> Storage
    LoopEng --> Storage
    GraphEng --> Storage
    Storage --> DB
    Adapters --> WorkspaceFS
    Adapters --> Ext
```

---

## 5. 핵심 3계층 상호작용 (Harness → Loop → Graph)

세 계층은 단방향 상위 오케스트레이션과 명확한 계약 인터페이스로 상호작용한다.

1. **Project Harness → Engineering Loop**:
   - Loop가 Mission을 시작하면 `gantry-harness`로부터 해당 프로젝트의 **고정된(Pinned) Harness Snapshot**(적용 Skill, Policy, Validator 목록, Path Rules, Adapter 설정, 해시 다이제스트)을 조회한다.
   - Loop의 Analysis/Planning 단계는 Harness의 참조 문서와 정책을 컨텍스트로 사용하고, Validation 단계는 Harness가 선언한 Validator들을 실행 대상으로 바인딩한다.
2. **Engineering Loop → Graph Runtime**:
   - Loop는 각 단계(또는 전체 실행 계획)를 실행 가능한 **Graph Run Request**(버전 고정된 `GraphDefinition`, 입력 파라미터, 권한 스코프, 취소 토큰, 부모 Mission/Task ID)로 변환해 `gantry-graph`에 위임한다.
   - Loop는 개별 노드 스케줄링·병렬 팬아웃·체크포인트 직렬화를 직접 구현하지 않고, `gantry-graph`가 반환하는 구조화된 실행 결과(출력 아티팩트, 검증 결과, 실패 분류, 트레이스 ID)를 받아 평가(Evaluation)와 재시도(Retry)/완료(Completion)를 결정한다.
3. **Graph Runtime → Governance / Harness Policies**:
   - Graph 내부의 Agent 노드나 Tool 노드가 파일 변경이나 외부 명령을 요청할 때, `gantry-graph`는 Harness Policy에서 도출된 **Path Policy / Tool Permission / Approval Gate**를 매 실행 전에 강제한다.

---

## 6. 품질 속성 및 비기능 아키텍처 전략

| 품질 속성 | 아키텍처 대응 전략 |
|---|---|
| **동시성 및 정합성** | SQLite WAL 모드 + 단일 쓰기 직렬화(Engine Process 우선, Embedded 시 Lease Lock + `busy_timeout` + 낙관적 버전 검사) |
| **장기 실행 및 취소** | 모든 Run은 Cooperative `CancellationToken`과 단계별 Timeout을 보유하며, 취소 요청은 SQLite에 영속화되어 재시작 후에도 취소 의도가 유지됨 |
| **장애 복구 (Crash Recovery)** | Write-Ahead 방식의 Execution Journal + 노드 경계 Checkpoint + Lease Heartbeat 만료 감지(`Stale Execution Detection`) |
| **보안 및 무결성** | Tauri WebView 비신뢰 경계, 경로 정규화 및 보호 경로 차단, AI 변경의 해시 바인딩 승인, Temp-file + fsync + atomic rename 적용 |
| **확장성** | Agent Provider, Tool, Project/Language/Framework/DB Adapter를 Trait + 선언적 Manifest로 분리하여 초기 모놀리스 코어를 건드리지 않고 확장 |
| **관측성 및 감사** | 모든 Command에 `correlation_id` 및 `actor(cli/gui/agent)` 부여, 불변 `audit_events` 및 `execution_journal` 기록 |
