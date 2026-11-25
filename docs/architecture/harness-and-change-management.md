# Engineering Platform — Project Harness & Change Management

- Document ID: EP-ARCH-006
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0004`, `ADR-0005`

---

## 1. Generic Harness와 Project Adapter 구조

Engineering Platform은 특정 언어·프레임워크·DB에 종속되지 않는 **Generic Harness 코어**와 프로젝트별 특성을 선언적으로 수용하는 **Adapter 계층**으로 분리된다.

### 1.1 Generic Harness 구성 요소

모든 프로젝트 Harness는 표준 디렉터리 구조(예: `.ep/harness/` 또는 프로젝트별 바인딩 경로)와 최상위 매니페스트(`harness.toml` 또는 `harness.yaml` — 포맷 최종 확정은 `OD-003`)로 구성된다.

| 구성 요소 | 역할 | 특징 |
|---|---|---|
| **Harness Manifest** | Harness 이름, SemVer 버전, 플랫폼 호환 범위, 활성 어댑터, 포함 컴포넌트 참조, 보호 경로 정책 선언 | 프로젝트 Harness의 진입점(Root Entry) |
| **Skills** | 특정 작업 절차를 정의하는 재사용 가능 지식 모듈(예: 마이그레이션 절차, 코드 리뷰 체크리스트, 릴리스 절차) | 트리거 조건, 필요 입력, 참조 문서, 허용 Tool 스코프 선언 |
| **Policies** | Path Policy(Allow/Protected/Forbidden), Tool 권한 규칙, Approval 필수 조건, AI 변경 제약 | 결정론적 규칙 엔진으로 평가(상위 정책 우선) |
| **Validators** | Harness 자체 및 대상 프로젝트 산출물을 검증하는 실행 명세(Schema 검증, 정책 충돌 검사, 린트/빌드/테스트 게이트) | 구조화된 `Pass / Warn / Fail` 결과와 근거 경로 반환 |
| **Reference Documents** | 아키텍처 기준서, 코딩 컨벤션, 도메인 용어집, DB 스키마 문서 등 AI/Loop가 참조하는 문서 색인 | 경로·태그·우선순위·요약 메타데이터로 컨텍스트 효율화 |
| **Graph Templates** | 해당 프로젝트에서 표준으로 사용하는 Engineering Loop / Graph Definition 템플릿 | CLI와 GUI Graph Editor가 동일하게 소비 |

### 1.2 Project / Language / Framework / Database Adapter

프로젝트별 차이는 Core 코드 분기가 아니라 **조합 가능한 Adapter 프로필**로 해결한다.

- **Language Adapter** (예: Rust, TypeScript, Python, Java): 빌드/포맷/린트/테스트 명령 템플릿, 의존성 매니페스트 경로, 기본 보호 경로 제공.
- **Framework Adapter** (예: Tauri, React, Spring, FastAPI): 계층 구조 규칙, 라우팅/상태/UI 검증기, 프레임워크별 Skill 번들 제공.
- **Database Adapter** (예: SQLite, PostgreSQL): 마이그레이션 경로 규칙, 파괴적 DDL 차단 정책, 스키마 검증기 제공.
- **Project Custom Override**: 특정 프로젝트만의 규칙·예외·사내 컨벤션을 최상위 레이어로 오버라이드(단, 플랫폼 최상위 안전 불변 규칙은 완화 불가).

### 1.3 Diagram 5 — Harness Structure

```mermaid
flowchart TB
    Project["Registered Project\n(Workspace Root + Git Repo)"]
    Manifest["Harness Manifest\n(id, semver, platform_compat, bindings)"]

    subgraph Adapters["Composable Adapter Profiles"]
        LangA["Language Adapter\n(Rust / TS / Python / ...)"]
        FwA["Framework Adapter\n(Tauri / React / ...)"]
        DbA["Database Adapter\n(SQLite / Postgres / ...)"]
        ProjOvr["Project Custom Override\n(Local Rules & Extensions)"]
    end

    subgraph Components["Declarative Harness Artifacts (Filesystem / Git SoT)"]
        Skills["Skills\n(Reusable Task Playbooks)"]
        Policies["Policies\n(Path / Tool / Approval Rules)"]
        Validators["Validators\n(Schema / Policy / Build / Test Gates)"]
        RefDocs["Reference Documents\n(Architecture / Conventions / Specs)"]
        Graphs["Graph Definitions\n(Reusable Execution Blueprints)"]
    end

    Snapshot["Immutable HarnessSnapshot\n(Pinned Digest + Resolved Policies)"]
    Index[("SQLite Harness Index\n(Derived Cache & Change Requests)")]

    Project --> Manifest
    Manifest --> Adapters
    Manifest --> Components
    LangA --> ProjOvr
    FwA --> ProjOvr
    DbA --> ProjOvr
    Adapters --> Snapshot
    Components --> Snapshot
    Snapshot -.->|"Indexed for Fast Query"| Index
```

---

## 2. 등록, 버전, 호환성, 의존성 및 충돌 검사

Harness 구성 요소는 단순 텍스트 모음이 아니라 **패키지 수준의 무결성 검사**를 거친다.

1. **등록 (Registration)**: `RegisterProject` 또는 `ReindexProjectHarness` 시 매니페스트와 모든 참조 파일의 존재·문법·SHA-256 해시를 검증하고 SQLite 파생 인덱스를 갱신한다.
2. **버전 및 호환성 (SemVer & Compatibility)**:
   - Manifest, Skill, Policy Pack, Validator, Adapter는 모두 `SemVer`(`major.minor.patch`)와 `requires_platform: "^0.1"` 호환 범위를 가진다.
   - 플랫폼 엔진 버전과 비호환이거나 하위 컴포넌트의 SemVer 제약이 깨지면 로딩 단계에서 명시적 오류를 반환한다.
3. **의존성 검사 (Dependency Graph Validation)**:
   - Skill이 참조하는 Tool, Validator, Reference Document가 실제로 선언·존재하는지 검증하고, Skill/Policy 간 순환 참조(Cycle)를 차단한다.
4. **충돌 검사 (Conflict Detection)**:
   - **ID/경로 충돌**: 동일 `skill_id`, `validator_id`, `policy_id`의 중복 정의 탐지.
   - **정책 충돌**: 동일 경로 패턴에 대해 상충하는 규칙이 존재할 경우 보수적 우선순위(`Forbidden > Protected > AllowedWrite`)를 적용하고 모호한 충돌은 Validator 경고/오류로 보고한다.
   - **Drift 감지**: SQLite 인덱스 해시와 디스크 파일 해시가 다를 경우(외부 Git pull/수동 편집) `HarnessDriftDetected` 상태를 표시하고 재인덱싱 또는 병합 검토를 유도한다.

---

## 3. 파일 기반 구성과 Git 버전 관리

- **Source of Truth = 파일시스템 + Git**: 모든 Harness 정의는 사람이 읽고 리뷰할 수 있는 텍스트 파일(TOML/YAML/Markdown/JSON)로 프로젝트 저장소(또는 전용 Harness 저장소)에 보관한다.
- **Git 친화적 설계**:
  - 결정론적 키 정렬 및 포맷팅으로 불필요한 Diff 노이즈를 최소화한다.
  - 플랫폼은 기본적으로 `git commit` / `git push`를 자동 실행하지 않는다. 사용자가 승인 후 파일 적용(Atomic Apply)을 마치면 로컬 워킹 트리에 반영되며, Git 커밋은 사용자의 명시적 Git 워크플로나 별도 승인된 Git 작업으로 수행한다.
- **Rollback**:
  - 모든 `ApplyChangeRequest`는 적용 직전 Pre-image 스냅샷을 스테이징/이력에 보존하므로, Git 커밋 전에도 플랫폼 레벨의 역패치 롤백(`CreateRollbackChangeRequest`)이 가능하다.

---

## 4. 직접 편집 vs AI 자연어 변경 요청 거버넌스

CLI와 GUI 모두에서 **직접 편집**과 **AI 자연어 변경 요청**을 지원하되, 두 경로 모두 동일한 검증·무결성·감사 파이프라인을 통과한다(`ADR-0004`).

| 항목 | 사용자 직접 편집 (Direct Edit) | AI 자연어 변경 요청 (AI-Proposed Change) |
|---|---|---|
| **생성 주체** | 인간 사용자(GUI 에디터 / CLI) | AI Planner Agent(자연어 프롬프트 기반 초안 생성) |
| **Plan & Impact Analysis** | 변경 파일 목록 및 영향 Skill/Validator/Graph 자동 계산 | AI가 의도·근거·대상 파일·예상 영향(`ImpactReport`)을 구조화 생성 |
| **Diff & Validation** | 필수 (Schema, SemVer, Policy, Conflict, Dry-run 검증) | 필수 (동일 검증기 + 보호 경로/정책 완화 여부 집중 검사) |
| **승인 게이트 (Approval)** | 일반 경로: 사용자 명시적 저장/적용 확인이 승인으로 기록됨<br>보호 정책/핵심 규칙 변경: 명시적 Approval 레코드 필수 | **항상 명시적 인간 Approval Gate 필수** (해시 바인딩, 자동 적용 금지) |
| **파일 적용 & 감사** | Pre-image 해시 검증 + Atomic Apply + Audit 기록 | Pre-image 해시 검증 + Atomic Apply + Audit 기록 |

### 4.1 AI 자연어 Harness 변경 7단계 흐름

1. **Request**: 사용자가 GUI/CLI에서 자연어 요청 입력(예: *"SQLite 마이그레이션 파일에 DROP TABLE이 포함되면 차단하는 Validator와 Policy를 추가해 줘"*).
2. **Plan**: Harness Planner Agent가 현재 `HarnessSnapshot`을 읽고 수정/생성할 파일 목록과 구조화된 `ChangePlan`을 생성한다(디스크 미수정).
3. **Impact Analysis**: `gantry-harness`가 변경으로 영향받는 Skill, Policy, Validator, Graph, 보호 경로 여부를 정적 분석한다.
4. **Diff**: 변경 예정 파일의 정확한 Unified Diff와 변경 전 Pre-image SHA-256 해시를 산출한다.
5. **Validate**: 임시 메모리/스테이징 뷰에 패치를 가상 적용(Dry-run)하여 Schema, SemVer, 의존성, 정책 충돌, Validator 정합성을 검증한다. 검증 실패 시 승인 단계로 진입할 수 없다.
6. **Approve**: 사용자가 Plan, Impact, Diff, Validation 결과를 검토하고 `bound_plan_hash`에 대해 명시적으로 승인(또는 수정 요청/거부)한다.
7. **Atomic Apply & Audit**: `gantry-app`이 Lock 획득 → 승인 해시·디스크 Pre-image 해시 재검증 → Atomic Apply → SQLite 인덱스 갱신 → 불변 `audit_events` 기록을 수행한다.

### 4.2 Diagram 8 — Harness Change Approval Lifecycle

```mermaid
stateDiagram-v2
    [*] --> Requested: DirectEdit / NaturalLanguagePrompt
    Requested --> Planning: Analyze HarnessSnapshot & Scope
    Planning --> Planned: ChangePlan + ImpactReport + Diff Generated
    Planned --> Validating: Run Schema, SemVer, Policy & Conflict Checks

    Validating --> ValidationFailed: Errors Found
    ValidationFailed --> Planning: Revise Prompt / Direct Edit
    ValidationFailed --> Rejected: Abandon Change Request

    Validating --> PendingApproval: All Required Checks Passed
    PendingApproval --> Approved: Human Grants Hash-Bound Approval
    PendingApproval --> Rejected: Human Rejects with Rationale
    PendingApproval --> Expired: Approval TTL Exceeded

    Approved --> Applying: Acquire Lock + Re-verify Plan & Pre-Image Hashes
    Applying --> StaleConflict: Disk Hash Changed Since Approval
    StaleConflict --> Planning: Rebase / Regenerate Plan & Diff

    Applying --> Applied: Atomic Apply + Reindex + Audit Committed
    Applying --> RolledBack: I/O Failure -> Pre-Images Restored

    Applied --> [*]
    Rejected --> [*]
    Expired --> [*]
    RolledBack --> [*]
```
