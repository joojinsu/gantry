# Engineering Platform — Current Project State

- Last Updated: 2026-11-26
- Current Mission: NONE (Mission 03 + M03-HARDEN-01 Complete — Awaiting User Review, Git Approval & Mission 04 Authorization)
- Current Status: MISSION-03 + M03-HARDEN-01 PASS / UNCOMMITTED WORKING TREE / AWAITING USER APPROVAL
- Last Completed Mission: MISSION-03 + M03-HARDEN-01 (2026-11-25 / Hardened 2026-11-26, PASS)
- Next Action: Mission 03 완료 보고서·구현 설계서·Git Diff 검토, Git 커밋/푸시 승인 여부 결정 및 Mission 04 (Engineering Loop Runtime & Mission/Task Orchestration) 착수 승인 대기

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
- **Mission 03 완료 (`PASS`, 2026-11-25 — 미커밋 워킹 트리)**:
  - **Graph Runtime (`gantry-graph` + `gantry-app`)**: Canonical JSON Graph Definition v1, 결정론적 SHA-256 정규화, 8단계 정적 컴파일러(비순환 검증·포트/타입 검증·Tool/Provider 참조 검증), ADR-0006 표준 7종 노드 실행, `BoundedLoopNode` 중첩/반복 상한, 제한 병렬(`max_parallelism`) 및 `ParallelJoinNode`, 제한 재시도·타임아웃·협력적 취소·멱등성 키, 불변 런 스냅샷, SHA-256 검증 체크포인트, `execution_locks` Fencing 토큰, 크래시 복구(멱등 재실행 vs 비멱등 `NeedsIntervention` 에스컬레이션)
  - **REV-09 해결**: 부작용 없는 제한 표현식 엔진(`gantry-graph::expr`, 엄격한 타입 검사·적대적 입력 차단·길이/깊이/연산 상한) 및 예산 초과 시 종단 `Failed(BudgetExceeded)` 전이 구현·검증
  - **REV-01 해결**: 단일 권위 `gantry_domain::ValidatorPort` ↔ `gantry_harness::AuthoritativeHarnessValidator`를 Graph `ValidatorNode`와 `gantry_loop::LoopValidatingRunner`가 공유하고 동일 입력에 동일 `report_digest`를 산출함을 검증
  - **Tool Registry & Agent Provider Contracts**: 타입 스키마·실행 시점 최소 권한 검사·민감정보 Redaction·결정론적 안전 테스트 도구(`BuiltinToolExecutor`), 공급자 중립 `AgentProviderPort` + 오프라인 `MockAgentProvider`(실제 상용 LLM 네트워크/SDK 0건), 마스킹된 `secret_ref` 표시, Agent 제안 Tool 호출의 Application 계층 독립 승인 검증
  - **SQLite Migration v3**: `migrations/0003_mission_03_graph_tool_provider.sql` (`0001`/`0002` 바이트 불변 보존, 실제 v2→v3 업그레이드 보존 테스트 통과)
  - **CLI & Desktop GUI**: CLI `graph`/`tool`/`provider` 명령군, Desktop GUI `Graph Studio` 및 `Tools & Providers` 워크스페이스 + 커서 기반 이벤트 캐치업(`poll_events`)
  - **보완(`M03-HARDEN-01`, 2026-11-26)**: 비멱등 Tool(`is_idempotent = false`)의 `max_attempts > 1` 자동 재시도를 컴파일러·런타임 양 계층에서 무조건 Fail-Closed 차단(`TOOL_NON_IDEMPOTENT_RETRY_UNSAFE`); `ToolExecutor` 종단간 중복 방지 구현 전까지 keyed retry 미지원/이월 명시
  - **검증**: Rust **49/49** 통과(기준선 47/47 + `M03-HARDEN-01` 2건 추가), UI Vitest **4/4** 통과, `fmt`/`check`/`clippy -D warnings`/`build -p gantry-cli`/`build -p gantry-desktop`/`npm run build` 전건 통과 (`NOT PERFORMED`: 수동 데스크톱 GUI 창 시각 검증)
  - **기록**: `docs/history/MISSION-03/implementation-design.md`, `docs/history/MISSION-03/final-report.md`

## Review Findings Traceability (`REV-01`~`REV-10`)

### 완료 항목
- **`REV-01`** *(RESOLVED in M03)*: 단일 권위 `ValidatorPort`(`gantry-harness::AuthoritativeHarnessValidator`)를 Graph `ValidatorNode`와 `gantry-loop::LoopValidatingRunner`가 공유(동일 입력/다이제스트 테스트 통과)
- **`REV-02`** *(RESOLVED in M01+M02+M03)*: `GrantApproval`/`DenyApproval` 단일 계약을 ChangeRequest 및 Graph `ApprovalGateNode` 모두에서 공유·검증 완료
- **`REV-03`** *(RESOLVED in M01+M03)*: `graph_runs.project_id NOT NULL FK` + Nullable `task_id` 유지 및 standalone Graph Studio 실행 검증
- **`REV-04`** *(RESOLVED in M01+M02+M03)*: 20개 정규 테이블 + `approval_requests` 전용 Nullable FK `CHECK`(`change_id` 및 `node_exec_id` 실사용 검증)
- **`REV-06`** *(RESOLVED in M01+M02)*: `Drafting` 배제 + `DirectUserCommit`/`ExplicitGate` 구분 유지
- **`REV-07`** *(RESOLVED in M01+M02+M03)*: `execution_journal` `HarnessChange` 및 `GraphRun` 양 스코프 실사용 + 크래시 복구 + `NeedsIntervention`
- **`REV-08`** *(RESOLVED in M02)*: Windows Create/Modify/Delete 스테이징·백업·`MoveFileExW`·백오프·역순 롤백 유지(회귀 0건)
- **`REV-09`** *(RESOLVED in M03)*: `DecisionNode`/`BoundedLoopNode` 안전 제한 표현식 엔진 및 하드 예산 초과 시 종단 `Failed(BudgetExceeded)` 전이 구현·검증
- **`REV-10` (Part 1)** *(RESOLVED in M02)*: `CreateRollbackChangeRequest` 및 Project/Adapter/Provider 비비밀 메타데이터 뷰 완료

### 후속 Mission 이월 항목 (보존)
- **Mission 04**: Engineering Loop Runtime 전체 오케스트레이션(Mission/Task 생명주기, Analysis→Completion, Retry/Evaluation 정책, Graph Runtime 및 `ValidatorPort` 통합)
- **Mission 05**: `REV-05` (`system:engine:singleton` 임대 키 및 Local Engine Process IPC 자동 감지·핸드오프), `REV-10` (Part 2: OS Keychain / 전체 Provider Secret 설정 UI), 선택적 실상용 Provider 어댑터(별도 승인 시)

## Open Items

- **Git 커밋/푸시 승인 대기**: Mission 03 산출물은 미커밋 워킹 트리 상태(사용자 승인 없이 커밋/푸시하지 않음)
- **수동 Desktop GUI 창 시각 스모크 테스트 (`NOT PERFORMED`)**: 헤드리스 에이전트 세션에서 자동화 UI 테스트(4/4)·TypeScript·Vite 프로덕션 빌드·Tauri 2 Windows 바이너리 링크까지 검증 완료; 사용자 데스크톱에서 `cargo run -p gantry-desktop` 시각 확인 권장
- **유지보수 참고**: `serde_yaml 0.9` deprecation(`gantry-harness::parser` 내 캡슐화) 및 `apps/desktop/ui` devDependency(`vitest`/`jsdom`) `npm audit` 3건(프로덕션 번들 미포함)

## Next Approval

사용자가 `docs/history/MISSION-03/final-report.md`, `docs/history/MISSION-03/implementation-design.md` 및 Git Diff를 검토한 뒤 Mission 03 Git 커밋/푸시 여부와 **Mission 04 (Engineering Loop Runtime & Mission/Task Orchestration)** 착수를 명시적으로 승인한다. (Mission 04는 시작하지 않는다.)
