# Mission 00 — Decision Log

> **Approval Update (2026-11-25)**: 사용자가 Mission 00 아키텍처 권장안, `ADR-0001`~`ADR-0006`, 및 `OD-001`~`OD-005`를 모두 승인했다. 상세 승인 기록은 `docs/history/MISSION-00/approval-record.md` 참조.

| Decision ID | Topic | Decision / Status | Rationale | Related ADR |
|---|---|---|---|---|
| DEC-0001 | 핵심 개발 언어 및 기본 데이터베이스 | **ACCEPTED (2026-11-25)** — Rust 코어 + SQLite (WAL 모드) 확정 (`OD-001` 승인) | Rust 타입 안전성·단일 코어 공유와 SQLite의 무설정 로컬 ACID·WAL·백업·무결성 장점 결합. 저장소는 Port Trait으로 캡슐화 | `docs/decisions/ADR-0001-rust-and-sqlite.md` |
| DEC-0002 | 듀얼 인터페이스 및 Desktop GUI 스택 | **ACCEPTED (2026-11-25)** — 공유 `gantry-app::PlatformApi` 계약 + Rust CLI + Tauri 2 + React + TypeScript | CLI/GUI 업무 로직 중복 원천 차단, Tauri 2의 Rust 통합성·보안 경계와 React+TS의 Diff/Graph Editor UX 생산성 결합 | `docs/decisions/ADR-0002-dual-interface-shared-core.md` |
| DEC-0003 | 엔진 실행 프로세스 모델 | **ACCEPTED (2026-11-25)** — Library Core + 선택적 Local Engine Process Hybrid (UDS / Windows Named Pipe) | 초기 Embedded 모드로 테스트·구현 복잡도를 낮추면서 동일 `PlatformApi`로 Local Engine 데몬 확장(장기 실행 지속, SQLite 쓰기 직렬화, CLI/GUI 실시간 동기화) 달성 | `docs/decisions/ADR-0003-engine-process-model.md` |
| DEC-0004 | Harness 변경 거버넌스 | **ACCEPTED (2026-11-25)** — 통합 `Plan -> Impact -> Diff -> Validate -> Approve -> Atomic Apply -> Audit` 파이프라인 | AI 자연어 변경의 무음 자동 적용 금지, 검증 선행, 해시 바인딩 승인으로 TOCTOU 차단, Temp-file/fsync/rename 및 Pre-image 롤백 보장 | `docs/decisions/ADR-0004-harness-change-governance.md` |
| DEC-0005 | 구성 데이터 vs 런타임 데이터 소유권 | **ACCEPTED (2026-11-25)** — Filesystem/Git(구성 SoT) vs SQLite(런타임·운영·파생 인덱스 SoT) vs OS Keychain(비밀 SoT) | 이중 소유권(Dual SoT) 충돌 원천 방지, Git 리뷰/브랜치 워크플로와 SQLite 트랜잭션/감사/복구 장점의 양립 | `docs/decisions/ADR-0005-configuration-and-runtime-storage.md` |
| DEC-0006 | Graph Runtime 제어 흐름 모델 | **ACCEPTED (2026-11-25)** — 구조화 타입 제어 흐름 그래프 (비순환 코어 + Conditional + Parallel + 명시적 `BoundedLoopNode`) | 순수 DAG의 표현력 한계를 보완하면서 임의 사이클의 비결정성·무한루프 위험을 `max_iterations`/`timeout` 스키마 가드와 결정론적 Checkpoint로 통제 | `docs/decisions/ADR-0006-graph-execution-model.md` |

## Resolved Open Decisions (Approved 2026-11-25)

| ID | Question | Approved Decision | Status | Reference |
|---|---|---|---|---|
| OD-001 | 사용자 표현 `SqlLife`가 SQLite를 의미하는가? | **SQLite (WAL 모드)** 로 최종 확정 | **RESOLVED / APPROVED** | `approval-record.md`, `ADR-0001` |
| OD-002 | Rust Workspace 공식 Crate 접두어 (`ep-*` vs `gantry-*`) | **`gantry-*`** 공식 채택 및 아키텍처 문서·ADR 일괄 정리 완료 | **RESOLVED / APPROVED** | `approval-record.md`, `component-boundaries.md` |
| OD-003 | Harness Manifest 및 Graph Definition 기본 직렬화 포맷 | Manifest/Policy/Validator = **`TOML`**, Graph Definition = Canonical **`JSON`**(+ 선택적 YAML import/export), Skills/RefDocs = **`Markdown + YAML Frontmatter`** | **RESOLVED / APPROVED** | `approval-record.md` |
| OD-004 | 기존 Python Harness(Mission 30~33) 자료 계승 방식 | **Mission 00 신규 기준선(Greenfield) 독립 진행** 확정 (`OI-LEG-01`~`04` 종결) | **RESOLVED / APPROVED** | `approval-record.md`, `migration-roadmap.md` |
| OD-005 | 저장소 Git 초기화(`git init`) 및 초기 기준선 커밋 시점 | 승인된 문서 기준선으로 **`git init` 및 초기 커밋 생성** | **RESOLVED / APPROVED** | `approval-record.md` |

## Open Decisions

| ID | Question | Why Open | Required Evidence / Owner | Blocking? |
|---|---|---|---|---|
| — | 현재 미결정 Open Decision 없음 (`OD-001`~`OD-005` 모두 2026-11-25 승인 완료) | — | — | No |

## Post-Review Mandatory & Follow-Up Conditions (`REV-01` ~ `REV-10`)

- **Mission 01 필수 조건**: `REV-04` (SQLite 20개 전체 테이블 DDL 및 `approval_requests` 전용 Nullable FK + `CHECK`), `REV-07` (`execution_journal` 대상 일반화 및 `GraphRunStatus::NeedsIntervention` 추가).
- **전체 후속 반영 계획 (`REV-01`~`REV-10`)**: `docs/history/MISSION-00/approval-record.md` §5 및 `docs/history/MISSION-00/architecture-review.md` §4에 보존됨.
