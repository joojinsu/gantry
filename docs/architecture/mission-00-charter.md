# Mission 00 — Engineering Platform Architecture Charter

- Document ID: EP-ARCH-000
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0001`, `ADR-0002`, `ADR-0003`, `ADR-0004`, `ADR-0005`, `ADR-0006`

---

## 1. 목적 및 문서 범위

본 문서는 Rust + SQLite 기반 통합 **Engineering Platform**(작업 저장소명: `gantry`)의 최상위 아키텍처 기준선(Architecture Baseline)을 정의한다. 본 기준선은 Mission 01 이후의 모든 설계 세분화, Rust Workspace 구성, SQLite 스키마 구현, CLI/GUI 개발의 제약과 방향을 규정한다.

Mission 00은 **설계 및 문서화 전용(DESIGN + DOCUMENTATION ONLY)** 이며, 소스 코드·빌드 설정·데이터베이스·테스트·Git 기록 변경은 포함하지 않는다.

---

## 2. 제품 비전 및 비목표 (Vision & Non-Goals)

### 2.1 제품 비전

현대 소프트웨어 엔지니어링에서 AI 에이전트를 안전하고 재현 가능하게 활용하기 위해 다음 세 계층을 하나의 통합 플랫폼으로 결합한다.

1. **Project Harness**: 프로젝트별 아키텍처 규칙, 스킬(Skill), 정책(Policy), 검증기(Validator), 참조 문서를 선언적으로 관리하고 버전·호환성·변경 승인을 통제한다.
2. **Engineering Loop**: 요구사항 분석부터 계획, 실행, 검증, 평가, 재시도/완료까지 엔지니어링 작업(Mission/Task)의 전체 생명주기를 관리한다.
3. **Graph Runtime**: Agent 호출, Tool 실행, 분기, 병렬 처리, 제한적 반복, 체크포인트, 저널링 및 장애 복구를 결정론적 실행 제어 모델로 오케스트레이션한다.

플랫폼은 **CLI**와 **Desktop GUI**를 동등한 1급 인터페이스로 제공하며, 두 인터페이스는 동일한 Rust 기반 Application/Core 계약을 호출한다. 특히 GUI에서도 Harness의 탐색·직접 편집뿐 아니라 **AI 자연어 기반 변경 요청 → Plan → Impact Analysis → Diff → Validate → Approve → Atomic Apply → Audit** 전 과정을 안전하게 수행할 수 있어야 한다.

### 2.2 비목표 (Non-Goals — 초기 버전 제외 범위)

초기 아키텍처의 복잡도를 통제하고 핵심 가치에 집중하기 위해 다음 항목은 초기 버전(Phase 1~3)의 명시적 비목표로 둔다.

- **초기 단계 분산 마이크로서비스 / 멀티노드 클러스터링**: 단일 머신·로컬 우선(Local-First) 실행을 기본으로 하며, 네트워크 분산 오케스트레이션이나 외부 메시지 브로커(Kafka 등)는 초기 버전에 도입하지 않는다.
- **멀티테넌트 SaaS 웹 호스팅 / 원격 인증 서버**: 초기 플랫폼은 개발자 로컬 환경 및 팀 Git 저장소 워크플로에 최적화한다.
- **범용 IDE / 코드 에디터 대체**: Harness 파일·그래프·Diff 검토용 편집 UI는 제공하지만, VS Code/JetBrains 수준의 범용 LSP 코드 에디터를 재구현하지 않는다.
- **무제한 자율 코드 수정(Human-out-of-the-loop)**: 보호 대상 경로 및 AI가 제안한 Harness 변경은 반드시 승인 게이트와 무결성 검증을 통과해야 한다.
- **외부 RDBMS(PostgreSQL 등)의 초기 필수화**: 초기 런타임 저장소는 SQLite 단일 파일(WAL 모드)을 기준으로 하며, 저장소 추상화 경계(Port)만 유지한다.

---

## 3. 고정 제약 및 기본 후보

| 항목 | 방향 | 확정 상태 | 근거 및 참조 |
|---|---|---|---|
| 핵심 개발 언어 | **Rust** | 고정 제약 (사용자 지정) | `docs/PROJECT_CHARTER.md`, `ADR-0001` |
| 데이터베이스 | **SQLite** | 확정 (`OD-001` 승인) | 사용자 표현 `SqlLife`를 SQLite로 최종 확정 (`ADR-0001`, `approval-record.md`) |
| 인터페이스 | **CLI + Desktop GUI** | 고정 요구사항 | `docs/PROJECT_CHARTER.md`, `ADR-0002` |
| Desktop GUI 후보 | **Tauri 2 + React + TypeScript** | 기본 후보 (ADR 평가 완료) | `docs/PROJECT_CHARTER.md`, `ADR-0002` |
| 핵심 아키텍처 축 | **Project Harness → Engineering Loop → Graph Runtime** | 고정 제품 방향 | `docs/PROJECT_CHARTER.md` |
| 실행 프로세스 모델 | **Library Core + 선택적 Local Engine Process Hybrid** | 권장안 (ADR 제안) | `ADR-0003` |
| 데이터 소유권 | **파일/Git(구성) vs SQLite(런타임·운영)** | 권장안 (ADR 제안) | `ADR-0005` |
| 그래프 실행 모델 | **구조화 제어 흐름 그래프 (DAG + 조건/병렬 + 제한 루프)** | 권장안 (ADR 제안) | `ADR-0006` |

---

## 4. 핵심 아키텍처 원칙

1. **Core 독립성 (Interface-Agnostic Domain)**: Domain과 Application 계층은 CLI 인자 파싱, 터미널 출력, Tauri 런타임, React UI, SQLite 드라이버에 직접 의존하지 않는다.
2. **단일 계약 원칙 (Single Application Contract)**: CLI와 GUI는 동일한 `PlatformApi`(Command / Query / Event / Subscription) 계약을 사용하며, 업무 로직·검증 규칙·상태 전이를 인터페이스 계층에 중복 구현하지 않는다.
3. **명확한 책임 분리 (Harness vs Loop vs Graph)**:
   - Harness는 **"무엇이 규칙/지식/도구/검증인가"** (정적·선언적 구성 및 거버넌스)를 소유한다.
   - Loop는 **"어떤 엔지니어링 목표를 어떤 단계로 달성·평가하는가"** (Mission/Task 생명주기)를 소유한다.
   - Graph Runtime은 **"실행 단계(노드)를 어떻게 스케줄링·실행·추적·복구하는가"** (실행 엔진)를 소유한다.
4. **단일 진실 공급원 (Single Source of Truth)**: 구성 데이터(파일/Git)와 실행 데이터(SQLite)의 소유권을 엄격히 분리하여 이중 소유권 및 동기화 불일치를 방지한다.
5. **승인 우선 거버넌스 (Governance by Construction)**: AI의 파일 변경, 보호 경로 접근, 고위험 Tool 실행은 정책 평가·검증·해시 바인딩 승인·원자적 적용·감사 기록 없이는 실행할 수 없다.
6. **장애 전제 설계 (Failure-First Runtime)**: 장기 실행, 동시 CLI/GUI 접근, 사용자 취소, 프로세스 비정상 종료, Lock 만료를 예외가 아닌 정상 시나리오로 설계한다.
7. **점진적 확장성 (Modular Monolith First)**: 초기 버전은 단일 Rust Workspace 내 명확한 Crate 경계와 Trait 포트로 복잡도를 통제하되, 향후 Multi-Agent, 신규 Language/Framework Adapter, 신규 Tool, Local Engine Daemon 확장을 구조 변경 없이 수용한다.
8. **불변 의사결정 이력 (ADR & Append-Only History)**: 주요 설계 결정은 ADR로 기록하고 기존 결정을 덮어쓰지 않으며, 변경 시 후속 ADR로 대체(Supersede)한다.

---

## 5. 핵심 용어 정의 (Glossary)

| 용어 | 정의 |
|---|---|
| **Project** | 플랫폼에 등록되어 관리되는 대상 소프트웨어 저장소(워크스페이스 루트 경로, 어댑터 설정, Harness 바인딩 포함). |
| **Project Harness** | 특정 프로젝트에 적용되는 Skill, Policy, Validator, Reference Document, Adapter 설정의 버전 관리된 선언적 번들. |
| **Harness Change Request** | 사용자 직접 편집 또는 AI 자연어 요청으로 생성되는 Harness 변경 제안 단위. Plan, Impact, Diff, Validation, Approval, Apply 생명주기를 따른다. |
| **Engineering Loop** | 사용자/시스템 요청을 Mission과 Task로 분해하고 `Analysis → Planning → Execution → Validation → Evaluation → Retry/Completion` 순환으로 목표 달성 여부를 판정하는 상위 오케스트레이션 계층. |
| **Graph Definition** | 노드(Agent, Tool, Validator, Gate, Subgraph, Loop 등)와 엣지(순차, 조건 분기, 병렬 합류)로 정의된 버전 관리형 실행 청사진. |
| **Graph Run** | 특정 버전의 Graph Definition 스냅샷을 입력 컨텍스트와 함께 실제로 실행한 런타임 인스턴스. |
| **Approval Gate** | 보호 경로 수정, Harness AI 변경 적용, 고위험 Tool 호출 등을 실행하기 전에 명시적 승인(대상 해시·범위 바인딩)을 요구하는 제어 지점. |
| **Execution Lock (Lease)** | 동일 프로젝트/리소스/실행에 대한 충돌 쓰기 및 중복 실행을 방지하기 위해 SQLite에 기록되는 하트비트·펜싱 토큰 기반 임대 락. |
| **Execution Journal** | 실행 중 발생하는 상태 전이, 노드 입출력 메타데이터, 파일 적용 전후 해시, 승인 검증 결과를 순차 기록하는 Append-Only 로그. |
| **Checkpoint** | Graph Run 또는 Engineering Loop의 중단·장애 후 재개(Resume)를 위해 영속화하는 일관된 실행 상태 스냅샷. |

---

## 6. 아키텍처 문서 체계 (Document Map)

| 문서 | 역할 | 포함 필수 다이어그램 |
|---|---|---|
| `docs/architecture/mission-00-charter.md` | 최상위 비전, 비목표, 고정 제약, 원칙, 용어집 | — |
| `docs/architecture/system-architecture.md` | 전체 시스템 컨텍스트, 프로세스/컨테이너 구조, 실행 모델, 계층 상호작용 | 1. System Context<br>2. Container / Process Architecture |
| `docs/architecture/component-boundaries.md` | 레이어 의존 규칙, Rust Crate 경계, Harness/Loop/Graph 책임 분리, Agent/Tool 구조 | 3. Component Dependency |
| `docs/architecture/cli-gui-contract.md` | CLI·GUI 공유 Application API(Command/Query/Event/Subscription), 장기 실행/취소/재연결/동기화 | 4. CLI / GUI Application Flow |
| `docs/architecture/domain-and-data-model.md` | 구성 vs 런타임 SoT, Engineering Loop 및 Graph 도메인 모델, SQLite 논리 스키마 및 운영 전략 | 6. Engineering Loop Lifecycle<br>7. Graph Execution Lifecycle<br>9. SQLite Domain Relationship |
| `docs/architecture/governance-security-recovery.md` | 경로/실행/도구 권한, 승인 불변성, 파일 무결성·원자적 적용, Lock/Journal/Checkpoint/Recovery, 비밀 관리, Tauri 신뢰 경계 | 10. Execution Recovery Flow |
| `docs/architecture/harness-and-change-management.md` | Generic Harness + Adapter, Skill/Policy/Validator/RefDoc, 버전·충돌 검사, 파일/Git 관리, AI 자연어 변경 승인 흐름 | 5. Harness Structure<br>8. Harness Change Approval Lifecycle |
| `docs/architecture/gui-information-architecture.md` | Tauri 2 Desktop GUI 정보 구조, Harness Workspace, Graph Editor, Loop Monitor, Approval Center, Audit/Recovery UI | — |
| `docs/architecture/migration-roadmap.md` | 기존 Python Harness(Mission 30~33) 설계 재사용 매핑(미확인 항목 구분) 및 Mission 01+ 단계별 구현 로드맵 | — |

---

## 7. 기준선 확인 사항 및 미확인(UNVERIFIED) 전제

1. **저장소 정체성 확인**: 작업 루트 `C:\projects_ai\gantry`는 신규 Engineering Platform 문서 패키지만 포함한 깨끗한 저장소이며, GOAD 또는 기존 Python Harness 구현 저장소가 아니다. 단, 실행 시점 기준 `.git` 저장소는 아직 초기화되어 있지 않다.
2. **SQLite 표기 확인 (`OD-001`)**: 사용자의 `SqlLife` 표현은 문맥상 SQLite를 지칭하는 것으로 해석하여 설계 기준선에 반영했으나, 사용자 최종 확인이 필요하므로 Open Decision으로 기록한다.
3. **기존 Python Harness(Mission 30~33) 소스 부재 (`UNVERIFIED`)**: 현재 저장소(`C:\projects_ai\gantry`) 내부에는 기존 Python Harness의 Mission 30~33 설계서나 소스 파일이 존재하지 않는다. 따라서 과거 구현 세부는 추측으로 작성하지 않고 `UNVERIFIED` / `OPEN ITEM`으로 명시하여 후속 확인 시 대조할 수 있도록 구조화했다(`migration-roadmap.md` 참조).
4. **Crate 네이밍 규칙 (`OD-002` 확정)**: 플랫폼의 공식 Rust Workspace Crate 접두어는 저장소명 및 CLI 명령(`gantry`)과 일관된 **`gantry-*`** 로 확정했다(`docs/history/MISSION-00/approval-record.md` 참조).
