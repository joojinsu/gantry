# Engineering Platform — Current Project State

- Last Updated: 2026-11-25
- Current Mission: NONE (Mission 02 Complete — Awaiting User Review, Git Approval & Mission 03 Authorization)
- Current Status: MISSION-02 PASS / UNCOMMITTED WORKING TREE / AWAITING USER APPROVAL
- Last Completed Mission: MISSION-02 (2026-11-25, PASS)
- Next Action: Mission 02 완료 보고서·Diff 검토, Git 커밋/푸시 승인 여부 결정 및 Mission 03 (Graph Runtime & Tool/Agent Contracts) 승인 대기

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
- Mission 01 완료 및 커밋/푸시(`5517914` → `origin/master`): 9개 `gantry-*` Workspace, `gantry-domain`, `gantry-storage` (`rusqlite` + `0001_initial_schema.sql` 20 tables), 공유 `gantry-app::PlatformApi`, CLI/Desktop 최소 쉘
- **Mission 02 완료 (`PASS`, 2026-11-25 — 미커밋 워킹 트리)**:
  - Project Registry (등록/중복 방지/목록/상세/수정/보관/재활성화/가용성 표시)
  - Harness Core (`.gantry/` 표준 레이아웃, `toml 0.8` Manifest/Policy/Validator 파서, `serde_yaml 0.9` Skill/RefDoc 파서, 통합 검증기, 정책 약화 차단, `ChangePlannerPort` 시임)
  - Change Governance (자연어 요청 접수, 정직한 `Manual`/`Imported`/`RollbackGenerated` 계획, 결정론적 Diff & `plan_hash`, `GrantApproval`/`DenyApproval` 해시 바인딩, TOCTOU 재검증, 실행 락, 감사/이벤트)
  - Windows Atomic Apply & Recovery (`LocalFilesystemAdapter`, 동일 볼륨 스테이징, 바이트-정확 백업, Win32 `MoveFileExW` + 제한 백오프, 9단계 장애 주입 복구 및 `NeedsIntervention`, `CreateRollbackChangeRequest`)
  - SQLite Migration v2 (`migrations/0002_mission_02_harness_governance.sql`, `0001` 불변 보존, v1→v2 업그레이드 테스트 통과)
  - CLI (`project`/`harness`/`change`/`approval`) 및 Desktop GUI (`apps/desktop`: Projects, Harness Workspace, Change Governance & Audit) 구현
  - 검증: Rust 34/34 통과, UI Vitest 2/2 통과, `fmt`/`check`/`clippy -D warnings`/`build -p gantry-cli`/`build -p gantry-desktop`/`npm run build` 전건 통과
  - 기록: `docs/history/MISSION-02/implementation-design.md`, `docs/history/MISSION-02/final-report.md`

## Review Findings Traceability (`REV-01`~`REV-10`)

### 완료 항목
- **`REV-02`** *(RESOLVED in M01+M02)*: `GrantApproval`/`DenyApproval` 단일 계약 및 CLI/GUI 매핑 완료
- **`REV-03`** *(RESOLVED in M01)*: `graph_runs.project_id NOT NULL FK` + Nullable `task_id`
- **`REV-04`** *(RESOLVED in M01+M02)*: 20개 정규 테이블 + `approval_requests` 전용 Nullable FK `CHECK`
- **`REV-06`** *(RESOLVED in M01+M02)*: `Drafting` 배제 + `DirectUserCommit`/`ExplicitGate` 구분 구현·검증
- **`REV-07`** *(RESOLVED in M01+M02)*: `execution_journal` `HarnessChange` 스코프 실사용 + 9단계 복구 + `NeedsIntervention`
- **`REV-08`** *(RESOLVED in M02)*: Windows Create/Modify/Delete 스테이징·백업·`MoveFileExW`·백오프·역순 롤백 완료
- **`REV-10` (Part 1)** *(RESOLVED in M02)*: `CreateRollbackChangeRequest` 및 Project/Adapter 비비밀 메타데이터 뷰 완료

### 후속 Mission 이월 항목 (보존)
- **Mission 03 / 04**: `REV-09` (`DecisionNode` 안전 조건 표현식 및 `token_budget` 초과 전이), `REV-01` (Loop `Validating` vs `ValidatorNode` `ValidatorPort` 단일 호출 경로)
- **Mission 05**: `REV-05` (`system:engine:singleton` 임대 키 및 Engine 자동 감지·핸드오프), `REV-10` (Part 2: OS Keychain / 전체 Provider Secret 설정 UI)

## Open Items

- **Git 커밋/푸시 승인 대기**: Mission 02 산출물은 미커밋 워킹 트리 상태(사용자 승인 없이 커밋/푸시하지 않음)
- **수동 Desktop GUI 창 시각 스모크 테스트 (권장)**: 헤드리스 세션에서 자동화 UI 테스트·빌드·Tauri 바이너리 링크까지 검증 완료; 사용자 데스크톱 세션에서 `cargo run -p gantry-desktop`으로 일회용 샘플 프로젝트 대상 시각 확인 권장
- **유지보수 참고**: `serde_yaml 0.9` deprecation(`gantry-harness::parser` 내 캡슐화) 및 `apps/desktop/ui` devDependency(`vitest`/`jsdom`) `npm audit` 3건

## Next Approval

사용자가 `docs/history/MISSION-02/final-report.md`와 `docs/history/MISSION-02/implementation-design.md`, 및 Git Diff를 검토한 뒤 Mission 02 Git 커밋/푸시 여부와 **Mission 03 (Graph Runtime & Tool/Agent Contracts)** 착수를 명시적으로 승인한다. (Mission 03은 시작하지 않는다.)
