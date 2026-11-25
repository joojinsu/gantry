# Engineering Platform — Component Boundaries & Workspace Design

- Document ID: EP-ARCH-002
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0001`, `ADR-0002`, `ADR-0003`, `ADR-0006`

---

## 1. 아키텍처 레이어 및 의존성 규칙

플랫폼은 Clean / Hexagonal Architecture 원칙을 따르며, 의존성은 항상 **외부(Interface/Infrastructure) → 내부(Application → Domain)** 방향으로만 흐른다.

| 레이어 | 책임 | 금지되는 의존성 |
|---|---|---|
| **Core Domain (`gantry-domain`)** | 핵심 엔티티, 값 객체, 상태 전이 규칙, 불변성 검증, 저장소/어댑터 Port Trait, 도메인 에러 | SQLite, 파일시스템 I/O, 네트워크, Tauri, CLI 파서, 특정 LLM SDK |
| **Feature Engines (`gantry-harness`, `gantry-graph`, `gantry-loop`)** | Harness 해석/Diff/검증, Graph 스케줄링/실행, Engineering Loop 상태 오케스트레이션 | UI 프레임워크, CLI 인자 구조, 구체 SQLite 쿼리(Port Trait 경유) |
| **Application (`gantry-app`)** | 유스케이스 조율, `PlatformApi`(Command/Query/Event), Approval Gate·Lock·Recovery 통합, 로컬 IPC 서버/클라이언트 | React/DOM, Tauri WebView 타입, 구체 프로젝트 언어 구현 |
| **Infrastructure & Adapters (`gantry-storage`, `gantry-adapters`)** | SQLite 스키마/마이그레이션/리포지토리, FS/Git I/O, Tool 프로세스 실행기, Agent Provider 클라이언트, 프로젝트 어댑터 | 비즈니스 상태 전이 결정, 승인 정책 우회 |
| **Interfaces (`gantry-cli`, `gantry-desktop`)** | CLI 명령/포맷터, Tauri Command/Event 브리지, React 상태/시각화 | 직접 DB 접근, 직접 파일 적용, 정책/검증/상태 전이 중복 구현 |

---

## 2. Harness / Loop / Graph 책임 경계 매트릭스

세 핵심 하위 시스템 간 중복 구현과 책임 침범을 원천 차단하기 위해 소유권을 명확히 구분한다.

| 관심사 | `gantry-harness` | `gantry-loop` | `gantry-graph` |
|---|---|---|---|
| **핵심 질문** | "이 프로젝트의 규칙·지식·도구·검증 정의는 무엇인가?" | "이 엔지니어링 목표를 어떤 단계로 달성하고 종료할 것인가?" | "실행 노드 그래프를 어떻게 스케줄링·실행·추적·복구할 것인가?" |
| **소유 개념** | Harness Manifest, Skill, Policy, Validator Spec, RefDoc, Adapter Config, Change Plan/Diff/Apply | Mission, Task, Loop Phase(`Analysis..Completion`), Retry Policy, Acceptance Evaluation | Graph Definition, Node, Edge, Execution Context, Control Flow, Step State, Agent/Tool Invocation, Trace |
| **비소유(금지) 영역** | Mission 재시도 결정, Graph 병렬 스케줄링 | 개별 Tool 프로세스 실행, 노드 간 DAG/병렬 스케줄링 | 프로젝트 정책 원본 관리, Mission 최종 수용 판정 |
| **상호작용 계약** | 불변 `HarnessSnapshot` 및 `ChangePlan` 제공 | `HarnessSnapshot`을 읽어 `GraphRunRequest` 생성 및 `GraphRunResult` 평가 | `GraphRunRequest`를 정책/승인 훅과 함께 실행하고 `GraphRunResult` + `Checkpoint` 반환 |

---

## 3. Rust Workspace 및 Crate 경계 제안

초기 버전의 빌드 시간과 인지 복잡도를 통제하기 위해 과도한 마이크로-크레이트 분리를 피하고, **7개 코어/인프라 Crate + 2개 인터페이스 Crate**의 총 9개 Crate로 시작한다. *(공식 Crate 접두어 `gantry-*`는 `OD-002` 사용자 승인 확정, 2026-11-25)*

```text
workspace/
├── Cargo.toml                  # Workspace root (Mission 01+에서 생성)
├── crates/
│   ├── gantry-domain/              # 순수 도메인 모델, 상태 기계, Port Traits, 에러 타입
│   ├── gantry-harness/             # Harness 로딩, SemVer/의존성/충돌 검증, Change Plan/Diff/Atomic Apply
│   ├── gantry-graph/               # Graph Definition 파서/검증기, 실행 스케줄러, Agent/Tool 레지스트리 계약
│   ├── gantry-loop/                # Engineering Loop 오케스트레이터 (Mission/Task 생명주기)
│   ├── gantry-storage/             # SQLite WAL, Migrations, Repository 구현, Lock/Journal/Checkpoint/Audit
│   ├── gantry-adapters/            # FS/Git, Process/Tool Sandbox, LLM Provider, Project/Lang/DB Adapters
│   ├── gantry-app/                 # 통합 Application API (Command/Query/Event), Approval/Recovery 조율, Local IPC
│   └── gantry-cli/                 # Rust CLI 바이너리 (사용자 CLI + `engine serve` 로컬 데몬 진입점)
└── apps/
    └── gantry-desktop/             # Desktop GUI 앱
        ├── src-tauri/          # Tauri 2 Rust 쉘 (gantry-app 호출 브리지 전용)
        └── ui/                 # React + TypeScript 프론트엔드
```

### 3.1 초기 모듈 분리 vs 향후 확장 경계

| 영역 | 초기 버전(Phase 1~3) 배치 | 향후 확장 시 분리 가능 경계 |
|---|---|---|
| **Project / Language / Framework / DB Adapters** | `gantry-adapters::project::*` 모듈 + 선언적 YAML/TOML 매니페스트 | 어댑터 증가 시 `gantry-adapter-rust`, `gantry-adapter-node` 등 별도 Crate 또는 플러그인 레지스트리로 분리 |
| **Agent / LLM Providers** | `gantry-adapters::agent::*` (`AgentProvider` Trait 구현) | Provider SDK 의존성이 커지면 `gantry-provider-*` Crate 분리 |
| **Local Engine IPC** | `gantry-app::ipc` 모듈 + `gantry-cli`의 `engine` 서브커맨드 | 필요 시 독립 바이너리 `gantry-engine` Crate로 추출(계약 변경 없음) |
| **Shared UI DTO Schema** | `gantry-app::dto` (Serde JSON + TypeScript 타입 생성 지원) | `gantry-protocol` 독립 Crate로 추출하여 외부 클라이언트/플러그인 연동 지원 |

---

## 4. Diagram 3 — Component Dependency

```mermaid
flowchart TB
    CLI["gantry-cli\n(CLI Binary & Engine Daemon Host)"]
    DesktopUI["gantry-desktop / ui\n(React + TypeScript)"]
    DesktopTauri["gantry-desktop / src-tauri\n(Tauri 2 Thin Bridge)"]

    App["gantry-app\n(PlatformApi, UseCases, Governance,\nRecovery Coordinator, Local IPC)"]

    Loop["gantry-loop\n(Engineering Loop Orchestrator)"]
    Graph["gantry-graph\n(Graph Scheduler, Control Flow,\nAgent/Tool Contracts)"]
    Harness["gantry-harness\n(Manifest, Validator, Conflict Check,\nChange Plan/Diff/Apply)"]

    Storage["gantry-storage\n(SQLite WAL, Migrations,\nLock/Journal/Checkpoint/Audit)"]
    Adapters["gantry-adapters\n(FS/Git, Process Tools,\nLLM Providers, Project Adapters)"]

    Domain["gantry-domain\n(Pure Entities, State Machines,\nInvariants, Port Traits)"]

    DesktopUI -->|"Tauri IPC (DTO/Events)"| DesktopTauri
    DesktopTauri --> App
    CLI --> App

    App --> Loop
    App --> Graph
    App --> Harness
    App --> Storage
    App --> Adapters
    App --> Domain

    Loop --> Graph
    Loop --> Harness
    Loop --> Domain

    Graph --> Domain
    Harness --> Domain
    Storage --> Domain
    Adapters --> Domain
```

> **의존성 불변 규칙**:
> - `gantry-domain`은 워크스페이스 내 다른 어떤 Crate에도 의존하지 않는다.
> - `gantry-harness`, `gantry-graph`, `gantry-loop`는 `gantry-storage`나 `gantry-adapters`에 직접 의존하지 않고 `gantry-domain`의 Port Trait을 통해 주입받는다.
> - `gantry-app`이 Composition Root 역할을 수행하여 구체 `gantry-storage` 및 `gantry-adapters` 구현을 조립한다.

---

## 5. Graph Runtime 내부의 Agent 및 Tool 아키텍처 경계

`gantry-graph`는 실행 제어와 구체 AI/도구 구현을 분리하기 위해 두 개의 표준 어댑터 경계를 정의한다.

### 5.1 Agent Provider / Model Adapter 및 Lifecycle

- **Trait 계약 (`AgentProvider`)**: `capabilities()`, `invoke(AgentRequest, CancellationToken) -> AgentResponse | Stream<AgentChunk>`, `estimate_usage()`.
- **Model Adapter 분리**: OpenAI/Anthropic/Gemini/Local Ollama 등의 API 차이를 `gantry-adapters::agent`에 격리하고, `gantry-graph`는 표준화된 메시지·구조화 출력 스키마(JSON Schema)·토큰 사용량·오류 분류(RateLimit, TransientNetwork, AuthError, InvalidOutput)만 다룬다.
- **Agent Lifecycle**:
  1. `Prepared`: Harness 컨텍스트 + 입력 스키마 바인딩 + 비밀 마스킹 검증
  2. `Invoking`: 모델 호출(스트리밍 이벤트 발행, Timeout/Cancellation 감시)
  3. `StructuredParsing`: 출력 스키마 검증(불일치 시 정책에 따른 재시도 또는 실패 전이)
  4. `Completed / Failed / Cancelled`: 사용량·지연시간·해시된 입출력 메타데이터를 Trace/Journal에 기록

### 5.2 Tool Registry, Schema, Permission, Timeout, Audit

- **Tool Registry (`ToolRegistry`)**: 내장 도구(파일 읽기, Diff 생성, Git 상태 조회, Validator 실행)와 프로젝트 어댑터 도구를 `tool_id@version`으로 등록한다.
- **선언적 Schema**: 모든 Tool은 입력/출력 JSON Schema, 부작용 등급(`ReadOnly`, `WorkspaceWrite`, `ProcessExec`, `ExternalNetwork`), 멱등성 여부를 선언한다.
- **권한 및 승인 경계**:
  - `gantry-graph`는 Tool 실행 직전 `PermissionEvaluator`를 호출한다.
  - 허용 목록(Harness Policy + Graph Node Scope)에 없는 Tool이나 보호 경로 대상 쓰기는 즉시 거부(`PermissionDenied`)하거나 `ApprovalRequired` 상태로 일시 정지한다.
- **Timeout & Isolation**: 외부 프로세스 Tool은 작업 디렉터리 고정, 환경변수 화이트리스트(비밀 차단), stdout/stderr 크기 제한, 강제 종료(process tree kill) Timeout을 적용한다.
- **Audit**: 모든 Tool 호출은 `tool_id`, 인자 요약(비밀 redaction 적용), 종료 코드, 소요 시간, 생성/수정 파일 해시를 Audit 및 Execution Journal에 기록한다.
