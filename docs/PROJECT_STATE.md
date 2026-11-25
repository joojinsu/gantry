# Engineering Platform — Current Project State

- Last Updated: 2026-11-25
- Current Mission: NONE (Mission 00 Approved — Ready for Mission 01 Authorization)
- Current Status: MISSION-00 APPROVED / GIT BASELINE READY / AWAITING MISSION 01 START
- Last Completed Mission: MISSION-00 (2026-11-25, PASS & APPROVED)
- Next Action: 사용자의 명시적 Mission 01 (Rust Workspace, Core Domain & SQLite Storage Foundation) 착수 지시 대기

## Confirmed Direction (Approved 2026-11-25)

- 제품: 통합 Engineering Platform (저장소 루트: `C:\projects_ai\gantry`)
- 핵심 구조: Project Harness → Engineering Loop → Graph Runtime
- 핵심 언어: Rust (`ADR-0001`, **ACCEPTED**)
- 데이터베이스: SQLite WAL 모드 (`ADR-0001`, **ACCEPTED**; `OD-001` 확정)
- 공식 Crate 접두어: **`gantry-*`** (`gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-storage`, `gantry-adapters`, `gantry-app`, `gantry-cli`, `gantry-desktop` — `OD-002` 확정)
- 인터페이스: CLI + Desktop GUI, 단일 `gantry-app::PlatformApi` 계약 공유 (`ADR-0002`, **ACCEPTED**)
- GUI 스택: Tauri 2 + React + TypeScript (`ADR-0002`, **ACCEPTED**)
- 실행 프로세스 모델: Library Core + 선택적 Local Engine Process Hybrid (`ADR-0003`, **ACCEPTED**)
- Harness 변경 거버넌스: Plan → Impact → Diff → Validate → Hash-Bound Approve → Atomic Apply → Audit (`ADR-0004`, **ACCEPTED**)
- 데이터 소유권: Filesystem/Git(구성 SoT) vs SQLite(런타임·운영·파생 인덱스 SoT) vs OS Keychain(비밀 SoT) (`ADR-0005`, **ACCEPTED**)
- 구성 기본 포맷: Manifest/Policy/Validator = `TOML`, Graph Definition = Canonical `JSON`(+ 선택적 YAML), Skills/RefDocs = `Markdown + YAML Frontmatter` (`OD-003` 확정)
- Graph 실행 모델: 구조화 제어 흐름 그래프 (비순환 코어 + Conditional/Parallel + `BoundedLoopNode`) (`ADR-0006`, **ACCEPTED**)
- 레거시 계승 전략: Mission 00 신규 기준선(Greenfield) 독립 진행 (`OD-004` 확정)

## Current Baseline

- Mission 00 설계·검토·승인 완료: Architecture 문서 9종(`gantry-*` 정렬 완료), `ADR-0001`~`ADR-0006` (`ACCEPTED`), 필수 Mermaid 다이어그램 10종, `final-report.md`, `architecture-review.md`, `approval-record.md`, `decision-summary.md` 완비
- `OD-001`~`OD-005` 모두 승인 확정 (`docs/history/MISSION-00/approval-record.md` 참조)
- Git 저장소 초기화(`git init`) 및 승인된 문서 기준선 초기 커밋 완료 (`OD-005` 실행)
- Rust Workspace, 소스 코드, SQLite DB/Migration, 테스트, 빌드는 아직 시작하지 않음 (변경 0건)

## Mission 01 Mandatory Conditions & Review Follow-Up Plan (`REV-01`~`REV-10`)

### Mission 01 필수 조건 (Mandatory)
- **`REV-04`**: SQLite 20개 논리 테이블 전체 물리 DDL 완성 및 `approval_requests`의 다형성 FK 제거 → Nullable 전용 FK(`change_id`, `run_id`, `node_exec_id`) + `CHECK` 제약 적용
- **`REV-07`**: `execution_journal` 대상 일반화(`journal_scope` + Nullable 전용 FK `run_id`/`change_id` + `CHECK` 제약으로 Harness `ApplyIntent` 수용) 및 `gantry-domain::GraphRunStatus::NeedsIntervention` 정식 추가

### 후속 Mission 반영 계획 (`REV-01`~`REV-10` 보존)
- **Mission 01**: `REV-04` *(Mandatory)*, `REV-07` *(Mandatory)*, `REV-03` (`graph_runs.project_id` + Nullable `task_id`), `REV-02` (`GrantApproval`/`DenyApproval` 단일화), `REV-06` (`ChangeRequestStatus` 통일 + `approval_mode`), `REV-05` (`system:engine:singleton` 임대 키 규약)
- **Mission 02**: `REV-02`, `REV-06`, `REV-08` (Windows Atomic Apply Create/Modify/Delete 롤백·락 백오프), `REV-10` (`CreateRollbackChangeRequest` Command)
- **Mission 03 / 04**: `REV-09` (`DecisionNode` 안전 조건 표현식 및 `token_budget` 초과 전이), `REV-01` (Loop `Validating` vs `ValidatorNode` `ValidatorPort` 단일 호출 경로)
- **Mission 05**: `REV-05` (Engine 자동 감지·핸드오프), `REV-10` (GUI `Project & Secret Settings` 뷰)

> 상세 내역: `docs/history/MISSION-00/architecture-review.md` §4 및 `docs/history/MISSION-00/approval-record.md` §4~5 참조.

## Open Items

- Blocking Open Decisions 없음 (`OD-001`~`OD-005` 모두 2026-11-25 승인 완료)
- Mission 01 착수 시 로컬 Rust 툴체인(`rustc`/`cargo`) 및 SQLite 빌드 방식(`bundled` 등) 확인 필요

## Next Approval

사용자의 명시적 **Mission 01 (Rust Workspace, Core Domain & SQLite Storage Foundation)** 착수 지시를 기다린다. (Mission 01 명세에는 `REV-04`, `REV-07` 필수 반영 조건을 포함한다.)
