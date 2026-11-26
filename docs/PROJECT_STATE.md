# Engineering Platform — Current Project State

- Last Updated: 2026-11-26
- Current Mission: NONE (Mission 04 Complete — Awaiting User Review, Git Approval & Mission 05 Authorization)
- Current Status: MISSION-04 PASS / UNCOMMITTED WORKING TREE / AWAITING USER APPROVAL
- Last Completed Mission: MISSION-04 (2026-11-26, PASS)
- Next Action: Mission 04 완료 보고서·구현 설계서·Git Diff 검토, Git 커밋/푸시 승인 여부 결정 및 Mission 05 (Local Engine Process Daemon & Live Provider/Secret Store) 착수 승인 대기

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
- Mission 02 완료 및 커밋/푸시(`a68f2ea` → `origin/master`): Project Registry, Harness Core, Change Governance, `GrantApproval`/`DenyApproval`, Windows Atomic Apply & 9단계 복구(`REV-08`), Governed Rollback(`REV-10` Part 1), Migration v2, CLI & Desktop GUI
- Mission 03 완료 및 커밋/푸시(`534c0df` → `origin/master`): Graph Runtime(정규 JSON v1, 8단계 컴파일러, ADR-0006 7종 노드, 체크포인트·크래시 복구), `REV-09` 안전 표현식/예산 초과 종단 `Failed`, `REV-01` 단일 `ValidatorPort`, Tool Registry, 오프라인 Mock Agent Provider, Migration v3, CLI/Desktop `Graph Studio` & `Tools & Providers`, `M03-HARDEN-01` 비멱등 Tool 재시도 Fail-Closed 보완 (Rust 49/49, UI 4/4)
- **Mission 04 완료 (`PASS`, 2026-11-26 — 미커밋 워킹 트리)**:
  - **Engineering Loop Runtime (`gantry-domain` + `gantry-loop` + `gantry-app`)**: `TaskAttemptId`/`EvaluationId`/`EvaluationVerdict`, Mission 12상태·Task 9상태 스키마 1:1 정합성(`§4.4`, `Paused -> Retrying` 안전 재시도 전이 포함), 결정론적 `MissionPlannerPort` & `plan_hash`/`snapshot_id` 동결, 순차 Task(`seq_no`) 디스패치 및 Graph Runtime 1:1 위임, 단일 활성 `TaskAttempt`(`idx_task_attempts_single_active`), 미연결 orphan `GraphRun` left anti-join Fail-Closed 탐지(`F04-01`), `WaitingApproval` 비조기평가 및 `grant_approval` 후 재개
  - **REV-01 & Retry Safety (`M03-HARDEN-01` 보존)**: `LoopValidatingRunner` 경유 단일 `AuthoritativeHarnessValidator` 실행(동일 `validator_id` 보고서 중복 실행 생략), Fail-Closed `assess_retry_safety`(`SafeToRetry`/`RequiresIntervention`/`NotRetryable`), `validation_failed -> NotRetryable`/`RequiresIntervention`, 이전 비멱등 부작용·누락/손상 저널·`NeedsIntervention`·orphan `GraphRun` 시 자동 재시도 차단, `BudgetExceeded` 종단 `Failed`, `mission:{id}` → `run:{id}` 락 순서·펜싱 토큰·협력적 `pause`/`cancel`/재시작 복구·`create_mission`/`create_task` TX 원자적 `idempotency_keys`
  - **SQLite Migration v4**: `migrations/0004_mission_04_engineering_loop.sql` (`mission_runtime_state`, `task_runtime_bindings`, `task_attempts`, `loop_evaluation_details`; `0001`~`0003` 바이트 불변 보존; v3→v4 업그레이드 데이터 보존 테스트 통과)
  - **CLI & Desktop GUI**: 전역 `--idempotency-key`, `mission`/`task`/`loop` CLI 명령군, Tauri 2 thin 바인딩 23종 및 React `LoopWorkspace` 7개 뷰 + 커서 기반 `poll_events` 캐치업
  - **검증 (`Addendum 01` F04-01~F04-04 반영)**: Rust **60/60** 통과(교차 계층 7종 RetrySafety, F04-01 실제 크래시 orphan GraphRun 테스트, F04-02 create 멱등성, F04-03 Paused 재시도, v3→v4 업그레이드, CLI E2E 포함), UI Vitest **5/5** 통과, `fmt`/`check`/`clippy -D warnings`/`cargo tree`/`build -p gantry-cli`/`build -p gantry-desktop`/`npm run build` 및 라이브 CLI 임시 DB 스모크 전건 통과 (`NOT PERFORMED`: 수동 데스크톱 GUI 창 시각 검증)
  - **기록**: `docs/history/MISSION-04/implementation-design.md`, `docs/history/MISSION-04/final-report.md`

## Review Findings Traceability (`REV-01`~`REV-10`)

### 완료 항목
- **`REV-01`** *(RESOLVED in M03+M04)*: 단일 권위 `ValidatorPort`(`gantry-harness::AuthoritativeHarnessValidator`)를 Graph `ValidatorNode`와 Loop `Validating` (`gantry_loop::LoopValidatingRunner`) 양측에서 실제 오케스트레이션 검증 완료
- **`REV-02`** *(RESOLVED in M01+M02+M03+M04)*: `GrantApproval`/`DenyApproval` 단일 계약을 ChangeRequest, Graph `ApprovalGateNode` 및 Loop Approval 복귀에서 공유·검증 완료
- **`REV-03`** *(RESOLVED in M01+M03)*: `graph_runs.project_id NOT NULL FK` + Nullable `task_id` 유지 및 standalone Graph Studio 실행 검증
- **`REV-04`** *(RESOLVED in M01+M02+M03)*: 20개 정규 테이블 + `approval_requests` 전용 Nullable FK `CHECK`(`change_id` 및 `node_exec_id` 실사용 검증)
- **`REV-06`** *(RESOLVED in M01+M02)*: `Drafting` 배제 + `DirectUserCommit`/`ExplicitGate` 구분 유지
- **`REV-07`** *(RESOLVED in M01+M02+M03+M04)*: `execution_journal` `HarnessChange` 및 `GraphRun` 양 스코프 실사용 + 크래시 복구 + `NeedsIntervention` + Mission 04 `RetrySafetyAssessment` 연계
- **`REV-08`** *(RESOLVED in M02)*: Windows Create/Modify/Delete 스테이징·백업·`MoveFileExW`·백오프·역순 롤백 유지(회귀 0건)
- **`REV-09`** *(RESOLVED in M03+M04)*: `DecisionNode`/`BoundedLoopNode` 안전 제한 표현식 엔진 및 하드 예산 초과 시 종단 `Failed(BudgetExceeded)` 전이 (Mission 04 RetrySafety에서도 `NotRetryable` 강제)
- **`REV-10` (Part 1)** *(RESOLVED in M02)*: `CreateRollbackChangeRequest` 및 Project/Adapter/Provider 비비밀 메타데이터 뷰 완료

### 후속 Mission 이월 항목 (보존)
- **Mission 05+**: `REV-05` (`system:engine:singleton` 임대 키 및 Local Engine Process IPC 자동 감지·핸드오프), `REV-10` (Part 2: OS Keychain / 전체 Provider Secret 설정 UI), 선택적 실상용 Provider 어댑터(별도 승인 시), 및 Keyed Non-Idempotent Tool Retry (`ToolExecutor` 종단간 중복 방지 계약 완료 후)

## Open Items

- **Git 커밋/푸시 승인 대기**: Mission 04 산출물은 미커밋 워킹 트리 상태(사용자 승인 없이 커밋/푸시하지 않음)
- **수동 Desktop GUI 창 시각 스모크 테스트 (`NOT PERFORMED`)**: 헤드리스 에이전트 세션에서 자동화 UI 테스트(5/5)·TypeScript·Vite 프로덕션 빌드·Tauri 2 Windows 바이너리 링크까지 검증 완료; 사용자 데스크톱에서 `cargo run -p gantry-desktop` 시각 확인 권장
- **유지보수 참고**: `serde_yaml 0.9` deprecation(`gantry-harness::parser` 내 캡슐화) 및 `apps/desktop/ui` devDependency(`vitest`/`jsdom`) `npm audit` 3건(프로덕션 번들 미포함)

## Next Approval

사용자가 `docs/history/MISSION-04/final-report.md`, `docs/history/MISSION-04/implementation-design.md` 및 Git Diff를 검토한 뒤 Mission 04 Git 커밋/푸시 여부와 **Mission 05 (Local Engine Process Daemon & Live Provider / Secret Store)** 착수를 명시적으로 승인한다. (Mission 05는 시작하지 않는다.)
