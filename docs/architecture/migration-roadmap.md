# Engineering Platform — Legacy Design Reuse & Implementation Roadmap

> **Product Direction Update (2026-12-07):** Per [PRODUCT_DIRECTION.md](../PRODUCT_DIRECTION.md) and [ADR-0011](../decisions/ADR-0011-personal-mvp-sequential-loop-and-harness-onboarding.md), Gantry's active default execution model is **sequential Task execution with mandatory Harness governance**, without requiring Graph Runtime or DAG definitions. Graph Runtime remains preserved as an isolated optional/legacy capability rather than the default next product milestone. Historical Mission 00 records below are kept intact.

- Document ID: EP-ARCH-008
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0001`, `ADR-0003`, `ADR-0004`, `ADR-0005`, `ADR-0006`

---

## 1. 기존 Python Harness (Mission 30~33) 근거 조사 결과

### 1.1 접근 가능 근거 및 `UNVERIFIED` 명시

Mission 00 수행 시점 기준, 대상 저장소(`C:\projects_ai\gantry`)는 신규 Engineering Platform 문서 기준선만 포함한 독립 디렉터리이며 **기존 Python Harness의 Mission 30~33 설계 문서, 소스 코드, DB 스키마, `AGENTS.md`, 코딩 컨벤션 파일은 저장소 내에 존재하지 않는다**.

작업 프로토콜(`docs/WORK_PROTOCOL.md` 및 `docs/missions/MISSION-00/mission.md` Section 2)에 따라 접근 불가능한 과거 구현 세부사항은 추측으로 서술하지 않고 **`UNVERIFIED` / `OPEN ITEM`** 으로 명시한다. 아래 매핑은 Mission 00 명세에 명시적으로 언급된 4개 핵심 개념 영역(Mission 30~33)을 기준으로 신규 Rust 아키텍처에 배치한 **목표 수용 구조**이며, 향후 기존 Python Harness 자료가 읽기 전용 참조로 제공되면 대조 검증을 수행한다.

---

## 2. Legacy Concept → Rust Architecture 매핑

| Legacy Source (Status) | Legacy Concept (명세 언급 기준) | Domain Responsibility | Target Rust Module | Core Contract / Invariant | Migration Priority |
|---|---|---|---|---|---|
| **Mission 30**<br>*(Source: `UNVERIFIED`)* | Validator 체계 | Harness 구성·정책·프로젝트 산출물의 결정론적 검증 및 구조화된 진단 리포트 생성 | `gantry-harness::validator`<br>`gantry-graph::node::validator` | `ValidatorPort`, `ValidationReport { status, violations[] }`<br>검증 실패 시 승인/적용 차단 | **P0 (Phase 1)** |
| **Mission 31**<br>*(Source: `UNVERIFIED`)* | StateManager, Lock | 실행 상태 영속화, 낙관적 버전 관리, 자원/프로젝트 단위 동시성 락(Lease) 통제 | `gantry-storage::state`<br>`gantry-storage::lock`<br>`gantry-domain::lock` | `StateRepository`, `LockManager` (Lease TTL, Heartbeat, Fencing Token, `BEGIN IMMEDIATE` 트랜잭션) | **P0 (Phase 1)** |
| **Mission 32**<br>*(Source: `UNVERIFIED`)* | Approval 체계 | 고위험 작업 및 AI 변경에 대한 명시적 인간 승인 요청, 범위 바인딩, 불변 승인 기록 | `gantry-domain::approval`<br>`gantry-app::governance`<br>`gantry-storage::approval` | `ApprovalGate`, `ApprovalRequest(bound_hash, pre_image_hashes, expires_at)`, `ApprovalDecision`(Append-Only) | **P0 (Phase 1)** |
| **Mission 33**<br>*(Source: `UNVERIFIED`)* | Gate, Execution Lock, Journal, Recovery | 실행 전 정책/승인 게이트 강제, Append-Only 저널, 체크포인트, Stale Execution 감지 및 안전한 재개/롤백 | `gantry-app::recovery`<br>`gantry-graph::checkpoint`<br>`gantry-storage::journal` | `ExecutionJournal`(해시 체인), `CheckpointStore`, `RecoveryCoordinator`, `IdempotencyStore`, `AtomicApply` | **P0~P1 (Phase 1~2)** |

---

## 3. 보존할 불변성 vs 재설계할 구현 vs 추가 검증 필요 항목

### 3.1 신규 아키텍처에서 반드시 보존할 핵심 불변성 (Preserved Invariants)
*(기반: `PROJECT_CHARTER.md` 및 `MISSION-00/mission.md` 요구사항)*
1. **Validation-Before-Approval & Approval-Before-Apply**: 검증 통과 없는 승인 금지, 승인 없는 AI 변경/보호 경로 적용 금지.
2. **Fail-Closed Path & Permission Enforcement**: 경로 정규화 실패, 정책 모호성, 락 획득 실패, 해시 불일치 시 항상 안전하게 중단(Fail-Closed).
3. **Immutable Governance History**: 승인 결정과 감사 기록, 저널 엔트리는 덮어쓰지 않고 누적 보존.
4. **Crash-Safe Recoverability**: 실행 중 비정상 종료 시 Stale Lock/Run을 감지하고 Journal/Checkpoint 기반으로 일관된 상태 복구 또는 안전한 운영자 에스컬레이션 보장.

### 3.2 Rust 네이티브로 전면 재설계할 구현 영역 (Redesigned Implementations)
기존 Python 구현을 기계적으로 1:1 포팅하지 않고, Rust + SQLite + Dual Interface 환경에 맞게 재설계한다.
- **타입 안전 상태 기계**: 문자열 상태 분기 대신 Rust `enum` + 명시적 전이 메서드로 불법 상태 전이를 컴파일/도메인 레벨에서 차단.
- **단일 통합 Application 계약**: CLI 전용 절차형 스크립트 구조 대신 `PlatformApi`(Command/Query/Event/Subscription)로 CLI와 GUI를 동등 통합.
- **SQLite WAL + Fencing Token 동시성**: 파일 락(flock 등 OS 차이 취약) 의존 대신 SQLite 트랜잭션 기반 Lease Lock + Fencing Token으로 Windows/macOS/Linux 일관 동작 보장.
- **원자적 멀티 파일 적용**: Temp-file + `fsync` + `rename` + Pre-image 롤백 프로토콜을 `gantry-adapters::fs`와 `gantry-storage::journal` 결합으로 표준화.

### 3.3 기존 Python 자료 확보 시 대조 검증할 항목 (`UNVERIFIED` / `OPEN ITEM`)
- `OI-LEG-01`: Mission 30 Validator의 구체적 검증 규칙 목록, 오류 코드 체계, 심각도 분류(`error`/`warning`/`info`) 호환 필요 여부.
- `OI-LEG-02`: Mission 31 StateManager의 정확한 상태 필드, Lock 키 네이밍 규칙, TTL 기본값 및 재진입(Reentrancy) 규칙.
- `OI-LEG-03`: Mission 32 Approval의 승인 스코프 세분화(파일 단위 vs 변경셋 단위 vs 명령 단위) 및 만료/취소 엣지 케이스.
- `OI-LEG-04`: Mission 33 Gate 평가 순서, Journal 레코드 스키마, Recovery 시 자동 복구 허용 조건과 수동 개입 기준.

---

## 4. 단계별 구현 로드맵 (Mission 01+ 제안)

초기 버전의 복잡도를 엄격히 통제하면서 **Core → Storage/Governance → Harness → Graph/Loop → CLI/GUI → Optional Local Engine** 순서로 점진적 수직 슬라이스(Vertical Slice)를 구축한다.

| Phase / 제안 Mission | 핵심 목표 | 주요 산출 범위 | 복잡도 통제 전략 |
|---|---|---|---|
| **Mission 01**<br>Workspace, Domain & SQLite Foundation | Rust Workspace 골격, `gantry-domain` 핵심 타입/상태기계, `gantry-storage` SQLite WAL + 초기 Migration + Lock/Journal/Audit/Approval 저장소 구현 | `Cargo.toml`, `gantry-domain`, `gantry-storage`, 단위/통합 테스트 | IPC·LLM·GUI 없이 순수 Rust + SQLite 인메모리/임시파일 테스트로 불변성 먼저 검증 |
| **Mission 02**<br>Harness Core & Change Governance | `gantry-harness` Manifest/Skill/Policy/Validator 로딩, SemVer/충돌 검사, `gantry-adapters` FS/PathPolicy/Atomic Apply, Plan→Diff→Validate→Approve→Apply 파이프라인 | `gantry-harness`, `gantry-adapters(fs/git)`, `gantry-app(harness/approval)`, `gantry-cli(project/harness/approval)` | AI 호출 전 결정론적 Direct Edit & Change Request 거버넌스를 먼저 완성 |
| **Mission 03**<br>Graph Runtime & Tool/Agent Contracts | `gantry-graph` 정의/검증기, Sequential/Conditional/Parallel/BoundedLoop 스케줄러, Checkpoint/Journal/Recovery, Tool Registry & AgentProvider Adapter(Mock + 1개 실 Provider) | `gantry-graph`, `gantry-adapters(tool/agent)`, `gantry-app(graph/recovery)`, `gantry-cli(graph/recovery)` | 구조화 제어 흐름 + Mock Agent로 결정론적 복구·취소·재시도 테스트 확보 |
| **Mission 04**<br>Engineering Loop & AI Harness Change | `gantry-loop` Mission/Task 오케스트레이션, AI 자연어 Harness 변경 Planner 통합, End-to-End CLI 워크플로 완성 | `gantry-loop`, `gantry-app(loop/ai-harness)`, `gantry-cli(mission/harness propose)` | Loop가 Graph Runtime과 Harness Snapshot을 재사용하여 중복 없이 완성 |
| **Mission 05**<br>Local Engine IPC & Tauri 2 Desktop GUI MVP | `gantry-app` Local IPC(UDS/Named Pipe) 및 커서 기반 Event Subscription, `gantry-desktop`(Tauri 2 + React + TS) 쉘, Harness Workspace, Approval Center, Loop Monitor | `gantry-app(ipc)`, `gantry-cli(engine)`, `apps/gantry-desktop` (MVP 화면) | Embedded 모드 호환 유지, Tauri 브리지 무로직 검증 |
| **Mission 06**<br>Graph Studio, Audit/Recovery UI & Adapter Expansion | 시각적 Graph Editor & Run Inspector, Audit/Recovery 콘솔 완성, 추가 Language/Framework/DB Adapter 및 Multi-Agent 확장 검증 | `apps/gantry-desktop`(완전판), `gantry-adapters`(확장 프로필) | 초기 1개 언어/DB 어댑터 검증 후 패턴 복제 방식으로 확장 |

---

## 5. Mission 01 착수 전 선행 조건 (Prerequisites)

Mission 01(구현 시작)로 넘어가기 전에 다음 사용자 결정 및 환경 준비가 필요하다.

1. **Mission 00 아키텍처 기준선 및 ADR-0001~0006 승인 완료** (`ACCEPTED`, 2026-11-25 — `docs/history/MISSION-00/approval-record.md` 참조)
2. **Open Decisions 확정 완료 (`OD-001`~`OD-005`)**:
   - `OD-001`: **SQLite (WAL 모드)** 최종 확정
   - `OD-002`: Rust Workspace Crate 접두어 **`gantry-*`** 최종 확정
   - `OD-003`: 기본 포맷 확정 (Manifest/Policy/Validator = `TOML`, Graph Definition = Canonical `JSON` + 선택적 YAML, Skills/RefDocs = `Markdown + YAML Frontmatter`)
   - `OD-004`: Mission 00 신규 기준선(Greenfield) 독립 진행 확정
   - `OD-005`: Git 저장소 초기화 및 승인된 문서 기준선 초기 커밋 완료
3. **Mission 01 필수 반영 조건 (`REV-04`, `REV-07`)**:
   - `REV-04`: SQLite 20개 논리 테이블 전체 물리 DDL 완성 및 `approval_requests` 전용 Nullable FK(`change_id`, `run_id`, `node_exec_id`) + `CHECK` 제약 적용
   - `REV-07`: `execution_journal` 대상 일반화(`journal_scope` + Nullable 전용 FK `run_id`/`change_id` + `CHECK`) 및 `gantry-domain::GraphRunStatus::NeedsIntervention` 추가
   - 전체 `REV-01`~`REV-10` 후속 반영 계획은 `docs/history/MISSION-00/approval-record.md` §5에 보존됨
4. **개발 툴체인 확인**: Mission 01 착수 시 로컬 Rust(`rustc`/`cargo`) 버전 및 SQLite 빌드 방식 확인.
