# ADR-0009 — SQLite Runtime Ownership, Client Access Boundary, and Lock Hierarchy

- Status: ACCEPTED
- Date: 2026-11-26
- Approved Date: 2026-11-26 (per `docs/missions/MISSION-05/phase-a-approval.md`, `OQ-M05-04`, `OQ-M05-05`, §§2–3)
- Decision Owner: User
- Related Missions: MISSION-05
- Supersedes: None
- Superseded By: None

> **구현 경계 참고:** 본 ADR의 승인은 Phase A 아키텍처/의사결정 확정만을 의미한다. `OQ-M05-05`에 따른 Phase B-3 Graph Runtime 락 정렬 구현은 별도의 Phase B 구현 명세 및 범위 승인 이후에만 수정할 수 있다.

## Context

[ADR-0001](ADR-0001-rust-and-sqlite.md)과 [ADR-0005](ADR-0005-configuration-and-runtime-storage.md)는 SQLite WAL을 런타임 상태·락·저널·체크포인트·감사의 단일 원본(SoT)으로 확정했고, 파일시스템/Git을 Harness/Graph 구성의 단일 원본으로 분리했다. 그러나 Mission 01~04 단계에서는 데몬 프로세스가 아직 없었기 때문에 `apps/cli`와 `apps/desktop/src-tauri`가 각자 `SqliteStorage::open_and_migrate`를 호출해 동일한 SQLite 파일을 직접 여는 구조였다.

데몬을 도입한 이후에도 클라이언트가 계속 SQLite를 직접 열어 읽거나 쓰면, 데몬은 단순 프록시로 전락하고 스키마·파일 핸들 결합과 **Split-Brain**이 발생한다. 또한 Mission 04 Residual Safety Hardening(`Addendum 03`) 감사(`RS02-AUDIT-01`)에서 확인된 `graph_service.rs`/`service.rs` 내 `start_graph_run(task_id=...)` / `resume_graph_run` / `cancel_graph_run` / `deny_approval`의 락 경계와 `StoragePort`의 Lease 하트비트 갱신 계약도 데몬 아키텍처 아래에서 일관되게 확정해야 한다.

## Decision Drivers

- 데몬 도입 후 **오직 `gantry-daemon`(`apps/daemon`)만이 SQLite 커넥션 풀을 보유**해 `SQLITE_BUSY` 경합과 이중 권위(Split-Brain)를 원천 제거한다.
- CLI와 Tauri Desktop은 정상 운영 및 복구 경로 모두에서 데몬을 우회해 SQLite를 직접 읽거나 쓰지 않아야 한다 (`OQ-M05-04`).
- `system:engine:singleton` → `project:{id}:harness` → `mission:{mission_id}` → `run:{run_id}`(오름차순)의 전역 총순서 락 계층을 확립해 데드락과 고아/경합 전이를 차단한다 (`OQ-M05-05`).
- 기존 `execution_locks`의 소유자 정체성 및 `fencing_token` 의미를 절대 약화시키지 않으면서 장기 실행 작업의 Lease를 안전하게 연장하는 하트비트 계약을 정의한다.

## Considered Options

### Option A — Single-Authority Daemon Ownership (`gantry-daemon` 단독 SQLite 소유 + 클라이언트 IPC 전용 + Phase B 오프라인 직접 접근 불허 + `RS02-AUDIT-01` 3건 Phase B-3 정렬) [승인안]
- Advantages:
  - 쓰기/읽기 커넥션, Forward-Only 마이그레이션(`0001..000N`), PRAGMA(`WAL`, `foreign_keys = ON`, `busy_timeout`, `quick_check`) 검증, 기동 시 복구 스캔, `PlatformApp` 호스팅을 **전부 `gantry-daemon` 1곳으로 단일화**한다.
  - CLI와 Tauri Desktop은 정상 운영이나 복구에서도 데몬을 우회해 SQLite에 직접 접근하지 않으며(`--offline-readonly` Phase B 제외), 두 개의 `PlatformApi` 권위가 공존할 수 없다.
  - 기존 인프로세스 통합 테스트(`crates/gantry-storage/tests/*`)는 격리된 임시 DB에 대해 테스트 전용 경로로 유지할 수 있고, 프로덕션 DB에 대해서는 `system:engine:singleton` 검증이 외부 비인가 라이터를 Fail-Closed 차단한다.
  - `RS02-AUDIT-01`의 3개 GraphRun 락 정렬을 Phase B-3에 일괄 반영해 Mission/Run 동시성 안전성을 완결한다.
- Disadvantages:
  - Phase B 범위에서는 데몬 자체가 기동할 수 없는 상황에서 CLI로 직접 DB를 조회하는 내장 오프라인 명령을 제공하지 않는다(필요 시 향후 별도 ADR로 독립 진단 도구 검토).
- Risks:
  - 클라이언트 전환 과도기에 레거시 직접 DB 경로가 남으면 Split-Brain이 발생할 수 있으므로, Phase B-3 Cutover 시 `apps/cli`와 `apps/desktop/src-tauri`에서 `SqliteStorage` 직접 생성 코드를 완전히 제거해야 한다.

### Option B — Dual-Writer Shared SQLite 또는 Phase B 내 `--offline-readonly` 병행
- Advantages:
  - 데몬 미기동 시 기존 인프로세스 코드나 CLI 내 직접 Read-Only 조회로 폴백할 수 있다.
- Disadvantages:
  - `mission.md` §3.3과 `OQ-M05-04` 승인 결정에 반한다. 클라이언트 바이너리에 SQLite 스키마·파일 핸들 결합이 남고, 데몬과의 상태/복구 경계가 모호해진다.
- Risks:
  - 이중 런타임 권위 및 `-wal/-shm` 외부 파일 핸들 점유로 인한 복구/백업 간섭 위험.

### Option C — Daemon-Owned Write Path + Client Direct SQLite Read-Only CQRS
- Advantages:
  - 대량 조회 쿼리를 데몬 IPC를 거치지 않고 클라이언트가 로컬 WAL 파일에서 직접 `SELECT`할 수 있다.
- Disadvantages:
  - React/Tauri 또는 CLI에 `StoragePort` 읽기 쿼리 경로가 복제되어 `ADR-0002` 및 `OQ-M05-04`에 위배되며, 데몬 업그레이드·마이그레이션 중 스키마 불일치와 파일 핸들 잔존 문제를 유발한다.
- Risks:
  - 읽기 뷰와 데몬 메모리/커밋 시점 간 정합성 불일치.

### 비교 평가 매트릭스

| 평가 기준 | Option A (데몬 단독 SQLite 소유 + Phase B 오프라인 직접 접근 제외) | Option B (이중 쓰기 / 내장 오프라인 모드 병행) | Option C (클라이언트 직접 Read-Only CQRS) |
|---|---|---|---|
| **단일 런타임 권위** | **완전 보장** | 붕괴 / 경계 약화 | 약화 (클라이언트 DB 결합) |
| **SQLite `BUSY` / 파일 핸들 안전성** | **최고** (단일 프로세스 내 WAL) | 낮음 | 중간 (`-wal`/`-shm` 외부 핸들 잔존) |
| **스키마·마이그레이션 결합도** | **클라이언트 완전 독립** | 높음 | 높음 |
| **`OQ-M05-04` 및 `ADR-0002` 정합성** | **100% 일치** | 위배 | 위배 |

## Decision

**Option A — Single-Authority Daemon Ownership**을 채택한다 (`phase-a-approval.md` `OQ-M05-04`, `OQ-M05-05`, §§2–3 승인).

### 1. SQLite 소유권 및 클라이언트 접근 경계 (`OQ-M05-04` 반영)
1. **데몬 단독 권한**:
   - **오직 `gantry-daemon`(`apps/daemon`)만이** 대상 DB에 대해 `SQLITE_OPEN_READ_WRITE` 커넥션을 열고, `WAL` / `PRAGMA foreign_keys = ON` / `busy_timeout` / `quick_check`를 검증하며, 승인된 Forward-Only 마이그레이션을 실행하고, `PlatformApp` 인스턴스를 소유한다.
   - `Tauri WebView(UI)`는 물론 `Tauri Rust Backend(apps/desktop/src-tauri)`와 `apps/cli` 모두 정상 운영 및 복구 경로에서 **데몬을 우회하여 SQLite를 직접 읽거나 쓰지 않는다**. 양측 모두 `Arc<dyn PlatformApi>`의 구현체로 `LocalIpcClient`만 보유한다.
2. **Phase B `--offline-readonly` 제외 (`OQ-M05-04`)**:
   - Phase B는 오프라인 직접 DB 진단 명령(`--offline-readonly`)이나 클라이언트 직접 읽기 모드를 **제공하지 않는다**.
   - 향후 독립 오프라인 진단 도구가 필요할 경우 별도의 ADR 및 안전 설계 승인을 거쳐야 하며, 해당 도구 역시 데몬 중단 검증과 배타적 읽기 전용 접근 안전성을 입증해야 하고 절대 제2의 런타임 소유자가 될 수 없다.
   - `crates/gantry-storage/tests/*` 등의 테스트 크레이트만 격리된 임시 디렉터리 DB에서 테스트 전용 하네스로 `PlatformApp`을 직접 구성한다.
3. **경로 정규화 및 이중 권위 차단**:
   - 모든 클라이언트는 [ADR-0007](ADR-0007-local-engine-process-and-singleton-ownership.md)의 정규화된 DB 경로와 `profile_hash`를 계산해 동일 `gantry-daemon`에 연결한다.
   - 잘못된/구버전 프로세스가 직접 `PlatformApp`으로 DB를 수정하려 해도, 데몬 기동 중에는 `execution_locks`의 `system:engine:singleton` 활성 임대가 존재하므로 가드 체크가 `ENGINE_DAEMON_ACTIVE` 오류를 반환해 Fail-Closed 차단한다.

### 2. 전역 락 계층과 획득 순서(Total Lock Acquisition Order)
다중 락 동시 보유 시 데드락을 구조적으로 차단하기 위해 전체 시스템의 유일한 락 획득 순서를 다음과 같이 고정한다 (`OQ-M05-05` 승인).

`system:engine:singleton` → `project:{project_id}:harness` → `mission:{mission_id}` → `run:{run_id}` (다중 Run 보유 시 `run_id` **사전순 오름차순**)

- **유지 및 불변 규칙**:
  - 하위 레벨 락을 보유한 상태에서 상위 레벨 락을 역순으로 획득하는 경로는 절대 허용하지 않는다.
  - 요구되는 락의 획득 또는 소유권 검증에 실패하면 즉시 **Fail-Closed** 처리한다(락 없이 실행, 취소, 또는 관련 상태 변이를 진행하는 것은 금지된다).
  - `system:engine:singleton`은 데몬 프로세스 생명주기 동안 유지되며, 개별 요청/워커 핸들러는 이를 역순 재획득하지 않고 메모리 내 데몬의 유효 `singleton_fencing_token`을 검증된 불변 컨텍스트로 참조한다.

### 3. Lease TTL, 하트비트 갱신 계약 및 클라이언트 수명 분리
- **락과 소켓의 완전 분리**: 모든 `execution_locks`(`system:engine:singleton`, `project:*:harness`, `mission:*`, `run:*`)의 `owner_id`는 클라이언트의 Pipe 연결이나 `client_id`가 아니라 **데몬 인스턴스 및 내부 워커 실행기(`daemon:{instance_id}:worker:{worker_id}`)** 에 귀속된다. 따라서 CLI/Tauri 연결이 끊어져도 락은 절대 자동 해제되지 않는다.
- **신규 Lease 갱신 계약 (`phase-a-approval.md` §3 반영)**:
  - 현재 `StoragePort::acquire_execution_lock`은 재획득 시 `fencing_token`이 증가하는 구조이므로, 장기 실행 도중 기존 펜싱 계약과 소유자 정체성을 훼손·약화하지 않고 TTL을 연장하기 위해 Phase B에 `StoragePort::renew_execution_lock(key, owner_id, fencing_token, ttl_secs)`를 추가한다.
  - **불변 조건**: `WHERE resource_key = ?1 AND owner_id = ?2 AND fencing_token = ?3 AND expires_at >= now` 조건이 성립할 때만 `heartbeat_at`과 `expires_at`을 갱신한다.
  - 갱신 실패(영향 행 `0`, 소유자/`fencing_token` 불일치, 만료 경합, DB 오류) 또는 갱신 상태 불확실 시 즉시 **Fail-Closed**로 해당 워커/작업을 중단한다.
- **권장 TTL/하트비트 주기**:
  - `system:engine:singleton`: `TTL = 30s`, `Heartbeat = 10s`.
  - `mission:{id}` / `run:{id}` / `project:{id}:harness`: 기존 `120s` TTL 계약 유지 + 장기 워커 `30s` 주기 하트비트 갱신.

### 4. `RS02-AUDIT-01` 락 정렬 작업 항목 (Phase B-3 포함 확정 — `OQ-M05-05`)
Phase B-3(별도 승인된 Phase B 구현 범위 내에서 수행)에 다음 3가지 락 정렬 작업을 모두 포함한다. 기존 `RS02-AUDIT-01` 회귀 테스트 커버리지는 그대로 유지하고 추가 경합 회귀 테스트를 보강한다.

1. **`start_graph_run(task_id=...)`**:
   - `GraphRun`이 Mission Task에 연결된 경우(`task_id = Some(...)`), `run:{run_id}` 락을 잡기 **전에** 부모 `mission:{mission_id}` 락으로 생성을 직렬화하고, Mission/Task 관계를 검증하며, 종단 상태 또는 시작 불가능 상태의 Mission에서는 생성을 거부한다.
   - `task_id = NULL`인 단독 Graph Studio 실행(`REV-03`)은 독립적으로 유지되며 Mission 락을 획득하지 않는다.
   - 어떤 경우에도 Mission 취소와 경합해 task-linked orphan `GraphRun`을 생성해서는 안 된다.
2. **`resume_graph_run`**:
   - 어떠한 상태 전이, Gate Node 상태 갱신, Journal 기록, Checkpoint 기록, 또는 실행 메타데이터 변이도 수행하기 **전에**, 정규 순서로 필요한 부모 `mission:{mission_id}` 락(task-linked 시)과 `run:{run_id}` 락을 선획득한다.
   - 특히 `WaitingApproval` 게이트 상태 갱신이나 `"InterventionResolved"` 저널 엔트리가 `run:{run_id}` 락 소유권 확보보다 앞서서는 안 된다.
3. **`cancel_graph_run` 및 `deny_approval`**:
   - task-linked 취소/거부 변이는 GraphRun·Node·승인 관련 실행 상태를 변경하기 **전에** (해당 시) 부모 `mission:{mission_id}` 락 → `run:{run_id}` 락 순으로 직렬화한다.
   - 승인 거부 결정(`approval_decisions`) 영속화는 `resume_graph_run` 또는 `cancel_mission`과 경합하지 않도록 조율한다.

## Positive Consequences

- 데몬 전환 후 SQLite 쓰기·읽기 직렬화와 단일 `PlatformApp` 권위가 확보되어 Multi-CLI + Multi-Tauri 환경의 `SQLITE_BUSY` 경합, 파일 핸들 잔존, Split-Brain이 완전히 사라진다.
- Phase B에서 `--offline-readonly`를 배제함으로써 클라이언트의 직접 SQLite 결합 및 우회 경로가 0이 된다.
- 전역 4단 락 순서, 비약화 하트비트 갱신 계약, `RS02-AUDIT-01` 3건 정렬로 장기 실행·승인·취소 간 동시성 결함까지 일괄 해소된다.

## Negative Consequences

- `gantry-cli`와 `gantry-desktop` 모두 데몬이 기동할 수 없는 환경에서는 내장 오프라인 직접 조회 모드를 사용할 수 없다.
- 별도 승인된 Phase B-3 범위에서 기존 Graph Runtime/App Service 보호 경계(`graph_service.rs`, `service.rs`)의 락 획득 지점을 정밀 수정해야 한다.

## Risks and Mitigations

- **Security & Failure Implications**:
  - *하트비트 스레드 스톨 후 좀비 쓰기*: 모든 상태 커밋/체크포인트/저널/Tool 결과 기록은 기존 `fencing_token` 검증을 그대로 통과하며, `renew_execution_lock` 실패 시 즉시 Fail-Closed 중단되므로 좀비 쓰기가 차단된다.
  - *전환기 이중 권위 잔존*: Composition Root에서 `SqliteStorage::open_and_migrate` 직접 생성을 `apps/daemon`과 `cfg(test)` 전용 하네스로 엄격 제한한다.
- **Compatibility & Migration Implications**:
  - SQLite 스키마 마이그레이션(`0001`~`0004`) 변경 없이 기존 `execution_locks` 테이블 구조를 100% 재사용할 수 있다.
  - CLI 및 Tauri UI의 DTO 및 Tauri Command 시그니처는 변하지 않는다.
- **Acceptance Criteria (별도 승인 후 Phase B 구현 시)**:
  1. `apps/cli`와 `apps/desktop/src-tauri` 바이너리의 일반 운영/복구 경로에 직접 `SqliteStorage` 오픈이나 `--offline-readonly` 경로가 존재하지 않음을 검증한다.
  2. 데몬 활성 중 비인가 직접 쓰기 시도가 `system:engine:singleton` 검사에서 `ENGINE_DAEMON_ACTIVE`로 Fail-Closed 거부됨을 검증한다.
  3. 장기 실행 중 `renew_execution_lock`이 `owner_id`와 `fencing_token`을 유지한 채 TTL만 연장하고, 소유자/토큰 불일치 또는 만료 시 즉시 Fail-Closed 중단됨을 검증한다.
  4. `start_graph_run(task_id=...)`, `resume_graph_run`, `cancel_graph_run`, `deny_approval`과 `cancel_mission`의 동시 경합 테스트에서 락 순서 위반, 승인/재개/취소 경합, task-linked orphan 생성이 0건이며 기존 `RS02-AUDIT-01` 회귀가 모두 통과함을 검증한다.
- **Explicit Deferred Items**:
  - 향후 독립 오프라인 진단 도구 (별도 ADR 및 안전 설계 필요; 데몬 중단 및 배타적 읽기 전용 안전성 입증 필수).
  - 분산 다중 머신 환경의 SQLite 복제/원격 스토리지(현재 로컬 단일 워크스테이션 전제).

## Future Considerations

- 향후 읽기 성능 최적화가 실측으로 필요해지면, `gantry-daemon` 프로세스 내부에만 읽기 전용 SQLite 커넥션 풀(WAL 동시 읽기)을 추가해 Query와 Command 처리량을 분리할 수 있다(클라이언트 직접 접근은 여전히 금지).

## Evidence and References

- `docs/missions/MISSION-05/mission.md` §§3.3, 3.4, 5, 6
- `docs/missions/MISSION-05/phase-a-approval.md` (`OQ-M05-01`, `OQ-M05-04`, `OQ-M05-05`, §§2–3)
- `docs/decisions/ADR-0001-rust-and-sqlite.md`, `docs/decisions/ADR-0005-configuration-and-runtime-storage.md`
- `docs/history/MISSION-04/residual-safety-hardening-report.md` (`RS02-AUDIT-01`)
- `crates/gantry-storage/src/sqlite.rs`, `crates/gantry-app/src/ports.rs`, `crates/gantry-app/src/graph_service.rs`, `crates/gantry-app/src/service.rs`
