# Mission 00 — Architecture Final Review Report

- Review ID: EP-REV-M00-01
- Target Mission: MISSION-00
- Review Date: 2026-11-25
- Review Mode: READ-ONLY AUDIT + SINGLE REPORT CREATION
- Overall Verdict: **CONDITIONAL PASS (조건부 승인 권고 — 아키텍처 충돌 없음, Open Decisions 확정 및 스키마/계약 정합성 보완 반영 조건으로 Mission 01 착수 적합)**

---

## 1. 검토 범위 및 준수 제약 확인

### 1.1 검토 대상 문서 (총 18개 문서 전수 대조)
1. 기준 규칙: `AGENT_ENTRYPOINT.md`, `docs/WORK_PROTOCOL.md`
2. Architecture 문서 9종: `docs/architecture/mission-00-charter.md`, `system-architecture.md`, `component-boundaries.md`, `cli-gui-contract.md`, `domain-and-data-model.md`, `governance-security-recovery.md`, `harness-and-change-management.md`, `gui-information-architecture.md`, `migration-roadmap.md`
3. ADR 6종: `docs/decisions/ADR-0001-rust-and-sqlite.md` ~ `ADR-0006-graph-execution-model.md`
4. 이력 및 상태 3종: `docs/history/MISSION-00/final-report.md`, `docs/history/MISSION-00/decision-summary.md`, `docs/PROJECT_STATE.md`

### 1.2 작업 제약 준수 상태
- 본 검토는 신규 보고서 `docs/history/MISSION-00/architecture-review.md` 1건만 생성했다.
- 기존 문서(Architecture 9종, ADR 6종, `final-report.md`, `decision-summary.md`, `mission-index.md`, `PROJECT_STATE.md`)는 수정하지 않았다.
- 모든 ADR은 `PROPOSED` 상태를 유지했다(`ACCEPTED` 변경 없음).
- Git 초기화/커밋, Rust 코드/Cargo 파일 생성, Mission 01 착수를 수행하지 않았다.

---

## 2. 최종 판정 요약 (Executive Verdict)

### 종합 판정: **CONDITIONAL PASS**

Mission 00 아키텍처 기준선은 **Project Harness → Engineering Loop → Graph Runtime** 3계층 구조, **Rust + SQLite(WAL)** 단일 코어, **CLI + Tauri 2 Desktop GUI** 공유 계약, **Hybrid Local Engine Process**, **Hash-Bound Approval + Atomic Apply + Lock/Journal/Recovery**, **Filesystem/Git vs SQLite 단일 소유권 분리**, **비순환 코어 + BoundedLoopNode 그래프 모델**이 ADR 간 구조적 충돌 없이 높은 일관성으로 설계되었다.

다만 구현 단계(Mission 01~05)로 넘어가기 전 또는 해당 Mission의 상세 명세 단계에서 반드시 해소해야 할 **중요도 Medium 2건(스키마·상태 기계 정합성)과 Minor 8건(계약 명칭 통일, 단독 GraphRun 관계, 롤백/설정 UI 보완 등)** 이 식별되었다. 이들은 최상위 아키텍처 방향을 뒤흔드는 결함이 아니라 **구현 직전 계약·DDL 정밀화 항목**이므로, 아래 수정/보완 조건과 Blocking Open Decisions(`OD-001`, `OD-002`) 확정 및 사용자의 ADR 승인을 전제로 **Mission 01 착수가 적합**하다고 판정한다.

---

## 3. 10개 검토 항목별 상세 진단

| # | 검토 항목 | 판정 | 핵심 진단 및 식별 이슈 |
|---|---|---|---|
| 1 | Harness / Loop / Graph 책임 분리 | **PASS (Minor 보완 1)** | 3계층 소유·비소유 경계와 단방향 위임 구조가 명확함. 단, Loop `Validating` 단계의 실행 경로와 `ep-graph::ValidatorNode` 간 호출 단일화 필요(`REV-01`). |
| 2 | Rust Core 및 CLI / GUI 공유 구조 | **PASS (Minor 보완 2)** | `ep-app::PlatformApi` 단일 계약과 Tauri Thin Shell 보안 경계가 일관됨. 승인 Command 중복 명칭 정리(`REV-02`) 및 단독 GraphRun 계약 보강(`REV-03`) 필요. |
| 3 | SQLite 데이터 소유권과 동시성 | **PASS WITH CONDITIONS (Medium 1, Minor 1)** | Filesystem/Git vs SQLite vs Keychain 3분할 SoT와 WAL/Lease 전략이 탄탄함. 단, 20개 논리 테이블 중 ER 생략 7개 및 Polymorphic FK 제약 해소(`REV-04`), Embedded↔Engine 상호 배제 규약 명문화(`REV-05`) 필요. |
| 4 | Harness 자연어 변경 및 승인 절차 | **PASS (Minor 보완 1)** | 7단계 흐름, TOCTOU 해시 검증, `PolicyWeakeningWarning`, 무음 자동 적용 금지가 일관됨. `Drafting` 상태명 표기 불일치 및 직접 편집 자동 승인 레코드 구분 규약 정리 필요(`REV-06`). |
| 5 | Approval / Lock / Journal / Recovery | **PASS WITH CONDITIONS (Medium 1, Minor 1)** | Fencing Token, 해시 체인 Journal, Checkpoint, Idempotency 분류가 정교하게 결합됨. 단, `execution_journal.run_id`가 Harness `ApplyIntent`를 수용 못 하는 스키마 충돌과 `NeedsIntervention` 상태 누락 해소 필수(`REV-07`), Windows Atomic Apply 생성/삭제/락 세부 보완(`REV-08`). |
| 6 | Graph 실행 모델 | **PASS (Minor 보완 1)** | 비순환 코어 + 7종 노드 + `BoundedLoopNode` + 불변 스냅샷 전략이 매우 합리적. `DecisionNode` 조건 표현식 문법과 `token_budget` 초과 상태 전이 명세화 필요(`REV-09`). |
| 7 | GUI 기능 완성도 | **PASS (Minor 보완 1)** | 5대 워크스페이스와 CLI 동등성 매트릭스가 완성도 높음. Project 등록/어댑터/Keychain 설정 UI 및 Harness Rollback Command/UI 보완 필요(`REV-10`). |
| 8 | 기존 Python Harness 계승 전략 | **PASS (Open Item 유지)** | 실제 소스 부재를 숨기지 않고 `UNVERIFIED` / `OI-LEG-01`~`04`로 정직하게 기록함. Mission 01/02 전 `OD-004` 방향 확정 필요. |
| 9 | ADR 간 설계 충돌 | **PASS (충돌 0건)** | `ADR-0001`~`ADR-0006` 간 상호 모순 없음. 단, `ADR-0003`/`system-architecture.md`의 CLI 명령(`gantry engine serve`)과 Crate 접두어(`ep-*`) 간 명명 통일(`OD-002`) 권고. |
| 10 | Open Decisions 5개 항목 | **OPEN (사용자 결정 대기)** | `OD-001`, `OD-002`는 Mission 01 착수 전 Blocking 항목으로 명확히 분류됨. 권장 결정안 Section 5 참조. |

---

## 4. 수정 및 보완 필요 사항 (Findings Register)

> 기존 Mission 00 문서는 작업 규칙에 따라 직접 수정하지 않고, Mission 01 착수 시 개정 기록 또는 해당 Mission 상세 설계 명세에 반영해야 할 항목을 우선순위별로 정리한다.

### 4.1 Medium (Mission 01 물리 스키마·도메인 상태 기계 구현 전 반드시 해소)

#### `REV-04` — SQLite 논리 테이블(20개) vs ER 다이어그램(13개) 격차 및 Polymorphic FK 제약
- **근거**: `docs/architecture/domain-and-data-model.md` §4.1은 20개 논리 테이블을 열거했으나 §4.2 Diagram 9는 13개만 모델링했다(`harness_artifact_index`, `change_request_items`, `validation_reports`, `loop_evaluations`, `tool_invocations`, `event_stream`, `idempotency_keys`의 컬럼/관계 미정의). 또한 `APPROVAL_REQUESTS(subject_type, subject_id)`는 다형성 FK 구조여서 `PRAGMA foreign_keys = ON` 하에서 DB 레벨 참조 무결성을 강제할 수 없다.
- **권장 조치 (Mission 01 DDL 설계 시 반영)**:
  1. 누락된 7개 테이블의 정확한 PK/FK/인덱스를 Mission 01 SQLite Schema 명세에 포함.
  2. `approval_requests`는 다형성 문자열 FK 대신 Nullable 전용 FK 컬럼(`change_id`, `run_id`, `node_exec_id`) + 단일 대상 보장 `CHECK` 제약으로 설계해 `PRAGMA foreign_keys = ON`의 무결성을 유지.

#### `REV-07` — `execution_journal`의 Harness `ApplyIntent` 스키마 충돌 및 `NeedsIntervention` 상태 누락
- **근거**:
  1. `docs/architecture/governance-security-recovery.md` §5·§6.2·§6.5(Diagram 10)는 Harness 파일 적용(`Applying`, `ApplyIntent`)도 `execution_journal`에 기록하고 복구 대상으로 스캔하도록 설계했으나, `domain-and-data-model.md` §4.2의 `EXECUTION_JOURNAL`은 `run_id FK`로 `GRAPH_RUNS`에만 종속되어 있다. Harness 변경 적용에는 `GraphRun`이 없을 수 있어 스키마 충돌이 발생한다.
  2. `governance-security-recovery.md` §6.5(Diagram 10)은 비멱등 노드 복구 실패 시 상태를 `NeedsIntervention`으로 전이하지만, `domain-and-data-model.md` §3.2(Diagram 7)의 `GraphRun` 상태 기계에는 `NeedsIntervention` 상태가 빠져 있다.
- **권장 조치 (Mission 01 도메인/DDL 설계 시 반영)**:
  1. `execution_journal`이 `GraphRun`과 `HarnessChangeRequest`를 모두 안전하게 기록하도록 `journal_scope` + Nullable 전용 FK(`run_id`, `change_id`) + `CHECK` 제약으로 일반화.
  2. `GraphRunStatus` enum에 `NeedsIntervention` 상태를 정식 추가하고(`Recovering -> NeedsIntervention -> Running | Failed | Cancelled`), `ep-domain` 상태 기계 전이표에 반영.

---

### 4.2 Minor (Mission 01~05 계약·명세 정밀화 시 반영)

#### `REV-01` — Loop `Validating` 단계와 `ep-graph::ValidatorNode` 실행 경로 단일화
- **근거**: `domain-and-data-model.md` §2.2 Diagram 6은 `Executing --> Validating: Graph Run Completed`로 분리된 단계를 보여주는 반면, §2.3은 `Executing`과 `Validating` 내부를 모두 `ep-graph`가 수행한다고 서술했다.
- **권장 조치**: Mission 03/04에서 Loop `Validating` 단계가 표준 Validation Graph를 실행할지, 아니면 `ep-harness`의 `ValidatorService`를 직접 호출하고 `ValidatorNode`와 동일 `ValidatorPort`를 공유할지 단일 경로로 고정(중복 Validator 실행 로직 방지).

#### `REV-02` — 승인 Command 명칭 중복 (`ApproveChangeRequest` vs `GrantApproval`)
- **근거**: `cli-gui-contract.md` §2.2에 Harness 도메인의 `ApproveChangeRequest` / `RejectChangeRequest`와 Governance 도메인의 `GrantApproval` / `DenyApproval`이 공존하며, `gui-information-architecture.md` §4에서도 혼용 표기되었다.
- **권장 조치**: `PlatformApi`의 공식 승인 Command를 **`GrantApproval` / `DenyApproval`** 하나로 단일화하고, CLI UX 편의 서브커맨드(`harness approve`)만 내부적으로 `GrantApproval`을 호출하도록 정리.

#### `REV-03` — 단독 `GraphRun`(Mission/Task 미연결 실행)의 `project_id` 및 Nullable `task_id`
- **근거**: `domain-and-data-model.md` §4.2 Diagram 9에서 `GRAPH_RUNS`는 `TASKS ||--o{ GRAPH_RUNS` (`task_id FK`)로만 연결되어 있고 `project_id` 컬럼이 없다. CLI(`graph run`)나 GUI Graph Studio에서 Mission 없이 그래프를 단독 실행할 경우 FK 제약 위반 및 프로젝트 범위 조회 불가 문제가 생긴다.
- **권장 조치**: Mission 01 DDL에서 `graph_runs`에 `project_id NOT NULL FK`를 추가하고 `task_id`는 `NULL` 허용 FK로 정의.

#### `REV-05` — Embedded 모드와 Local Engine Process 모드 간 상호 배제 규약
- **근거**: `ADR-0003`과 `system-architecture.md` §3은 두 모드의 공존을 허용하며 소켓 우선 탐색 및 `execution_locks`를 완화책으로 제시했으나, "Embedded 프로세스가 쓰기 중일 때 Engine이 기동되는 경합"의 구체적 락 키 규약이 없다.
- **권장 조치**: Mission 01/05에서 엔진 단일성 임대 키(`system:engine:singleton`)와 자동 감지/핸드오프 시퀀스를 명시.

#### `REV-06` — Harness Change Request 상태명 표기 불일치 (`Drafting` vs `Requested/Planning`) 및 직접 편집 승인 구분
- **근거**: `cli-gui-contract.md` §6 Step 1은 `Drafting → Planned`를 언급했으나 `harness-and-change-management.md` §4.2 Diagram 8과 `final-report.md` §5.2는 `Requested → Planning → Planned`로 정의해 `Drafting` 상태가 존재하지 않는다.
- **권장 조치**: `ep-domain::ChangeRequestStatus`는 Diagram 8 기준(`Requested → Planning → Planned → ...`)으로 통일하고, 직접 편집 시 자동 기록되는 승인 레코드에는 `approval_mode = DirectUserCommit | ExplicitGate` 구분 필드를 두어 감사 필터링을 명확화.

#### `REV-08` — Windows 환경 Atomic Apply 및 파일 생성/삭제 롤백 세부 규약
- **근거**: `governance-security-recovery.md` §5와 `ADR-0004`는 기존 파일 교체(Temp-file + `fsync` + `rename`) 중심으로 기술되어 신규 파일 생성 롤백(생성 파일 삭제), 파일 삭제 롤백(백업 복원), Windows의 디렉터리 `fsync` 미지원 및 AV/에디터 파일 핸들 잠금 대응이 간략하다.
- **권장 조치**: Mission 02 `ep-adapters::fs` 설계에 Create/Modify/Delete 3종 연산별 스테이징·역순 롤백 규칙과 Windows `rename`/백오프 전략 명세화.

#### `REV-09` — Graph `DecisionNode` 조건 표현식 문법 및 Budget 초과 전이
- **근거**: `domain-and-data-model.md` §3.1의 `DecisionNode(predicate)`와 `ADR-0006`의 `token_budget`/`max_total_steps`에 대한 구체적 표현식 안전 문법(임의 스크립트 실행 배제) 및 예산 초과 시 상태 전이(`Failed` vs `WaitingApproval`)가 미지정 상태다.
- **권장 조치**: Mission 03에서 부작용 없는 제한 표현식 문법(예: JSON Pointer/Path 비교식)과 예산 초과 종료 코드를 고정.

#### `REV-10` — GUI 프로젝트 설정/비밀 참조 관리 뷰 및 Harness Rollback Command 누락
- **근거**: `harness-and-change-management.md` §3에는 `CreateRollbackChangeRequest`가 언급되지만 `cli-gui-contract.md` §2.2 Command 목록과 `gui-information-architecture.md`에는 누락되었으며, GUI의 프로젝트 등록·어댑터 프로필·Keychain `secret_ref` 관리 화면도 상단 바 `[Settings / Backup]` 버튼으로만 표시되어 있다.
- **권장 조치**: Mission 02 계약에 `CreateRollbackChangeRequest`를 추가하고, Mission 05 GUI IA에 `Project & Secret Settings` 뷰를 정식 포함.

---

## 5. Open Decisions 5개 항목 검토 및 권장 결정

| ID | 미결정 항목 | 차단 여부 | 검토 의견 및 권장 결정 |
|---|---|---|---|
| **OD-001** | 사용자 표현 `SqlLife`가 **SQLite**를 의미하는지 확인 | **Blocking (Before Mission 01)** | **권장: SQLite (WAL 모드) 최종 확정**. 로컬 단일 파일 ACID, 무설정 배포, Rust 통합성, `ADR-0001`/`ADR-0005` 설계 전제와 완벽히 부합. |
| **OD-002** | Rust Workspace Crate 접두어 확정 (`ep-*` vs `gantry-*`) | **Blocking (Before Mission 01)** | **권장: `gantry-*` 채택** (단, 문서 일관성 중시 시 `ep-*`도 가능). 실제 저장소명이 `gantry`이고 `system-architecture.md` 및 `ADR-0003`의 CLI 명령 예시(`gantry engine serve`)와 브랜드/바이너리 명칭이 일치함. 확정 즉시 Mission 01 Workspace에 단일 접두어로 통일 적용. |
| **OD-003** | Harness Manifest & Graph Definition 기본 파일 포맷 (TOML vs YAML vs JSON) | Non-Blocking (Before Mission 02) | **권장: Manifest/Policy/Validator = `TOML`, Graph Definition = Canonical `JSON`(+ 선택적 YAML import/export), Skills/RefDocs = `Markdown + YAML Frontmatter`**. Rust 생태계 친화성과 GUI Graph Studio 양방향 결정론적 직렬화·JSON Schema 검증 효율을 동시에 최적화. |
| **OD-004** | 기존 Python Harness(Mission 30~33) 읽기 전용 참조 자료 제공 여부 (`OI-LEG-01`~`04`) | Non-Blocking (Recommended before Mission 01/02) | **권장: Mission 00 신규 기준선(Greenfield)으로 독립 진행 확정**. 단, 반드시 계승해야 할 기존 오류 코드·Validator 규칙·Approval 정책이 있다면 Mission 01 착수 전 읽기 전용 경로 또는 요약 문서를 제공해 `OI-LEG-01`~`04`를 조기 종결. |
| **OD-005** | 현재 디렉터리(`C:\projects_ai\gantry`)의 Git 초기화(`git init`) 시점 | Non-Blocking (Recommended before Mission 01) | **권장: Mission 01 착수 직전 사용자가 `git init` 및 Mission 00 문서 기준선 초기 커밋 수행**. 이후 코드 구현 단계에서 `WORK_PROTOCOL.md`의 `git status --short` 가드, Diff 리뷰, 안전 롤백을 보장하기 위해 사실상 필수. |

---

## 6. Mission 01 착수 조건 (Entry Criteria / Readiness Gate)

Mission 01 (**Rust Workspace, Core Domain & SQLite Storage Foundation**)을 안전하게 시작하려면 다음 조건이 충족되어야 한다.

### 필수 선행 조건 (Hard Gate)
1. **사용자 아키텍처 기준선 승인**: 본 검토 보고서와 `docs/history/MISSION-00/final-report.md` 확인 후 `ADR-0001`~`ADR-0006`의 `PROPOSED` → `ACCEPTED` 승인 여부 확정(승인 상태 갱신은 사용자 지시에 따라 수행).
2. **`OD-001` 확정**: `SqlLife` = **SQLite** 최종 확인.
3. **`OD-002` 확정**: Cargo Workspace Crate 공식 접두어(`gantry-*` vs `ep-*`) 확정.
4. **Mission 01 명세 반영 합의**: 본 검토의 Medium 2건(`REV-04` 20개 테이블 물리 DDL 및 전용 Nullable FK, `REV-07` `execution_journal` 대상 일반화 및 `NeedsIntervention` 상태 추가)과 Minor 선행 3건(`REV-02` 승인 Command 단일화, `REV-03` `graph_runs.project_id`/Nullable `task_id`, `REV-06` `ChangeRequestStatus` 통일)을 Mission 01 설계 명세에 반영하기로 합의.
5. **사용자의 명시적 Mission 01 착수 지시**.

### 권장 선행 조건 (Recommended Gate)
6. **`OD-005` 조치**: 사용자가 `C:\projects_ai\gantry`에서 `git init` 및 Mission 00 기준선 초기 커밋 완료.
7. **`OD-004` 확인**: 기존 Python Harness(Mission 30~33) 참조 자료 제공 여부 또는 신규 기준선 독립 진행 확정.
8. **로컬 Rust 툴체인 확인**: Mission 01 시작 시 `rustc`/`cargo` 버전 및 SQLite 빌드 방식(예: `bundled` SQLite 포함 여부) 점검.

---

**END OF ARCHITECTURE REVIEW**
