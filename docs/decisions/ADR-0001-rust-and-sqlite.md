# ADR-0001 — Core Language (Rust) and Default Runtime Database (SQLite)

- Status: ACCEPTED
- Date: 2026-11-25
- Decision Owner: User
- Related Missions: MISSION-00
- Supersedes: None
- Superseded By: None

## Context

Engineering Platform은 프로젝트별 Harness 관리, Engineering Loop 오케스트레이션, Graph Runtime 실행, 승인/감사/락/저널/복구 기능을 단일 로컬 머신에서 신뢰성 높게 수행해야 하며, CLI와 Desktop GUI 모두 동일한 코어를 공유해야 한다.

사용자 요구사항은 핵심 개발 언어로 **Rust**를 고정 지정했고, 데이터베이스에 대해서는 `SqlLife`라는 표현을 사용했다. `docs/PROJECT_CHARTER.md`와 `AGENT_ENTRYPOINT.md`는 `SqlLife`를 **SQLite**로 해석하되 Mission 00에서 확인 사항(Open Decision)으로 기록하도록 지시하고 있다.

## Decision Drivers

- 메모리 안전성, 강한 타입 시스템 기반 상태 기계 무결성, 단일 네이티브 바이너리 배포 용이성
- CLI와 Tauri 2 Desktop 백엔드 모두에 동일 Rust 코어를 직접 링크할 수 있는 일관성
- 별도 DB 서버 설치 없이 로컬 우선(Local-First)으로 트랜잭션, 외래키, WAL, 저널/체크포인트 영속화 지원
- Windows/macOS/Linux 크로스 플랫폼 동작 일관성
- 초기 복잡도 통제 및 향후 저장소 교체 가능성(Port 추상화)

## Considered Options

### Option A — Rust Core + Embedded SQLite (WAL Mode) [권장안]
- Advantages:
  - Rust의 `enum`/소유권/Result 타입으로 상태 전이, 권한 경계, 동시성 안전성을 컴파일 타임에 강제 가능.
  - CLI 바이너리와 Tauri 2 Rust 백엔드가 동일한 워크스페이스 Crate를 언어 경계 변환 없이 공유.
  - SQLite는 무설정(Zero-Config) 단일 파일 ACID 트랜잭션, `PRAGMA foreign_keys = ON`, WAL 모드, Online Backup, `integrity_check`를 제공하여 로컬 플랫폼에 최적.
  - 외부 DB 서버 관리 부담 없이 배포 및 테스트(인메모리/임시파일)가 극도로 빠름.
- Disadvantages:
  - SQLite는 다중 프로세스 동시 쓰기 처리량에 물리적 한계가 있어 쓰기 직렬화/Lease 설계가 필요.
  - Rust 초기 개발 속도 및 비동기/라이프타임 학습 비용이 스크립트 언어 대비 높음.
- Risks:
  - `SqlLife`가 SQLite가 아닌 다른 특정 제품/라이브러리를 의도했을 가능성(`OD-001`).
  - SQLite 연결 풀/트랜잭션 관리 미숙 시 `SQLITE_BUSY` 경합 발생 가능.

### Option B — Rust Core + Embedded Key-Value / Document Store (e.g., RocksDB, redb, sled)
- Advantages:
  - 높은 순차/키-값 쓰기 성능 및 순수 Rust 구현 선택 가능(`redb`).
- Disadvantages:
  - Mission/Task/Run/Approval/Audit 간 복합 관계형 조회, 필터링, 외래키 무결성, ad-hoc 진단을 직접 구현해야 함.
  - 사용자 요구사항(SQL 기반 저장소 해석)과 어긋남.
- Risks:
  - 조회·인덱싱·마이그레이션 코드 복잡도가 급증하여 초기 구현 범위를 초과.

### Option C — Rust Core + Local/External PostgreSQL
- Advantages:
  - 강력한 다중 쓰기 동시성과 풍부한 SQL 기능.
- Disadvantages:
  - 로컬 개발자 도구 설치·실행 전제조건으로 별도 DB 서버 프로비저닝 및 운영이 강제되어 온보딩 장벽과 장애 지점이 급증.
  - Charter의 "초기부터 불필요한 인프라 복잡성 배제" 원칙에 위배.
- Risks:
  - 데스크톱 앱 배포 및 오프라인 단독 실행 경험 저하.

## Decision

1. **핵심 언어**: 사용자 고정 제약에 따라 **Rust**를 전체 핵심 엔진(`gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-storage`, `gantry-adapters`, `gantry-app`) 및 CLI(`gantry-cli`), Desktop 백엔드(`gantry-desktop/src-tauri`)의 유일한 코어 언어로 채택한다.
2. **기본 데이터베이스**: **SQLite (WAL 모드)** 를 기본 런타임·운영 데이터베이스로 채택한다. (`OD-001` 사용자 승인 확정, 2026-11-25)
3. **저장소 경계 보호**: 모든 SQLite 접근은 `gantry-storage` 내부로 캡슐화하고, 상위 계층은 `gantry-domain`의 Repository Port Trait만 의존한다.

## Positive Consequences

- 단일 Rust 코드베이스에서 CLI, Tauri 백엔드, 로컬 엔진 데몬이 동일한 도메인 로직을 공유한다.
- 외부 DB 데몬 없이 ACID 트랜잭션, WAL, 외래키 무결성, 백업/복구 기능을 확보한다.
- 테스트에서 임시/인메모리 SQLite를 사용해 빠른 결정론적 검증이 가능하다.

## Negative Consequences

- SQLite의 단일 라이터 특성을 고려해 `BEGIN IMMEDIATE`, `busy_timeout`, Lease Lock, Engine Process 쓰기 직렬화 규칙을 엄격히 준수해야 한다.
- 장시간 외부 I/O(LLM 호출, Tool 실행)를 DB 트랜잭션 밖에 두는 설계 규율이 필수적이다.

## Risks and Mitigations

- **위험 1 (`SqlLife` 표기 오해 가능성)**:
  - 완화: 본 ADR을 `PROPOSED` 상태로 두고 최종 보고서와 `PROJECT_STATE.md`의 최우선 Open Decision(`OD-001`)으로 사용자 확인을 요청한다.
- **위험 2 (동시 접근 시 `SQLITE_BUSY` 및 락 경합)**:
  - 완화: `PRAGMA journal_mode = WAL`, `PRAGMA busy_timeout = 5000`, `BEGIN IMMEDIATE` 표준화 및 `ADR-0003`의 Local Engine Process 쓰기 직렬화 적용.
- **위험 3 (SQLite 파일 손상)**:
  - 완화: 마이그레이션 전 자동 핫 백업, 기동 시 `PRAGMA quick_check`, 명시적 `PRAGMA integrity_check` 명령 제공.

## Future Considerations

- 향후 팀 공유 원격 모드나 대규모 동시 실행이 요구될 경우, `gantry-domain` Repository Port Trait을 유지한 채 원격 RDBMS(예: PostgreSQL) 백엔드 어댑터를 별도 Crate로 추가할 수 있다.

## Evidence and References

- `docs/PROJECT_CHARTER.md` Section 3 (고정 제약과 기본 후보)
- `AGENT_ENTRYPOINT.md` (중요한 원칙)
- `docs/architecture/domain-and-data-model.md` Section 4~5
- `docs/decisions/ADR-0003-engine-process-model.md`
- `docs/decisions/ADR-0005-configuration-and-runtime-storage.md`
