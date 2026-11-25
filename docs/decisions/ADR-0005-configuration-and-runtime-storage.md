# ADR-0005 — Configuration Data vs Runtime Data Ownership (Preventing Dual Source of Truth)

- Status: ACCEPTED
- Date: 2026-11-25
- Decision Owner: User
- Related Missions: MISSION-00
- Supersedes: None
- Superseded By: None

## Context

Engineering Platform은 프로젝트별 Harness 정의(Manifest, Skill, Policy, Validator, Reference Docs, Graph Templates)와 동적 실행 데이터(Mission, Task, Graph Run, Node Execution, Checkpoint, Lock, Journal, Approval, Audit)를 모두 다룬다.

구성 데이터를 SQLite와 파일시스템 양쪽에 모두 편집 가능한 원본으로 두면, Git pull/branch 전환·외부 에디터 수정·GUI 수정 사이에 **이중 소유권(Dual Source of Truth)** 충돌과 사일런트 데이터 덮어쓰기가 필연적으로 발생한다.

## Decision Drivers

- Git 기반 협업, 코드 리뷰, 브랜치별 Harness 버전 관리와의 자연스러운 호환성
- 실행 상태, Lock, Journal, Checkpoint, Approval, Audit의 강력한 ACID 트랜잭션과 고성능 조회
- 파일시스템과 SQLite 간 "어느 쪽이 진짜 원본인가"에 대한 모호성 제로화
- 외부 파일 변경(Git checkout/pull, 수동 편집) 발생 시 안전한 드리프트 감지 및 재인덱싱

## Considered Options

### Option A — Strict Split Ownership: Filesystem/Git (Configuration SoT) + SQLite (Runtime & Derived Index SoT) [권장안]
- Advantages:
  - 모든 선언적 구성(Harness Manifest, Skill, Policy, Validator, Reference Docs, Graph Definition)의 유일한 원본은 **로컬 파일시스템 + Git**이다.
  - SQLite는 구성 데이터에 대해 오직 **재구축 가능한 파생 인덱스(`harness_artifact_index`)와 실행 시점 불변 스냅샷(`harness_snapshots`)** 만 보유한다.
  - 모든 동적 상태(Projects Registry, Change Requests, Missions, Tasks, Graph Runs, Checkpoints, Locks, Journal, Approvals, Audit)의 유일한 원본은 **SQLite**다.
  - Git 브랜치 전환이나 외부 편집이 일어나도 파일 해시 비교로 드리프트를 즉시 감지하고 `ReindexProjectHarness`로 인덱스를 무손실 재구축할 수 있다.
- Disadvantages:
  - GUI에서 Harness를 편집할 때도 DB 직접 업데이트가 아니라 Change Request → 파일 Atomic Apply → 인덱스 갱신 경로를 거쳐야 함.
- Risks:
  - 외부 파일 변경 직후 인덱스가 잠시 구버전일 수 있음(모든 실행/적용 전 해시 검증으로 차단).

### Option B — SQLite-First for Everything (Harness와 Graph도 DB 원본, 필요 시 파일 Export)
- Advantages:
  - GUI 편집 및 쿼리가 매우 단순해지고 파일 파싱 비용이 줄어듦.
- Disadvantages:
  - Git 브랜치 전환, PR Diff 리뷰, 팀 간 Harness 공유가 극도로 불편해지고 Export/Import 동기화 충돌이 상시 발생.
  - Charter 및 Mission 00의 "파일 기반 설정과 Git 버전 관리" 요구사항과 충돌.
- Risks:
  - DB와 Git 저장소 간 이중 원본 분열.

### Option C — Filesystem-Only for Everything (JSON/YAML 파일로 실행 상태·락·로그까지 저장)
- Advantages:
  - 별도 데이터베이스 불필요.
- Disadvantages:
  - 동시 실행 중 복합 상태 전이, Lease Lock, 외래키 무결성, 커서 기반 이벤트 구독, 감사 로그 검색을 파일시스템만으로 안전하게 구현하기 어렵고 성능과 크래시 내구성이 크게 저하됨.
- Risks:
  - 파일 부분 쓰기/락 경합으로 인한 실행 상태 손상.

## Decision

**Option A — 엄격한 단일 소유권 분리(Filesystem/Git = Configuration SoT, SQLite = Runtime/Operational SoT)** 를 채택한다.

명시적 소유권 경계:
1. **Filesystem + Git (유일한 원본)**:
   - Harness Manifest, Skills, Policies, Validators, Reference Documents, Adapter Configs, Graph Definition 파일.
   - SQLite의 `harness_artifact_index`는 언제든 삭제 후 파일시스템에서 100% 재구축 가능한 파생 캐시로 취급한다.
   - 단, Mission/Graph Run이 시작될 때 해당 시점의 구성 해시와 스냅샷 메타데이터(`harness_snapshots`)를 SQLite에 고정(Pin)하여 실행 도중 파일이 바뀌더라도 재현성·감사 추적을 유지한다.
2. **SQLite (유일한 원본)**:
   - 등록된 Project 목록/포인터, Harness Change Request 워크플로, Validation Reports, Approval Requests & Decisions, Missions, Tasks, Graph Runs, Node Executions, Checkpoints, Execution Locks, Execution Journal, Event Stream, Audit Events, Idempotency Keys.
3. **OS Keychain / 환경변수 (유일한 원본)**:
   - 모든 API Key 및 비밀 자격증명. 파일과 SQLite에는 간접 참조(`secret_ref`)만 저장한다.

## Positive Consequences

- 파일과 DB 간 이중 소유권 충돌이 구조적으로 사라진다.
- 개발자는 평소처럼 Git으로 Harness와 Graph Definition을 리뷰·버전 관리할 수 있고, 동시에 CLI와 GUI에서 강력한 트랜잭션 기반 실행·승인·복구 기능을 누릴 수 있다.
- SQLite DB를 초기화하거나 새 머신으로 이전하더라도 프로젝트의 모든 Harness 구성은 Git 저장소에서 즉시 복원된다.

## Negative Consequences

- `gantry-harness`가 디스크 파일 해시와 SQLite 파생 인덱스 간 Drift를 탐지하고 재인덱싱하는 메커니즘을 유지해야 한다.

## Risks and Mitigations

- **위험 1 (실행 중 사용자가 Git 브랜치를 전환하여 Harness 파일이 바뀜)**:
  - 완화: Mission/Run 시작 시 고정된 `HarnessSnapshot`을 기준으로 실행하며, Change Request 적용 전에는 항상 `pre_image_hashes`를 재검증해 불일치 시 `StaleHashConflict`로 안전 차단.
- **위험 2 (SQLite 인덱스 누락/오래된 캐시로 잘못된 GUI 표시)**:
  - 완화: 프로젝트 전환 시 경량 mtime+size+hash 검사로 드리프트를 감지해 상단 바에 `Drift Detected -> Reindex` 알림을 즉시 표시.

## Future Considerations

- 향후 중앙 Harness 레지스트리(원격 Git 패키지)에서 공용 Skill/Policy를 가져오는 기능을 추가하더라도, 로컬 프로젝트에 고정된 lock/manifest 파일을 Configuration SoT로 유지하는 원칙은 동일하게 적용된다.

## Evidence and References

- `docs/PROJECT_CHARTER.md` Section 4 (원칙 4)
- `docs/architecture/domain-and-data-model.md` Section 1, 4, 5
- `docs/architecture/harness-and-change-management.md` Section 3
- `docs/decisions/ADR-0001-rust-and-sqlite.md`
- `docs/decisions/ADR-0004-harness-change-governance.md`
