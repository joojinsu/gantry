# Engineering Platform — Current Project State

- Last Updated: 2026-12-07
- Official Direction: **Single-user, Local-first AI Engineering Platform (Personal MVP)** — see [PRODUCT_DIRECTION.md](PRODUCT_DIRECTION.md) and [ADR-0011](decisions/ADR-0011-personal-mvp-sequential-loop-and-harness-onboarding.md)
- Default Execution Model: **Sequential Task Execution via Engineering Loop + Mandatory Harness Governance** (Graph Runtime is optional/legacy, NOT required)
- Current Work: Personal MVP Integrated Correction on top of Mission 05 (`master` baseline `526569079ef6267608ba4a31170af164f80030a2`)
- Historical Baseline Note: Mission 00–05 records below are preserved for traceability; historical `Harness → Loop → Graph` framing is superseded for Personal MVP default execution by `PRODUCT_DIRECTION.md` and `ADR-0011`.

## Confirmed Direction (Superseded for Personal MVP on 2026-12-07; Original M00 Record Preserved)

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
- **Mission 04 + Addendum 02 & Addendum 03 커밋/푸시(`bab4e5f` → `origin/master`, 2026-11-26, PASS)**:
  - **Engineering Loop Runtime (`gantry-domain` + `gantry-loop` + `gantry-app`)**: `TaskAttemptId`/`EvaluationId`/`EvaluationVerdict`, Mission 12상태·Task 9상태 스키마 1:1 정합성(`§4.4`, `Paused -> Retrying` 안전 재시도 전이 포함), 결정론적 `MissionPlannerPort` & `plan_hash`/`snapshot_id` 동결, 순차 Task(`seq_no`) 디스패치 및 Graph Runtime 1:1 위임, 단일 활성 `TaskAttempt`(`idx_task_attempts_single_active`), 미연결 orphan `GraphRun` left anti-join Fail-Closed 탐지(`F04-01`), `WaitingApproval` 비조기평가 및 `grant_approval` 후 재개
  - **Addendum 02 & Addendum 03 (`RS-01` ~ `RS-03`, `RS02-AUDIT-01` Resolved)**: ① `request_task_retry_impl`에서 이미 `RetryableFailure`로 선차감된 `TaskStatus::Retrying` 재시도의 `retries_used` 이중 차감 방지(경계 예산 `0`/`1` + 새 재시도 `+1` + 실행 단일성), ② `cancel_mission_impl`의 `GraphRunLockGuard` 기반 `mission:{id} → run:{id}` 사전순 오름차순 all-or-nothing 선획득·재검증·취소·Step C 직전 최종 Orphan 검사 및 실패 시 `ORPHAN_GRAPH_CANCEL_INCOMPLETE` Fail-Closed 전환(종료 Orphan 증거 보존), ③ `inspect_mission_recovery_impl`·`start_mission`·`recover_mission`의 `Requested` Mission 대상 Orphan 최우선 검사
  - **검증**: Rust **67/67** 통과(기존 60 + Addendum 02 3종 + Addendum 03 `RS02-03-T1~T4` 4종), UI Vitest **5/5** 통과, `fmt`/`check`/`clippy -D warnings`/`build -p gantry-cli`/`build -p gantry-desktop`/`npm run build` 통과, `test-fault-injection` CLI/Desktop 미노출 및 Migration v1~v4 SHA-256 불변 확인 (`NOT PERFORMED`: 수동 데스크톱 GUI 창 시각 검증)
  - **기록**: `docs/history/MISSION-04/implementation-design.md`, `docs/history/MISSION-04/final-report.md`, `docs/history/MISSION-04/residual-safety-hardening-report.md`
- **Mission 05 Phase A — Architecture & ADR Design (`APPROVED (PHASE A)`, 2026-11-26, 미커밋 문서 작업)**:
  - **승인 반영 완료 (`docs/missions/MISSION-05/phase-a-approval.md`)**: `ADR-0007`~`ADR-0010` **`ACCEPTED`** 확정 (`apps/daemon` 얇은 엔트리포인트 `gantry-daemon`, Pre-Handshake OS SID/PID 검증 및 비밀 수준 256-bit 토큰, `--offline-readonly` 제외 및 `RS02-AUDIT-01` 3건 Phase B-3 포함, Refuse + `--drain --timeout 30s` 만료/불확실 시 종료 중단/`--force-stop` 제외, 15분 Auto Idle TTL, `event_seq` 권위 원본 + 오버플로우/갭 재동기화) 및 `OQ-M05-01`~`05` 종결
  - **문서**: `docs/history/MISSION-05/architecture-design.md`, `docs/history/MISSION-05/decision-record.md`, `docs/history/MISSION-05/final-report.md`, `docs/decisions/ADR-0007`~`ADR-0010`
  - **주의**: Phase A 승인은 문서/아키텍처 확정만을 의미하며 **Phase B 구현은 아직 승인·착수되지 않음** (`HEAD = bab4e5f` 불변)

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
- **Mission 05 Phase B+ (구현 명세·범위·단계별 승인 대기)**: `REV-05` (`system:engine:singleton` 임대 키 및 `apps/daemon` + Windows Named Pipe IPC 자동 기동·핸드셰이크 — Phase A `ADR-0007`~`ADR-0010` `ACCEPTED`, **구현 미착수**), `RS02-AUDIT-01` 3건(`start_graph_run(task_id=...)`, `resume_graph_run`, `cancel_graph_run`/`deny_approval` 락 정렬, `ADR-0009` §4), `StoragePort::renew_execution_lock`
- **Mission 06+**: `REV-10` (Part 2: OS Keychain / 전체 Provider Secret 설정 UI — `ADR-0008`에 IPC 비밀 경계만 명시), 선택적 실상용 Provider 어댑터(별도 승인 시), Phase B 범위 외 이연 항목(`--force-stop`, 독립 오프라인 DB 진단 도구), 및 Keyed Non-Idempotent Tool Retry (`ToolExecutor` 종단간 중복 방지 계약 완료 후)

## Next Product Milestones (Personal MVP Active Track)

- **Default Track (`PRODUCT_DIRECTION.md` / `ADR-0011`):** Ordinary Git repo Harness onboarding → Graph-free sequential Mission/Task execution → supervised local Agent CLI & Test runner → Git status/diff/explicit stage/approved commit (Push disabled) → Daemon IPC Async Jobs & CLI/Desktop client boundary.
- **Preserved Historical Reference:** Below are the Mission 05 Phase A open items as recorded on `2026-11-26` before Mission 05 Phase B / Slice 1a–2 (`52656907`) and the 2026-12-07 Personal MVP direction correction.

## Historical Open Items (Preserved from 2026-11-26 Snapshot)

- **Mission 05 Phase A 문서 커밋 검토 대기**: `ADR-0007`~`ADR-0010` (`ACCEPTED`), `OQ-M05-01`~`05` 종결 및 Phase A 동기화 문서가 미커밋 워킹 트리 상태(사용자 승인 없이 커밋/푸시/구현 금지)
- **Phase B 미승인 상태**: Phase B 구현은 별도의 구현 명세, 범위 승인, Gate-by-Gate 실행 승인을 기다림
- **수동 Desktop GUI 창 시각 스모크 테스트 (`NOT PERFORMED`)**: Mission 04 자동화 UI 테스트(5/5)·빌드 완료 상태 유지; 사용자 데스크톱에서 `cargo run -p gantry-desktop` 시각 확인 권장
- **유지보수 참고**: `serde_yaml 0.9` deprecation(`gantry-harness::parser` 내 캡슐화) 및 `apps/desktop/ui` devDependency(`vitest`/`jsdom`) `npm audit` 3건(프로덕션 번들 미포함)

## Next Approval

사용자가 Phase A 동기화 문서(`docs/history/MISSION-05/*`, `docs/decisions/ADR-0007`~`ADR-0010`, `docs/PROJECT_STATE.md`, `docs/history/mission-index.md`) 및 Git Diff를 검토한 뒤 Phase A 문서 커밋 여부를 승인하고, 이후 **Mission 05 Phase B 구현 명세 및 범위 승인** 여부를 별도로 결정한다. (구현 및 Git 커밋은 수행하지 않는다.)
