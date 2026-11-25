# Mission 00 — Architecture & ADR Approval Record

- Approval ID: EP-APR-M00-01
- Mission ID: MISSION-00
- Approval Date: 2026-11-25
- Approver (Decision Owner): User
- Basis Documents:
  - `docs/history/MISSION-00/final-report.md`
  - `docs/history/MISSION-00/architecture-review.md` (`EP-REV-M00-01`)
  - `docs/history/MISSION-00/decision-summary.md`
- Scope Restriction: **DOCUMENTATION & BASELINE APPROVAL ONLY** (Mission 01 시작, Rust 코드/Cargo Workspace/DB/Migration/테스트/빌드 금지)

---

## 1. 승인 결과 요약

사용자는 Mission 00 아키텍처 기준선(Architecture 9종), 아키텍처 최종 검토(`EP-REV-M00-01`)의 권장 결정안(`OD-001`~`OD-005`), 및 핵심 의사결정 기록 6건(`ADR-0001`~`ADR-0006`)을 모두 승인했다.

---

## 2. ADR 승인 이력 (`PROPOSED` → `ACCEPTED`)

| ADR | 제목 | 이전 상태 | 승인 상태 | 승인일 |
|---|---|---|---|---|
| `docs/decisions/ADR-0001-rust-and-sqlite.md` | Core Language (Rust) and Default Runtime Database (SQLite) | PROPOSED | **ACCEPTED** | 2026-11-25 |
| `docs/decisions/ADR-0002-dual-interface-shared-core.md` | Dual Interface (CLI + Desktop GUI) Over Shared Rust Core & Tauri 2 Selection | PROPOSED | **ACCEPTED** | 2026-11-25 |
| `docs/decisions/ADR-0003-engine-process-model.md` | Engine Process Model (Library Core + Optional Local Engine Process Hybrid) | PROPOSED | **ACCEPTED** | 2026-11-25 |
| `docs/decisions/ADR-0004-harness-change-governance.md` | Harness Change Governance (Plan -> Diff -> Validate -> Approve -> Atomic Apply -> Audit) | PROPOSED | **ACCEPTED** | 2026-11-25 |
| `docs/decisions/ADR-0005-configuration-and-runtime-storage.md` | Configuration Data vs Runtime Data Ownership (Preventing Dual Source of Truth) | PROPOSED | **ACCEPTED** | 2026-11-25 |
| `docs/decisions/ADR-0006-graph-execution-model.md` | Graph Execution Model (Structured Typed Control-Flow Graph with Bounded Loops) | PROPOSED | **ACCEPTED** | 2026-11-25 |

---

## 3. Open Decisions 승인 확정 기록 (`OD-001` ~ `OD-005`)

| ID | 주제 | 승인된 최종 결정 | 상태 | 비고 |
|---|---|---|---|---|
| **OD-001** | `SqlLife` 데이터베이스 확인 | **SQLite (WAL 모드)** 최종 확정 | **APPROVED** | `ADR-0001`, `ADR-0005` 기준선 확정 |
| **OD-002** | Rust Workspace Crate 접두어 | **`gantry-*`** 공식 채택 (`gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-storage`, `gantry-adapters`, `gantry-app`, `gantry-cli`, `gantry-desktop`) | **APPROVED** | 관련 Architecture 9종 및 ADR 6종에 일괄 반영 완료 |
| **OD-003** | 구성 파일 기본 직렬화 포맷 | Manifest/Policy/Validator = **`TOML`**, Graph Definition = Canonical **`JSON`**(+ 선택적 YAML import/export), Skills/Reference Docs = **`Markdown + YAML Frontmatter`** | **APPROVED** | Mission 02 Harness 구현 및 Mission 03 Graph 구현 기준 |
| **OD-004** | 기존 Python Harness(Mission 30~33) 계승 전략 | **Mission 00 신규 기준선(Greenfield) 독립 진행** 확정 | **APPROVED** | `OI-LEG-01`~`OI-LEG-04`는 신규 기준선 독립 진행으로 종결(향후 사용자 참조 제공 시 선택적 대조 가능) |
| **OD-005** | 저장소 Git 초기화 및 초기 기준선 커밋 | `C:\projects_ai\gantry`에 **`git init` 및 승인된 문서 기준선 초기 커밋 생성** | **APPROVED** | 본 승인 작업 범위 내에서 실행 |

---

## 4. Mission 01 필수 조건 (Mandatory Entry Conditions)

아키텍처 최종 검토(`EP-REV-M00-01`)의 Medium 항목 2건을 **Mission 01 구현의 필수 선행/반영 조건**으로 공식 등록한다.

1. **`REV-04` (SQLite 20개 전체 논리 테이블 물리 DDL 및 FK 무결성 강제)** — **[Mission 01 MANDATORY]**:
   - `domain-and-data-model.md` §4.1에 열거된 20개 논리 테이블 전체(`harness_artifact_index`, `change_request_items`, `validation_reports`, `loop_evaluations`, `tool_invocations`, `event_stream`, `idempotency_keys` 포함)의 PK/FK/인덱스를 Mission 01 물리 스키마에 완전 정의한다.
   - `approval_requests`는 다형성 문자열 FK 대신 Nullable 전용 FK 컬럼(`change_id`, `run_id`, `node_exec_id`) + 단일 대상 보장 `CHECK` 제약으로 구현하여 `PRAGMA foreign_keys = ON` 하에서 DB 레벨 참조 무결성을 강제한다.
2. **`REV-07` (`execution_journal` 대상 일반화 및 `NeedsIntervention` 상태 정식 반영)** — **[Mission 01 MANDATORY]**:
   - `execution_journal`이 `GraphRun`과 `HarnessChangeRequest`(`ApplyIntent` / `ApplyCommitted` / `ApplyRolledBack`)를 모두 안전하게 기록하도록 `journal_scope` + Nullable 전용 FK(`run_id`, `change_id`) + `CHECK` 제약으로 설계한다.
   - `gantry-domain`의 `GraphRunStatus` enum 및 상태 전이 규칙에 `NeedsIntervention` 상태를 정식 추가한다(`Recovering -> NeedsIntervention -> Running | Failed | Cancelled`).

---

## 5. `REV-01` ~ `REV-10` 후속 반영 계획 (Preserved Follow-Up Tracker)

`docs/history/MISSION-00/architecture-review.md`에서 도출된 10건의 검토 항목 전체를 누락 없이 후속 Mission에 배정·보존한다.

| Review ID | 심각도 | 핵심 반영 내용 | 대상 Mission | 구분 |
|---|---|---|---|---|
| **REV-04** | **Medium** | SQLite 20개 전체 테이블 물리 DDL 완성 및 `approval_requests` 전용 Nullable FK + `CHECK` 제약 | **Mission 01** | **Mandatory** |
| **REV-07** | **Medium** | `execution_journal` 대상 일반화(`run_id`/`change_id` + `CHECK`) 및 `GraphRunStatus::NeedsIntervention` 추가 | **Mission 01** | **Mandatory** |
| **REV-02** | Minor | 승인 Command를 `GrantApproval` / `DenyApproval`로 단일화(CLI 편의 서브커맨드는 내부 위임) | **Mission 01 / 02** | Scheduled |
| **REV-03** | Minor | 단독 `GraphRun` 지원을 위해 `graph_runs.project_id NOT NULL FK` 추가 및 `task_id` Nullable 처리 | **Mission 01** | Scheduled |
| **REV-06** | Minor | `ChangeRequestStatus`를 `Requested → Planning → Planned`로 통일(`Drafting` 제거) 및 `approval_mode` 구분 필드 추가 | **Mission 01 / 02** | Scheduled |
| **REV-05** | Minor | Embedded 모드와 Local Engine 기동 간 상호 배제 임대 키(`system:engine:singleton`) 규약 명문화 | **Mission 01 / 05** | Scheduled |
| **REV-08** | Minor | Windows 환경 Atomic Apply의 Create/Modify/Delete 롤백 및 파일 락 백오프 세부 규약 구현 | **Mission 02** | Scheduled |
| **REV-10** | Minor | `CreateRollbackChangeRequest` Command 추가 및 GUI `Project & Secret Settings` 뷰 보강 | **Mission 02 / 05** | Scheduled |
| **REV-09** | Minor | `DecisionNode` 부작용 없는 조건 표현식 문법 및 `token_budget` 초과 시 상태 전이 확정 | **Mission 03** | Scheduled |
| **REV-01** | Minor | Loop `Validating` 단계와 `gantry-graph::ValidatorNode` 간 `ValidatorPort` 단일 호출 경로 확정 | **Mission 03 / 04** | Scheduled |

---

## 6. 다음 단계

본 승인 기록 및 초기 Git 기준선 커밋이 완료되면 Mission 00의 모든 설계·검토·승인 절차가 종결된다. **Mission 01 착수는 사용자의 별도 실행 지시를 기다린다.**
