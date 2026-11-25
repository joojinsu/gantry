# Engineering Platform — Current Project State

- Last Updated: 2026-11-25
- Current Mission: NONE (Mission 01 Complete — Awaiting User Review & Mission 02 Approval)
- Current Status: MISSION-01 PASS / UNCOMMITTED WORKING TREE / AWAITING MISSION 02 APPROVAL
- Last Completed Mission: MISSION-01 (2026-11-25, PASS)
- Next Action: Mission 01 보고서 검토, Git 커밋 승인 여부 결정 및 Mission 02 (Harness Core & Change Governance) 승인 대기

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

- Mission 00 완료 및 승인(`92e3654`): Architecture 문서 9종(`gantry-*`), `ADR-0001`~`ADR-0006` (`ACCEPTED`), `OD-001`~`OD-005` (`APPROVED`)
- **Mission 01 완료 (`PASS`, 2026-11-25)**:
  - 9개 `gantry-*` 패키지 Cargo Workspace 구축 및 비순환 DAG 검증
  - `gantry-domain` 기초 타입·UTC 타임스탬프·상태 기계(`REV-06`, `REV-07`) 구현
  - `gantry-storage` (`rusqlite 0.32.1` bundled SQLite `3.46.0`, WAL, FK=ON) + `migrations/0001_initial_schema.sql` 20개 정규 테이블 완료(`REV-03`, `REV-04`, `REV-06`, `REV-07`)
  - 공유 `gantry-app::PlatformApi` + `REV-02` `GrantApproval`/`DenyApproval` 계약 + `gantry-cli` & `gantry-desktop` (Tauri 2 + React 19 + TS) 최소 쉘 검증 완료
  - 검증: `cargo fmt --check`, `cargo check`, `cargo test` (22/22), `cargo clippy -D warnings`, `cargo build -p gantry-desktop`, `npm run build`, CLI 스모크 실행 모두 통과
  - 기록: `docs/history/MISSION-01/implementation-design.md`, `docs/history/MISSION-01/final-report.md`
  - *(주의: Mission 01 산출물은 아직 Git 커밋 전 상태)*

## Mission 01 Mandatory Conditions & Review Follow-Up Plan (`REV-01`~`REV-10`)

### Mission 01 완료 항목
- **`REV-04`** *(COMPLETED in M01)*: 20개 정규 테이블 물리 DDL 완성 및 `approval_requests` 전용 Nullable FK(`change_id`, `run_id`, `node_exec_id`) + `CHECK(=1)` SQLite 테스트 검증 완료
- **`REV-07`** *(COMPLETED in M01)*: `execution_journal` 대상 일반화(`journal_scope` + `run_id`/`change_id` + `CHECK`) 및 `gantry-domain::GraphRunStatus::NeedsIntervention` 구현·테스트 완료
- **`REV-03`** *(COMPLETED in M01)*: `graph_runs.project_id NOT NULL FK` + Nullable `task_id` 구현·테스트 완료
- **`REV-02` (Contract)** *(FOUNDATION in M01)*: `GrantApproval`/`DenyApproval` 단일 명령 계약 확정(CLI 편의 서브커맨드 매핑은 Mission 02)
- **`REV-06` (Model/Schema)** *(FOUNDATION in M01)*: `Drafting` 배제 및 `ApprovalMode` 모델/DDL 반영(전체 적용 파이프라인은 Mission 02)

### 후속 Mission 반영 계획 (보존)
- **Mission 02**: `REV-02` (CLI 편의 명령 위임), `REV-06` (직접 편집/AI 변경 적용 파이프라인), `REV-08` (Windows Atomic Apply Create/Modify/Delete 롤백·락 백오프), `REV-10` (`CreateRollbackChangeRequest` Command)
- **Mission 03 / 04**: `REV-09` (`DecisionNode` 안전 조건 표현식 및 `token_budget` 초과 전이), `REV-01` (Loop `Validating` vs `ValidatorNode` `ValidatorPort` 단일 호출 경로)
- **Mission 05**: `REV-05` (`system:engine:singleton` 임대 키 및 Engine 자동 감지·핸드오프), `REV-10` (GUI `Project & Secret Settings` 뷰)

> 상세 내역: `docs/history/MISSION-00/approval-record.md` §4~5, `docs/history/MISSION-01/implementation-design.md` §5 참조.

## Open Items

- **Git 커밋 승인 대기**: Mission 01 산출물은 미커밋 워킹 트리 상태(사용자 승인 후 커밋 여부 결정)
- **대화형 데스크톱 창 육안 확인 (선택)**: 헤드리스 환경에서 `gantry-desktop` 빌드·테스트 및 UI 프로덕션 빌드까지 통과했으며, 실제 창 실행은 사용자 세션에서 `cargo run -p gantry-desktop`으로 확인 가능
- **검증 완료된 로컬 툴체인**: `rustc`/`cargo` `1.100.0`, `rustfmt` `1.11.0`, `clippy` `0.1.100`, MSVC Build Tools 2022, Node `v24.20.0`, npm `11.19.0`, WebView2 `158.0.4370.33`

## Next Approval

사용자가 `docs/history/MISSION-01/final-report.md`와 `docs/history/MISSION-01/implementation-design.md`를 검토한 뒤 Mission 01 커밋 여부 및 **Mission 02 (Project Registry, Harness Core & Change Governance)** 착수를 명시적으로 승인한다. (Mission 02는 자동 시작하지 않는다.)
