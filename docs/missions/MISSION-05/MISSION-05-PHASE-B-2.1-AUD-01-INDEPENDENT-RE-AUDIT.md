# Mission 05 — Phase B-2.1 AUD-01 Independent Re-Audit Report

- **감사 대상**: Mission 05 — Phase B-2.1 `AUD-01` 구현 결과 (`git diff HEAD` 기준 Working Tree 미커밋 변경)
- **기준 지시서**: `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-INDEPENDENT-RE-AUDIT-WORK-ORDER.md`
- **작업 모드**: STRICT READ-ONLY / INDEPENDENT AUDIT (소스·테스트·기존 문서 무수정, Cargo manifest/lockfile/schema 무변경, Git write 미수행)
- **구현자 자체 판정**: `PASS_WITH_NON_BLOCKING_RISKS`
- **독립 재감사 최종 판정**: **`PASS_WITH_NON_BLOCKING_RISKS`** *(0 BLOCKER, 0 HIGH, 1 MEDIUM, 3 LOW, 1 OBSERVATION; 제한적 NOT RUN 포함)*
- **Commit / Push 권고**: **조건부 승인 권고 (`RECOMMEND_APPROVE_FOR_PHASE_B2_1_COMMIT`)**

---

## 1. 감사 개요 및 기준 Git 상태

### 1.1 감사 목적 및 핵심 질문
Mission 05 Phase B-2.1의 초기 독립 감사에서 지적된 `AUD-01`(동시성 Shutdown 요청 유실 및 Stale Rollback 결함) 수정 구현과, 최종 설계 보완(`ADD-FINAL-01`~`03`)에서 추가된 `RuntimeDiagnostic` 유계 진단 보존 및 `ExternalStopSignal` saturation/attempt exhaustion fail-closed 정책이 실제 코드·Diff·테스트·독립 검증 실행에서 모두 성립하는지 적대적으로 검증하였다.

> **핵심 질문 판정**: `AUD-01`의 Drain 요청 유실 및 Stale Rollback 결함은 모든 관련 interleaving에서 해소되었으며, `RuntimeDiagnostic` 및 `ExternalStopSignal` overflow 정책은 Phase B-1 Singleton Fencing / DB Ownership / Canonical Cleanup 불변식을 훼손하지 않는다.

### 1.2 감사 전/후 Git 상태 (`git diff HEAD` 기준)

| 항목 | 감사 시작 시점 | 테스트·빌드 실행 직후 (보고서 작성 전) | 일치 여부 |
|---|---|---|---|
| Repository | `C:\projects_ai\gantry` | `C:\projects_ai\gantry` | 일치 |
| Branch (`git branch --show-current`) | `master` | `master` | 일치 |
| HEAD (`git rev-parse HEAD`) | `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` | `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` | 일치 |
| Staged (`git diff --cached --name-status`) | 없음 (0건) | 없음 (0건) | 일치 |
| Tracked Modified (`git diff --name-status HEAD`) | 6개 파일 (`M`) | 6개 파일 (`M`) | 일치 |
| `git diff --stat HEAD` | `6 files changed, 4572 insertions(+), 216 deletions(-)` | 동일 | 일치 |
| `git diff --check` | exit 0 (공백/충돌 오류 0건; LF→CRLF 안내 경고만 출력) | exit 0 | 일치 |
| Pre-existing Untracked (`docs/missions/MISSION-05/`) | 12개 문서 | 12개 문서 (본 보고서 생성 직전까지 변동 0) | 일치 |

---

## 2. 구현 보고서 주장과 실제 Diff 대조

구현 보고서의 주요 주장을 실제 Working Tree 소스 및 `git diff HEAD`와 항목별로 대조하였다.

| 구현 보고서 주장 | 실제 소스 / Diff 검증 결과 | 판정 |
|---|---|---|
| 승인된 3개 파일만 수정, 나머지 3개 B-2.1 파일 바이트 동일 | 3개 파일만 AUD-01 추가 수정 확인; 나머지 3개 파일 SHA-256 완전 일치 | **일치** |
| `checked_add(1)` 기반 `shutdown_attempt_id`, `wrapping_add` 0건 | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L311-L325)에서 `checked_add(1)` 사용, workspace 대상 경로 `wrapping_add` 0건 | **일치** |
| attempt ID 증가 경로 6개 구현 | 실제 코드에는 `request_shutdown(RefuseIfBusy)` (`L797`), `request_shutdown(Drain)` 승격 (`L866`), `request_shutdown(Drain)` Ready (`L902`), `check_idle_shutdown()` (`L1438`), `process_control_event(RefuseIfBusy)` (`L1564`), `process_drain_event()` Ready (`L1667`) 및 승격 (`L1701`)으로 **논리 6개 경로 / 실 호출지점 7개**가 모두 `next_attempt_id()` 사용 | **일치 (호출지점 상세 보완)** |
| `RollbackOutcome` 4분기 및 조건부 `resume_ready()` | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L290-L301), [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L519-L552); `RolledBackToReady` 분기에서만 `transport.resume_ready()` 호출 확인 | **일치** |
| "`ut_04`에서 9개 variant 투영 검증 포함" | **과장 포착 (`REAUD-05`)**: [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L3593-L3654)의 `ut_04`는 실제로 Expected Busy(`AppError::Conflict`) 2종 필터링과 `AppError::Storage` 중복 압축/비밀 마스킹/35건 FIFO 축출만 검증한다. 9개 `AppError` variant 망라성은 Rust 컴파일러의 `project_safe_error()` `match`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L229-L273))로 정적 보장됨 | **부분 과장 (정적 보장 확인)** |
| OS signal `attempt_id == u64::MAX` 시 `cleanup_errors`를 실제 cleanup 실패만으로 제한 | 구현 지시서 §7.3(L279), §7.4(L289)의 명시적 계약과 일치([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1525-L1537)); 최종 보완 보고서(ADD-FINAL-02 §4.1/§7.2)의 초안 대비 구현 지시서 우선 규칙(§4 L76)에 따라 정합하게 반영됨 | **일치** |
| Workspace 테스트 총계 109 passed + subprocess helper 1회 | 실제 `cargo test --workspace --offline`에서 총 **109개 고유 테스트(유닛+통합+독테스트 8개) 통과**, `daemon_identity_and_os_singleton` 내 `os_singleton_child_entrypoint_helper`의 자식 프로세스 재실행 출력(`1 passed; 7 filtered out`)은 기존 8개 중 1개의 자식 실행임 | **일치 (집계 구분 확인)** |

---

## 3. Attempt ID / `checked_add` / Overflow 감사

### 3.1 모든 발급 지점 전수 검증
`AdmissionState`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L304-L325))의 `shutdown_attempt_id: u64`는 private 필드이며 초기값 `0`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1169)), 증가는 오직 `next_attempt_id()`(`self.shutdown_attempt_id.checked_add(1)`)로만 수행된다. 워크스페이스 데몬 관련 소스 내 `wrapping_add`는 **0건**이다.

| # | 진입 경로 | 위치 | 조건 및 동작 |
|---|---|---|---|
| 1 | `request_shutdown(RefuseIfBusy)` Ready 진입 | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L797-L816) | `checked_add(1)` → `control_tx.send` 성공 후에만 반영 |
| 2 | `request_shutdown(Drain)` Draining + `RefuseIfBusy` 승격 | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L866-L890) | `checked_add(1)` → `control_tx.send` 성공 후에만 반영 |
| 3 | `request_shutdown(Drain)` Ready 진입 | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L902-L923) | `checked_add(1)` → `control_tx.send` 성공 후에만 반영 |
| 4 | `check_idle_shutdown()` Ready → `Draining(RefuseIfBusy)` | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1438-L1451) | `checked_add(1)` 실패 시 진단 기록 후 `Err(err)` 반환 (admission gate 무변경) |
| 5 | `process_control_event(RefuseIfBusy)` 직접 Ready 진입 | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1564-L1581) | `checked_add(1)` 실패 시 진단 기록 후 `Err(err)` 반환 |
| 6 | `process_drain_event()` Ready 직접 진입 (OS Signal/직접 Drain) | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1667-L1682) | `checked_add(1)` 실패 시 `Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)` 반환 (`external_stop_signal` 제외 진단 기록 후 전용 핸들러 위임) |
| 7 | `process_drain_event()` Draining + `RefuseIfBusy` 승격 | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1701-L1718) | `checked_add(1)` 실패 시 승격 거부 및 overflow 반환 |

### 3.2 경계·불변식 확인
- `u64::MAX - 1 -> u64::MAX` 전이는 허용되며([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L3389-L3401)), 이후 새 attempt 요청 시 state, mode, phase, `shutdown_attempt_id`, `control_rx` 큐 변경 없이 `SHUTDOWN_ATTEMPT_ID_OVERFLOW` 반환([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L3404-L3455)).
- Rollback(`rollback_shutdown_if_attempt`)과 동일 mode 병합(coalescing: `L720-L724`, `L768-L772`, `L860-L863`, `L1583-L1589`, `L1694-L1699`)은 `next_attempt_id()`를 호출하지 않으며 ID를 증가시키지 않는다.
- `u64::MAX` attempt의 `Ready` 롤백도 카운터 증가 없이 성공한다([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L3421-L3426)).

---

## 4. Mode Promotion / Send-Before-Mutate 감사

### 4.1 MPSC Channel 및 Lock Graph 검증
- 채널 선언: [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1031)의 `let (control_tx, control_rx) = mpsc::channel();`는 `std::sync::mpsc::channel()` unbounded FIFO MPSC이다.
- Ownership / Thread Affinity: `control_rx`는 `!Send, !Sync` 메인 스레드 전용 `OwnedDaemonSession`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L949-L960))이 단독 소유하고, `control_tx`는 `DaemonControlRef`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L340)) 및 `HeartbeatHandle`([singleton.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/singleton.rs#L380))가 보유한다.
- **Send-Before-Mutate & Deadlock 안전성**:
  - `request_shutdown()`의 3개 발급 지점 모두 `admission` mutex를 잡은 상태에서 ① 상태/mode 검증 → ② `checked_add(1)` → ③ unbounded non-blocking `control_tx.send(event)` → ④ **send 성공 시에만** `daemon_state` / `active_shutdown_mode` / `shutdown_phase` / `shutdown_attempt_id` 반영 순서를 따른다([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L797-L817), [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L866-L891), [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L902-L924)).
  - unbounded `mpsc::Sender::send()`는 대기하지 않으며 다른 lock을 획득하지 않으므로 lock inversion/deadlock이 불가능하다.
  - Consumer 스레드가 `control_rx`에서 깨어나 `process_control_event()`를 실행할 때도 `admission` mutex를 먼저 획득해야 하므로(`L1552`, `L1664`), 송신측 mutation이 완료된 일관된 상태만 관찰한다.
  - Send 실패(`Err(SendError)`) 시 즉시 `?`로 반환되어 `admission` 상태·ID·mode가 전혀 변경되지 않고 `DAEMON_CONTROL_CHANNEL_CLOSED`가 반환된다(`aud01_test_04`).
- **RefuseIfBusy 2단계 검증**: 사전 DB lock 검사(`L745`)를 `admission` mutex 밖에서 수행한 뒤 mutex를 재획득하여 `daemon_state`, `in_flight_work`, `active_workers`를 재검증한 후 send-before-mutate를 수행한다([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L755-L818)).

### 4.2 State/Mode 조합 검증표 (§4.3 매트릭스)

| 현재 상태 | 현재 mode | 요청 | 실제 코드 동작 및 위치 | 검증 |
|---|---|---|---|---|
| `Ready` | `None` | `Drain` | `checked_add(1)` → `send(Drain)` → `Draining(Drain)` 전이 (`L901-L925`) | **PASS** |
| `Ready` | `None` | `RefuseIfBusy` | in-memory 검사(`L730-L739`) → DB 사전 검사(`L745`) → mutex 재검증 + `checked_add(1)` → `send(RefuseIfBusy)` → `Draining(RefuseIfBusy)` (`L756-L819`) | **PASS** |
| `Draining` | `RefuseIfBusy` | `Drain` | `checked_add(1)` → `send(Drain)` → `active_shutdown_mode = Some(Drain)`, `attempt_id` 갱신 (`L864-L892`) | **PASS** |
| `Draining` | `Drain { timeout_secs: T0 }` | `Drain { timeout_secs: T1 }` | `Ok(RequestAccepted)` 즉시 반환(비증가, 미전송, `T0` 보존) (`L860-L863`, `L1694-L1699`) | **PASS** |
| `Draining` | `RefuseIfBusy` | `RefuseIfBusy` | `shutdown_in_progress && RefuseIfBusy` 확인 후 `Ok(RequestAccepted)` 병합 (`L720-L724`, `L768-L772`, `L1583-L1589`) | **PASS** |
| `Draining` | `None` (또는 `!shutdown_in_progress`) | `Drain` | `Err(ILLEGAL_DAEMON_STATE_TRANSITION)` 결정적 오류 반환 (`L853-L857`, `L893-L898`, `L1685-L1691`, `L1720-L1726`) | **PASS** |
| `Stopped` / `FailedClosed` | `None` | `Drain` | `request_shutdown`: `Err(DAEMON_UNAVAILABLE)` (`L834-L842`); `process_drain_event`: `Ok(Some(terminal))` (`L1729-L1730`) | **PASS** |

- **Explicit Drain vs ExternalStopSignal 30s timeout**: `ExternalStopSignal`이 `process_drain_event(30, ...)`를 호출하더라도 이미 `Draining(Drain { timeout_secs: existing_timeout_secs })`가 활성이면 `L1694-L1699`에서 `(adm.shutdown_attempt_id, existing_timeout_secs)`를 그대로 유지한다. 즉 명시적 10초 Drain이 30초로 연장되거나 단축되지 않는다(`aud01_test_03` Part B).

---

## 5. `RollbackOutcome` / Stale Rollback 감사

- `RollbackOutcome`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L290-L301))은 private enum으로 4개 변형(`RolledBackToReady`, `SupersededByDrain { timeout_secs }`, `AlreadyTerminal(DaemonState)`, `AttemptMismatch { state, mode, current_attempt_id }`)을 구분한다.
- `rollback_shutdown_if_attempt()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L519-L552)):
  1. `Stopped` 또는 `FailedClosed`는 즉시 `AlreadyTerminal` 반환 → terminal 상태의 Ready 역행 원천 차단.
  2. `daemon_state == Draining && shutdown_in_progress && active_shutdown_mode == Some(expected_mode) && shutdown_attempt_id == expected_attempt_id` 4조건 모두 일치 시에만 `Ready`, `Active`, `shutdown_in_progress = false`, `active_shutdown_mode = None` 복구(`RolledBackToReady`).
  3. 다른 `Drain`이 활성화된 경우 `SupersededByDrain` 반환 → 선행 Idle/`RefuseIfBusy` 실패나 Storage 오류가 승격된 `Drain`을 덮어쓰지 못함.
  4. 그 외(동일 mode의 새 attempt ID 등 ABA 상황 포함)는 `AttemptMismatch` 반환.
- **`transport.resume_ready()` 호출부 전수 검사**:
  - `check_idle_shutdown()` `Ok(Err(_))`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1471-L1475)): `RolledBackToReady`에서만 호출.
  - `check_idle_shutdown()` `Err(err)`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1484-L1486)): `RolledBackToReady`에서만 호출.
  - `process_drain_event()` timeout([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1763-L1773)) 및 quiescence error([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1806-L1816)): `RolledBackToReady`에서만 호출.
  - `process_control_event(RefuseIfBusy)`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1607-L1640))는 `begin_draining()`을 호출하지 않으므로 `resume_ready()`를 호출하지 않아 대칭성이 정확하다.
- 단, `check_idle_shutdown()` `Err` 분기(`L1481-L1490`) 및 `process_control_event(RefuseIfBusy)` `Err` 분기(`L1629-L1640`)는 `AlreadyTerminal` 반환 시에도 `Err(err)`를 반환한다(`run_until_stopped_inner()`에서는 `self.state()` 재확인으로 안전 종료되나, 직접 호출 경로 일관성 차원에서 **`REAUD-03` (LOW)** 기록).

---

## 6. Drain Request Preservation Race A / B 감사

- **Race A (Idle Auto-Shutdown vs Drain Promotion — `aud01_test_01`)**:
  - [daemon_lifecycle_and_shutdown.rs](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs#L2479-L2640)
  - `clock.advance_secs(901)` 후 unexpired non-singleton lock(`clock + 120s`) 존재 상태에서 `check_idle_shutdown()`이 Call #1 barrier(`idle_enter`/`idle_proceed`)에 진입 → `Draining(RefuseIfBusy)` 상태에서 워커 스레드가 `try_admit_work()`(`ENGINE_DRAINING`) 확인 및 `request_shutdown(Drain { 30 })` 승격 → Busy 서브케이스(Subcase A)는 롤백 거부 후 `resume_ready` 0회, `drain_enter`/`drain_release`를 거쳐 Call #2 `Drain`이 실제로 소비되어 `StoppedCleanly`, `runtime_diagnostics().is_empty()`, `cleanup_errors().is_empty()` 도달. Storage Error 서브케이스(Subcase B)는 Call #1에서 `AppError::Storage` 반환 시 `SupersededByDrain`으로 롤백 거부 + `runtime_diagnostics[0]` (`source = "check_idle_shutdown"`, `superseded_by_drain = true`) 보존 + Call #2 `Drain`이 중단 없이 실행되어 `StoppedCleanly` 달성.
- **Race B (RefuseIfBusy vs Drain Promotion — `aud01_test_02b_1`, `02b_2`, `02b_3`)**:
  - **`02b_1`**([L2644-L2783](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs#L2644-L2783)): 사전 `list_execution_locks` Call #1 Quiescent(`list_locks_calls == 1`) 확인 후 `control_rx` 대기 상태에서 `Drain { 30 }` 승격 → 이벤트 루프가 queue의 `RefuseIfBusy` 이벤트 소비 시 이미 `Drain`이 활성이라 `ENGINE_DRAINING` 단락 후 Call #2를 `Drain`으로 진입(`list_locks_calls == 2`) 검증. Subcase B에서는 Call #2 `Drain`의 Storage Error가 `Ready` 복귀 + `RuntimeDiagnostic` 보존(`OQ-M05-02`) 후 재요청 `Drain` 성공을 검증.
  - **`02b_2`**([L2786-L2964](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs#L2786-L2964)): 사전검사 Call #1 통과(`list_locks_calls == 1`) → 소비자 `RefuseIfBusy` 처리 Call #2 barrier 진입 → `Drain { 30 }` 승격 → Subcase A(Busy)/B(Storage Error) 모두 stale rollback 거부, `resume_ready` 0회, Call #3(`list_locks_calls == 3`) `Drain` 실행, Subcase B에서 `runtime_diagnostics[0]` (`source = "process_control_event.refuse_if_busy"`, `error_category = "storage"`, `error_code = "list_execution_locks"`, `superseded_by_drain = true`) 및 `cleanup_errors().is_empty()`를 실제 이벤트 루프(`run_until_stopped`)로 검증.
  - **`02b_3`**([L2967-L3140](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs#L2967-L3140)): Ordering 1(Promotion-first: `RefuseIfBusy` Call #2 barrier에서 승격 → Call #3 `Drain` 완료, `resume_ready` 0회), Ordering 2A(Idle rollback-first: `resume_rx.recv()`로 실제 `resume_ready()` 호출 이후 `Ready`에서 신규 `Drain` 완료), Ordering 2B(RefuseIfBusy rollback-first: `ref_checked` barrier 후 `Ready` 복귀 상태에서 신규 `Drain` 완료) 검증.

---

## 7. `RuntimeDiagnostic` 구조 / 보존 / 진단 관찰성

- **유계 FIFO 및 압축**: `MAX_RUNTIME_DIAGNOSTICS = 32`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L35)). `SharedControlState::runtime_diagnostics: Mutex<VecDeque<RuntimeDiagnostic>>`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L336))는 `admission` mutex와 완전히 분리된 leaf lock이며, 락 내부([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L489-L516))에서 `storage`, `transport`, `admission`, 외부 콜백을 전혀 호출하지 않는다.
- **중복 압축 / 오버플로 안전**: 직전 레코드와 `(source, error_category, error_code, superseded_by_drain)` 일치 시 `occurrences = last.occurrences.saturating_add(1)` 및 `occurred_at` 갱신(`L494-L503`); 상한 `32` 도달 시 `pop_front()`로 가장 오래된 레코드를 FIFO 축출(`L505-L507`).
- **Snapshot Getter**: `DaemonControlRef::runtime_diagnostics()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L468-L476)) 및 `OwnedDaemonSession::runtime_diagnostics()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1394-L1399))는 `Vec<RuntimeDiagnostic>` clone 스냅샷을 반환해 외부에서 내부 `VecDeque`나 `MutexGuard`를 조작할 수 없다.
- **기록 완전성 & `superseded_by_drain` 정확성**:
  - `check_idle_shutdown()`([L1442`, `L1487-L1488`]): overflow 및 DB/storage 오류를 `RollbackOutcome`(`SupersededByDrain` 여부) 기반으로 정확히 기록.
  - `process_control_event(RefuseIfBusy)`([L1568`, `L1630-L1638`]): overflow 및 DB/storage 오류를 `RollbackOutcome` 기반으로 정확히 기록.
  - `process_drain_event()`([L1671-L1673`, `L1705-L1711`, `L1780`, `L1817`]): drain timeout(`ABORT_SHUTDOWN_UNCERTAIN`), storage 오류 및 비-OS-signal overflow 기록 (`external_stop_signal`의 overflow는 전용 핸들러 `L1527`에서 정확히 1회만 기록하여 이중 기록 방지).
  - `request_shutdown()`([L801`, `L870`, `L906`]): mutex `drop(adm)` 이후에 `record_runtime_diagnostic` 호출하여 lock nesting 0건.
  - `is_expected_busy_error()`([L221-L227]): `"ENGINE_BUSY_ACTIVE_WORK"` 및 `"ENGINE_DRAINING"` 제외 확인.
  - `run_until_stopped_inner()`([L1900-L1920]): 오류 기록은 `process_control_event`/`check_idle_shutdown` 반환 **직전** 완료되므로 `Err(_)` 무시 경로에서 진단이 유실되지 않으며, `cleanup_errors`는 치명/cleanup 실패 전용으로 완전히 분리되어 있다.

---

## 8. 오류 분류 — 특히 `LOCK_OWNERSHIP_UNCERTAIN`

### 8.1 5종 오류 분류표

| 오류 분류 | 실제 오류 / 심볼 | `cleanup_errors` | `runtime_diagnostics` | 상태 전이 및 루프 동작 |
|---|---|---|---|---|
| **Expected Busy** | `ENGINE_BUSY_ACTIVE_WORK`, `ENGINE_DRAINING` (`mod.rs:221-227`) | 미기록 | **미기록** | 승격 없으면 `Ready` 롤백 / 승격 시 `Draining` 유지 |
| **Transient Storage Error** | `AppError::Storage`, 비-싱글톤 락 파싱 `LOCK_OWNERSHIP_UNCERTAIN` (`mod.rs:563`) | 미기록 | **기록** | 승격 없으면 `Ready` 롤백(`OQ-M05-02`) / 승격 시 `Draining` 유지 |
| **Attempt ID Exhaustion** | `SHUTDOWN_ATTEMPT_ID_OVERFLOW` (`mod.rs:319`) | OS signal cleanup 실패 시에만 | **기록** | Explicit: `Err` 무변경 / OS Signal: `FailedClosed` 1회 전이 |
| **Ownership Uncertain / Fatal** | `HeartbeatLost`, `FatalStorageFencing` (`mod.rs:278-279, 1514-1523`) | **필수 기록** | (종단 사유는 `cleanup_errors`) | 즉시 `FailedClosed`, `db_ownership = LostOrUncertain`, DB 미해제 |
| **Drain Timeout / Uncertain** | `ABORT_SHUTDOWN_UNCERTAIN` (`mod.rs:1775, 1819`) | 미기록 | **기록** (`L1780, L1817`) | `Ready` 롤백 (`OQ-M05-02`: 강제 종료 금지) |

### 8.2 `LOCK_OWNERSHIP_UNCERTAIN` 전수 추적 (핵심 안전성 확인)
저장소 전반의 `LOCK_OWNERSHIP_UNCERTAIN` 생성 지점을 전수 조사한 결과는 다음과 같다.

1. **Singleton 소유권/Fencing 계층 (진짜 Ownership Uncertain)**:
   - [sqlite.rs](file:///C:/projects_ai/gantry/crates/gantry-storage/src/sqlite.rs#L228): `begin_fenced_immediate_tx()` 내 `system:engine:singleton` 행의 `expires_at` 손상 시 발생 → 이후 heartbeat/write fencing 오류로 귀결.
   - [repository.rs](file:///C:/projects_ai/gantry/crates/gantry-storage/src/repository.rs#L1378-L1590): `renew_execution_lock()`, `claim_singleton_lock()`, `release_singleton_lock_in_place()` 내 타임스탬프/만료시각 파싱 오류 또는 잘못된 `owner_id`.
   - [singleton.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/singleton.rs#L43-L319): `VerifiedDeadOwnerProof`, `claim_singleton()` 중 singleton lock row 파싱/수명 불일치.
   - [singleton.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/singleton.rs#L402-L411): **Heartbeat 스레드**가 `storage.renew_execution_lock(SINGLETON_LOCK_KEY, ...)` 호출 시 어떤 오류(`LOCK_OWNERSHIP_UNCERTAIN` / `STALE_FENCING_TOKEN` 포함)든 받으면 **즉시 `DaemonControlEvent::HeartbeatLost`를 전송**한다. 또한 transport/storage fencing 감지는 `DaemonControlRef::signal_fatal_fencing()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L415-L420))를 통해 `FatalStorageFencing`으로 전달된다. 두 경로 모두 `handle_fatal_control_event()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1514-L1523))에서 즉시 `FailedClosed` + `LostOrUncertain` 처리된다.
2. **Startup Recovery ([recovery.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/recovery.rs#L44))**:
   - 비-싱글톤(`!= SINGLETON_LOCK_KEY`) 락의 `expires_at` 파싱 오류 시 `LOCK_OWNERSHIP_UNCERTAIN`을 반환하여 부트 자체가 `FailedClosed` 된다([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1246-L1254)).
3. **Quiescence Check ([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L554-L578))**:
   - `check_quiescent_db_locks()`가 호출하는 `SqliteStorage::list_execution_locks()`([repository.rs](file:///C:/projects_ai/gantry/crates/gantry-storage/src/repository.rs#L1345-L1367))는 `begin_fenced_immediate_tx()`를 사용하지 않는 **읽기 전용 SELECT**이다.
   - `check_quiescent_db_locks()`는 `if lock.resource_key == SINGLETON_LOCK_KEY { continue; }`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L558-L560))로 싱글톤 행을 건너뛰며, `L563`의 `LOCK_OWNERSHIP_UNCERTAIN`은 **오직 작업용 비-싱글톤 락 row의 `expires_at` 문자열이 손상된 경우**에만 생성된다.
   - **결론**: 현재 코드베이스에서는 Singleton Ownership Loss가 `check_quiescent_db_locks()`의 transient 경로로 유입되어 `Ready`로 유지되는 치명 경로가 **실제로 존재하지 않는다**(`BLOCKER`/`HIGH` 아님). 그러나 동일한 오류 코드명 `LOCK_OWNERSHIP_UNCERTAIN`을 비-싱글톤 quiescence 불확실성과 싱글톤 ownership 불확실성에 겸용하고 있으며, 향후 `StoragePort` 구현체가 `list_execution_locks()`에 `STALE_SINGLETON_FENCING`이나 싱글톤 `LOCK_OWNERSHIP_UNCERTAIN`을 반환할 경우 비종단으로 처리될 위험이 있으므로 **`REAUD-01` (MEDIUM)**으로 기록한다.

---

## 9. `ExternalStopSignal` Saturation / Latch / Interleaving 감사

### 9.1 두 카운터 분리 및 Atomic 알고리즘
- `ExternalStopSignal`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L143-L201))은 `requested_gen: AtomicU64` + `overflow_pending: AtomicBool`로 구성되며, `AdmissionState.shutdown_attempt_id`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L311))와 완전히 분리되어 있다.
- `notify()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L165-L180)): `fetch_add` / wrapping 연산 0건. `cur == u64::MAX`이면 `overflow_pending.store(true, Ordering::SeqCst)` 후 즉시 `u64::MAX` 반환(wait-free path), `cur < u64::MAX`이면 `compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)` CAS 루프로 lock-free(doc/주석에서 wait-free로 과장하지 않음을 확인: `L162-L164`).
- Win32 `ctrl_handler`([apps/daemon/src/main.rs](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L57-L66)): 오직 `CONSOLE_SHUTDOWN_SIGNAL.notify()`만 호출하며 mutex, allocation, I/O, logging, blocking이 전혀 없다.

### 9.2 9종 Interleaving 무손실·무루프 증명 (§7.2)

1. **`load(requested_gen)` 직전 `notify()`**: `observed >= new_gen > consumed_gen` → `SignalAttempt::Generation(observed)`로 즉시 소비.
2. **`load(requested_gen)` 직후 `notify()`**: 소비 완료 후 `consumed_gen = attempt_gen`(이전 스냅샷)만 전진(`mod.rs:1886`). 다음 루프에서 `requested_gen > consumed_gen`이므로 유실 0건.
3. **`requested_gen == u64::MAX`에서 `overflow_pending` set 직전/직후 `notify()`**: 직전이면 `swap(false)`가 이번 사이클에서 `OverflowLatch` 소비; 직후면 `store(true, SeqCst)`가 다시 `true`를 남겨 다음 반복 1회 재관측.
4. **`overflow_pending.swap(false, SeqCst)`와 `notify()` 동시 실행 (`SeqCst` 전순서)**: `swap(false)`가 선행하면 `notify()`의 `store(true)`가 남아 다음 반복 실행 보장; `notify()`가 선행하면 이번 `swap(false)`가 `true`를 획득해 이번 반복에서 처리.
5. **Drain 진행 중 `notify()`**: Drain 전에 `take_pending_attempt()`가 이미 `observed` 또는 `swap(false)`를 완료하므로 Drain 도중 도착한 `notify()`는 반드시 미소비 상태로 남아 Drain이 타임아웃 복귀 시 다음 루프에서 처리.
6. **Drain 타임아웃 직전/직후 `notify()`**: 타임아웃 롤백으로 `Ready` 복귀 후(`process_drain_event` `Err` 반환), 다음 루프 선두의 `has_pending` 재평가 시 `requested_gen > consumed_gen` 또는 `overflow_pending == true`가 보존되어 재시도. 추가 신호가 없으면 둘 다 false이므로 **busy loop 0건**.
7. **Latch 소비 후 신규 `notify()`**: `overflow_pending`가 `false`에서 다시 `true`로 설정되므로 1회 정확히 처리.
8. **동일 signal burst**: `Generation` 경로는 최신 `observed`까지 일괄 병합해 Drain 1회 실행; `OverflowLatch` 경로는 `swap(false)` 전 burst를 1회, 실행 중 burst를 최대 1회 더 처리한 후 정지(무한 루프 없음).
9. **`requested_gen == u64::MAX`와 `attempt_id == u64::MAX` 동시 도달**: `OverflowLatch` 1회 소비 후 `process_drain_event(30, "external_stop_signal")` 호출 → 활성 Drain 없으면 `SHUTDOWN_ATTEMPT_ID_OVERFLOW` 반환 → `handle_external_signal_attempt_exhaustion()`이 즉시 `FailedClosed` 반환으로 루프 종료(반복/재시도 없음).

### 9.3 Legacy `AtomicBool` 경로
- `run_until_stopped(Some(&AtomicBool))`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1831), [L1852-L1871](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1852-L1871))은 공개 메서드 시그니처 상 `run_until_stopped_with_signal()`([L1837-L1842])과 상호 배타적이다. `flag.swap(false, Ordering::SeqCst)`로 Drain 실행 전 소비하므로 Drain 중/타임아웃 후 도착한 새 신호가 유지되며, 동일하게 `SHUTDOWN_ATTEMPT_ID_OVERFLOW` 시 `handle_external_signal_attempt_exhaustion()`을 탄다.

---

## 10. OS Signal Attempt Exhaustion 및 Singleton Fencing/Cleanup 감사

- **`process_drain_event()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1665-L1737))**:
  - 이미 `Draining(Drain { timeout_secs })`가 활성이면 `checked_add(1)`을 호출하지 않고 `(adm.shutdown_attempt_id, existing_timeout_secs)`를 **재사용**하므로 `attempt_id == u64::MAX` 상태에서도 활성 Drain을 정상 완료시킨다(`ut_03` Part D).
  - `Ready` 또는 `Draining(RefuseIfBusy)`에서 새 attempt가 필요하나 `u64::MAX`면 `Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)`를 반환하고, `run_until_stopped_inner()`([L1861-L1869], [L1888-L1896])가 `handle_external_signal_attempt_exhaustion()`을 단 1회 호출하여 `DaemonState::FailedClosed`로 즉시 루프를 탈출한다.
- **`handle_external_signal_attempt_exhaustion()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1525-L1537)) & `cleanup_canonical()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1929-L1984))**:
  - `control.record_runtime_diagnostic("external_stop_signal", &err, false)` 후 `DaemonState::FailedClosed` 설정, `self.last_shutdown_outcome = None`(거짓 `StoppedCleanly` 금지).
  - **Singleton Fencing/Cleanup 계약**: Attempt ID 고갈로 `self.db_ownership`을 `LostOrUncertain`으로 위조하지 않는다. `cleanup_canonical(DaemonState::FailedClosed)`의 `L1951-L1960` 조건(`allow_pre_ready_failed_release`)에 따라 `DbSingletonOwnership::VerifiedOwned` + 상태 `FailedClosed` + `self.cleanup_errors.is_empty()`이면 ① Transport stop → ② Heartbeat stop/join → ③ **DB singleton in-place CAS release** → ④ OS LockFileEx/Mutex guard 해제를 Phase B-1 순서대로 정확히 1회(`cleanup_executed`) 수행한다(`ut_03` Part B). 반대로 이미 `LostOrUncertain`인 경우에는 `allow_pre_ready_failed_release == false`이므로 DB release를 건너뛴다(`ut_03` Part C).
  - 단, `run_until_stopped_inner()` 상단에서 `external_stop_signal`을 검사하기 직전 `control_rx.try_recv()`로 대기 중인 `HeartbeatLost`/`FatalStorageFencing`을 먼저 확인하지는 않는다(**`REAUD-02` LOW**; 실제 DB 계층은 SQLite CAS `WHERE owner_id = ? AND fencing_token = ?`로 cross-owner 덮어쓰기를 원천 차단함 — [repository.rs](file:///C:/projects_ai/gantry/crates/gantry-storage/src/repository.rs#L1600-L1620)).

---

## 11. `stderr` JSON Allowlist 및 민감정보 감사

- **`apps/daemon/src/main.rs` ([L85-L97](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L85-L97), [L246-L294](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L246-L294))**:
  - `serde` 및 `serde_json`은 이미 [apps/daemon/Cargo.toml](file:///C:/projects_ai/gantry/apps/daemon/Cargo.toml#L17-L18)과 [crates/gantry-app/Cargo.toml](file:///C:/projects_ai/gantry/crates/gantry-app/Cargo.toml#L13-L14)의 직접 dependency이며 manifest/lockfile 변경은 0건이다.
  - 종료 후 `session.runtime_diagnostics()` 스냅샷과 `session.cleanup_errors()`, `final_state == DaemonState::FailedClosed`를 확인하여 조건부 1줄 JSON을 `stderr`에 출력한다(실시간 스트리밍이 아닌 **종료 시점 snapshot**).
  - 출력 allowlist 필드: `event` (`"daemon_failed_closed"` | `"daemon_exited_with_diagnostics"`), `state`, `instance_id`, `cleanup_error_count`, `cleanup_error_categories`, `runtime_diagnostics` (`source`, `error_category`, `error_code`, `summary`, `occurred_at`, `occurrences`, `superseded_by_drain`).
  - Raw `cleanup_errors` 문자열 및 raw `AppError` 메시지(SQL bind 값, 파일 경로, token, secret 포함 가능)는 출력하지 않고 `project_cleanup_error_category()`(5개 정적 문자열)와 `project_safe_error()`([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L229-L273))의 정적 투영만 사용한다.
  - `stdout`의 `daemon_ready` 계약([main.rs](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L232-L243)) 및 exit code(`Stopped => 0`, `FailedClosed | _ => 1`) 계약([L290-L294](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L290-L294))은 변경 없이 보존된다.
  - **기존 범위 외 Boot 실패 경로 주의(`REAUD-04` LOW)**: [main.rs](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L106-L109), [L119-L122](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L119-L122), [L134-L137](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L134-L137), [L220-L225](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L220-L225)의 기존 부트 중단 `stderr` JSON은 `"error": err` / `"cleanup_errors": fail.cleanup_errors`를 그대로 직렬화한다(이번 AUD-01 변경 이전부터 존재하던 경로이며 B-2.2 전 정리 권고).
  - 실제 `gantry-daemon.exe` 프로세스 기동 후 OS signal + `stderr` JSON 실측 E2E는 **`NOT RUN`**이다.

---

## 12. Unit / Integration Test Boundary 및 테스트 결정성

### 12.1 Unit Tests ([mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L2006-L3655))
- `ut_01_rollback_outcome_variants_stale_attempt_and_aba` (`L3307-L3379`): `RollbackOutcome` 4변형(`RolledBackToReady`, `SupersededByDrain`, `AttemptMismatch` ABA, `AlreadyTerminal(Stopped | FailedClosed)`) 직접 검증.
- `ut_02_attempt_id_checked_add_u64_max_boundary_and_overflow_fail_closed` (`L3382-L3465`): `u64::MAX - 1 -> u64::MAX` 전이, 승격/`Ready`/idle overflow Fail-Closed(큐·상태 무변경), `u64::MAX` 롤백 성공, 진단 2건·`cleanup_errors` 분리 검증.
- `ut_03_external_stop_signal_saturation_latch_and_attempt_exhaustion_fail_closed` (`L3468-L3590`): `requested_gen` 포화 + `overflow_pending` latch 1회 소비, 4스레드×50회 + `Barrier` 동시성 notify/consume race, OS signal `u64::MAX` Fail-Closed(`VerifiedOwned` DB 해제 1회 / `LostOrUncertain` 0회 / 활성 `Drain` 재사용 `Stopped`), OS guard·transport·진단·`cleanup_errors` 검증.
- `ut_04_runtime_diagnostic_ring_buffer_dedup_eviction_and_busy_filtering` (`L3593-L3654`): Expected Busy 2종 미기록, 연속 동일 오류 `occurrences = 3` 압축, 비밀번호/경로 마스킹 확인, 35종 유입 시 32건 FIFO 유지(`op_03..op_34`), `cleanup_errors` 분리 검증. *(참고: `REAUD-05`에 기술된 대로 `ut_04`는 9개 variant 전체 중 2개를 동적 테스트하며 나머지는 정적 match로 보장됨.)*

### 12.2 Integration Tests ([daemon_lifecycle_and_shutdown.rs](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs#L2425-L3321))
- AUD-01 신규 통합 테스트 6건(`aud01_test_01`, `aud01_test_02b_1`, `aud01_test_02b_2`, `aud01_test_02b_3`, `aud01_test_03`, `aud01_test_04`) 전수 확인:
  - **`process_control_event()` / `check_idle_shutdown()` 직접 호출**: 신규 6개 테스트에서 **0건** (오직 기존 B-1 회귀 테스트 `L1719..L1806`에만 잔존). 모두 `request_shutdown()`, `run_until_stopped()`, `run_until_stopped_with_signal()` public 경로 사용.
  - **`thread::sleep()` 사용**: 신규 6개 테스트에서 **0건** (기존 B-1/B-2.1 테스트 `L1731..L2325`에만 존재).
  - **MockStorage hook / Barrier / VirtualClock 제어**:
    - `boot_aud01_test_session()`([L2425-L2460](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs#L2425-L2460))이 부트 중 `StartupRecoveryCoordinator`의 1회 호출 후 `list_locks_calls`를 0으로 초기화해 Call #1(사전검사)/#2(RefuseIfBusy)/#3(Drain) 카운트를 정확히 검증.
    - `aud01_test_01` 및 `aud01_test_02b_3` Ordering 2A는 `clock.advance_secs(901)` 이후에 120s TTL 비-싱글톤 락을 삽입해 Idle 시점 active lock이 만료되지 않도록 보장하며, `aud01_test_03`은 `VirtualClock.advance_secs(11)`로 10s vs 60s/30s deadline 경합을 결정론적으로 제어한다.
    - 참고 관찰(`REAUD-05`): `aud01_test_02b_3` Ordering 2B(`L3116-L3118`)는 `Ready` 복귀 대기 시 `thread::yield_now()` 스핀을 사용하며(2B 자체가 rollback-first 직후 상태 전이 관찰용이므로 non-sleep 대안), 5개 테스트가 `Barrier::wait()`를 사용해 개별 assertion 실패 시 테스트 바이너리가 해당 스레드에서 블로킹될 가능성은 있다(모두 3.07s 내 통과로 정상 종료 확인).

---

## 13. 독립 테스트 · Clippy · Build 결과

> **실행 환경 제약 명시**: Windows AppContainer 샌드박스 환경에서 `target\debug\.cargo-build-lock` 파일 잠금 열기 시 `액세스가 거부되었습니다. (os error 5)`로 차단되어, Cargo 명령(test/clippy/build)은 샌드박스 거부 확인 후 `BypassSandbox: true`로 독립 실행하였으며, `cargo fmt --all -- --check`, `git diff --check`, 모든 Git/SHA-256 검증은 표준 샌드박스 내에서 수행하였다.

| # | 검증 명령 | 상태 | Exit Code | 상세 결과 |
|---|---|---|---|---|
| 1 | `cargo fmt --all -- --check` | **PASS** | `0` | 워크스페이스 전체 포맷 차이 0건 |
| 2 | `cargo test -p gantry-app --lib --offline` | **PASS** | `0` | **5 passed; 0 failed; 0 ignored** (`ut_01`~`ut_04` + `approval_command_uses_canonical_rev02_names`) |
| 3 | `cargo test -p gantry-app --test daemon_lifecycle_and_shutdown --offline` | **PASS** | `0` | **14 passed; 0 failed; 0 ignored** (기존 8개 + AUD-01 신규 6개, 3.06s) |
| 4 | `cargo test -p gantry-storage --test mission_05_b1_startup_recovery --offline` | **PASS** | `0` | **2 passed; 0 failed; 0 ignored** (0.31s) |
| 5 | `cargo test --workspace --offline` | **PASS** | `0` | 전체 워크스페이스 **109 passed; 0 failed; 0 ignored** (아래 상세 표 참조) |
| 6 | `cargo clippy --workspace --all-targets --offline -- -D warnings` | **PASS** | `0` | 경고/오류 0건 (`1.56s`) |
| 7 | `cargo build -p gantry-daemon -p gantry-cli -p gantry-desktop --offline` | **PASS** | `0` | 3개 바이너리/Tauri 앱 빌드 성공 (`1.05s`) |
| 8 | `git diff --check` | **PASS** | `0` | 공백 오류·충돌 마커 0건 |
| - | 실 OS 콘솔 신호 (`CTRL_C`/`CLOSE`/`LOGOFF`/`SHUTDOWN`) & `gantry-daemon.exe` live `stderr` JSON / `u64::MAX` 바이너리 E2E | **NOT RUN** | - | `ut_03` 유닛 테스트 및 `daemon_multiprocess_windows`(`CTRL_BREAK_EVENT`)로 부분 대체 |

### 13.1 `cargo test --workspace --offline` 바이너리별 집계

| 크레이트 / 타겟 | Passed | Failed | Ignored | 비고 |
|---|---:|---:|---:|---|
| `gantry-adapters` unit (`src/lib.rs`) | 5 | 0 | 0 | |
| `gantry-adapters` (`daemon_identity_and_os_singleton`) | 8 | 0 | 0 | `os_singleton_child_entrypoint_helper`의 자식 프로세스 재실행(`1 passed; 7 filtered out`)은 기존 8개 중 1개의 subprocess 실행 |
| `gantry-app` unit (`src/lib.rs`) | 5 | 0 | 0 | 기존 1 + AUD-01 `ut_01`~`ut_04` |
| `gantry-app` (`daemon_lifecycle_and_shutdown`) | 14 | 0 | 0 | 기존 8 + AUD-01 신규 6 |
| `gantry-cli` unit (`src/main.rs`) / (`cli_smoke`) | 0 / 4 | 0 / 0 | 0 / 0 | |
| `gantry-daemon` unit (`src/main.rs`) / (`daemon_multiprocess_windows`) | 0 / 1 | 0 / 0 | 0 / 0 | `CTRL_BREAK_EVENT` 다중 프로세스 검증 포함 |
| `gantry-desktop` lib (`src/lib.rs`) / main (`src/main.rs`) | 1 / 0 | 0 / 0 | 0 / 0 | |
| `gantry-domain` unit (`src/lib.rs`) | 10 | 0 | 0 | |
| `gantry-graph` unit (`src/lib.rs`) | 7 | 0 | 0 | |
| `gantry-harness` unit (`src/lib.rs`) | 5 | 0 | 0 | |
| `gantry-loop` unit (`src/lib.rs`) | 4 | 0 | 0 | |
| `gantry-storage` unit (`src/lib.rs`) | 0 | 0 | 0 | |
| `gantry-storage` (`mission_02_governance` / `03_runtime` / `04_loop`) | 4 / 7 / 13 | 0 | 0 | |
| `gantry-storage` (`mission_05_b1_singleton_storage` / `startup_recovery` / `schema_foundation`) | 5 / 2 / 6 | 0 | 0 | |
| Doc-tests (`gantry_app` 8 + 타 크레이트 0) | 8 | 0 | 0 | `compile_fail` 계약 8건 포함 |
| **총계** | **109** | **0** | **0** | 자식 프로세스 헬퍼 1회 재실행 별도 구분 |

---

## 14. 변경 범위 및 기존 B-2.1 변경 보존

1. **AUD-01 수정 허용 3개 파일 준수**:
   - [apps/daemon/src/main.rs](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs)
   - [crates/gantry-app/src/daemon/mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs)
   - [crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs)
2. **나머지 3개 B-2.1 파일 무수정 (SHA-256 바이트 단위 검증 일치)**:
   - `crates/gantry-app/src/daemon/ports.rs`: `2B7C21FC82919E54A2AE357120D11F91351D7CC51072D1168317FB6D29678B47` (일치)
   - `crates/gantry-app/src/service.rs`: `35E797481E42FC9802B67810E5E8FF88EB6A1D224DEBCDE361E7EF5C9C758A38` (일치)
   - `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`: `0F56F569B4880038D32B6819192EDB710CCFA4D90B65D8EBD10146EBAD688D63` (일치)
3. **금지 항목 준수**: `Cargo.toml` / `Cargo.lock` / DB migration / schema / 신규 dependency 0건, 신규 소스·테스트 파일 0건, 기존 거버넌스 문서 무수정, Staged·Commit·Push 0건, 테스트 실행 전후 Git 상태 완전 동일.

---

## 15. Findings 목록

- **BLOCKER**: 0건
- **HIGH**: 0건
- **MEDIUM**: 1건 (`REAUD-01`)
- **LOW**: 3건 (`REAUD-02`, `REAUD-03`, `REAUD-04`)
- **OBSERVATION**: 1건 (`REAUD-05`)

| ID | 심각도 | 대상 / 위치 | 내용 및 영향 |
|---|---|---|---|
| **REAUD-01** | **MEDIUM** | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L561-L570), [sqlite.rs](file:///C:/projects_ai/gantry/crates/gantry-storage/src/sqlite.rs#L228), [repository.rs](file:///C:/projects_ai/gantry/crates/gantry-storage/src/repository.rs#L1378-L1590) | **오류 코드 의미 겸용(`LOCK_OWNERSHIP_UNCERTAIN`) 방어성 미흡**: 현재 `check_quiescent_db_locks()`는 싱글톤 락을 건너뛰고 비-싱글톤 락의 `expires_at` 손상에만 `LOCK_OWNERSHIP_UNCERTAIN`을 생성하며(`SqliteStorage::list_execution_locks()`도 unfenced SELECT), 실제 싱글톤 fencing 상실은 `HeartbeatLost`/`FatalStorageFencing`으로 직행하므로 현재는 안전하다. 그러나 향후 `StoragePort` 확장 시 `list_execution_locks()`가 `STALE_SINGLETON_FENCING` 또는 싱글톤 유래 `LOCK_OWNERSHIP_UNCERTAIN`을 반환하면 `process_control_event()`/`check_idle_shutdown()`이 이를 비종단으로 처리할 소지가 있으므로, 비-싱글톤 quiescence 오류 코드를 예: `NON_SINGLETON_LOCK_MALFORMED`로 분리하거나 `Err(err)` 분기에서 싱글톤 fencing kind 방어 검사를 두는 것이 안전하다. |
| **REAUD-02** | **LOW** | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1851-L1925) | **OS Signal Exhaustion과 대기 중인 `HeartbeatLost` 이벤트 경합 순서**: `run_until_stopped_inner()`가 `control_rx.recv_timeout()` 전에 `external_stop_signal`을 우선 평가하므로, `attempt_id == u64::MAX` 상태에서 `HeartbeatLost`가 이미 `control_rx`에 대기 중일 때 OS Signal이 먼저 관측되면 `handle_external_signal_attempt_exhaustion()`이 `VerifiedOwned` 기준으로 DB release를 시도한다. 실 운영에서는 DB CAS(`WHERE owner_id = ? AND fencing_token = ?`, [repository.rs](file:///C:/projects_ai/gantry/crates/gantry-storage/src/repository.rs#L1600-L1620))가 다른 승계자 락 덮어쓰기를 차단하므로 안전 불변식은 유지되나, exhaustion 핸들러 진입 전 `control_rx.try_recv()`로 `HeartbeatLost`/`FatalStorageFencing`을 먼저 드레인하면 완전히 차단된다. |
| **REAUD-03** | **LOW** | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1481-L1490), [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L1629-L1640) | **Rollback `AlreadyTerminal` 시 반환형 미세 비대칭**: `check_idle_shutdown()` `Ok(Err)`(`L1476`)과 `process_control_event(RefuseIfBusy)` `Ok(Err)`(`L1619`)는 `AlreadyTerminal(terminal)` 시 `Ok(Some(terminal))`를 반환하는 반면, 동일 함수들의 `Err(err)` 분기(`L1481-L1490`, `L1629-L1640`)는 `AlreadyTerminal`을 별도 처리하지 않고 `Err(err)`를 반환한다. `run_until_stopped_inner()`는 `self.state()` 재확인으로 정상 종료하므로 런타임 영향은 없으나, 직접 API 호출자의 일관성을 위해 향후 정렬 권고. |
| **REAUD-04** | **LOW** (범위 외 기존 코드) | [apps/daemon/src/main.rs](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L106-L109), [L119-L122](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L119-L122), [L134-L137](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L134-L137), [L220-L225](file:///C:/projects_ai/gantry/apps/daemon/src/main.rs#L220-L225) | **부트 실패 경로 `stderr` JSON의 raw `AppError`/`cleanup_errors` 직렬화**: AUD-01로 추가된 런타임 종료 경로(`L246-L288`)는 allowlist 카테고리 투영을 엄격히 준수하나, 기존 B-1/B-2.1 부트 단계 실패 출력(`daemon_failed_closed`, `daemon_boot_aborted`)은 여전히 raw `error` / `cleanup_errors`를 JSON에 포함한다(DB 경로 등 노출 가능). Phase B-2.2에서 동일 allowlist 투영 적용 권고. |
| **REAUD-05** | **OBSERVATION** | [mod.rs](file:///C:/projects_ai/gantry/crates/gantry-app/src/daemon/mod.rs#L3593-L3654), [daemon_lifecycle_and_shutdown.rs](file:///C:/projects_ai/gantry/crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs#L3116-L3118) | **테스트 정밀도 관찰 3건**: (1) 구현 보고서 §11은 `ut_04`에서 9개 variant 투영을 검증했다고 적었으나 실제 `ut_04`는 `Conflict`/`Storage`만 테스트하고 나머지 7개 variant는 `project_safe_error()` 컴파일 타임 exhaustive match로 보장된다. (2) `aud01_test_02b_3` Ordering 2B는 `Ready` 복귀 관측 시 `std::thread::yield_now()` 스핀을 사용한다. (3) `Barrier` 대기 중 assertion 패닉 시 타임아웃 없는 영구 대기가 발생할 수 있으나 정상 실행 시 3.06s 내 완전 결정론적으로 통과한다. |

---

## 16. 잔여 위험 및 Phase B-2.2 / B-2.3 영향

1. **실 `gantry-daemon.exe` 프로세스 `stderr` JSON & 비-`CTRL_BREAK` 콘솔 시그널 (`NOT RUN`)**: 단위 테스트 `ut_03` 및 `daemon_multiprocess_windows` (`CTRL_BREAK_EVENT`) 외의 `CTRL_C_EVENT` / `CTRL_CLOSE_EVENT` / `CTRL_LOGOFF_EVENT` / `CTRL_SHUTDOWN_EVENT` 실콘솔 주입과 종료 후 `stderr` JSON 파싱 E2E는 미실행 상태다. Phase B-2.2/B-2.3 통합 하네스에서 실바이너리 stdout(`daemon_ready`) + stderr(`daemon_exited_with_diagnostics`/`daemon_failed_closed`) 검증을 포함하는 것이 좋다.
2. **`AUD-04` (`check_idle_shutdown()` `connected_clients` TOCTOU)**: `NoopTransportHook` 기반의 Phase B-2.1에서는 `connected_clients`가 항상 0이나, Phase B-2.2 Named Pipe IPC에서 다중 클라이언트가 접속/종료하는 동시 경합에서는 Idle 검사와 client handshake 간 원자성 보강이 필요하다.
3. **실시간 진단 관찰성과 에러 분류 정리**: Phase B-2.2 IPC 상태 조회 엔드포인트에 `control.runtime_diagnostics()` 스냅샷을 연결하면 장시간 상주 데몬에서도 비종단 Storage/Drain 오류를 실시간 관측할 수 있으며, `REAUD-01`(오류 코드 분리) 및 `REAUD-04`(부트 실패 `stderr` allowlist 적용)를 B-2.2 착수 전/중 정리 항목으로 반영하는 것을 권고한다.

---

## 17. 최종 판정

### 독립 재감사 최종 판정: **`PASS_WITH_NON_BLOCKING_RISKS`**

- **판정 근거**:
  1. `AUD-01`의 핵심 결함(Idle/`RefuseIfBusy`와 `Drain` 동시 경합 시 요청 유실, stale rollback에 의한 활성 `Drain` 덮어쓰기, `SendError` 시 phantom `Draining`, 비종단 Storage 오류 조용한 소실, `ExternalStopSignal` counter/latch overflow 및 attempt 고갈 시 무한 재시도/잘못된 cleanup)이 실제 `git diff HEAD` 및 현재 소스에서 모두 **안전하게 해결**되었음을 확인하였다.
  2. Phase B-1 Singleton Fencing / DB Ownership(`VerifiedOwned` vs `LostOrUncertain`) / Startup Recovery 및 B-2.1 기존 기능·공개 계약이 모두 보존되었으며, 승인된 3개 추가 수정 범위와 무수정 3개 파일 바이트 해시 불변성이 검증되었다.
  3. 독립 실행한 8개 검증 명령(`fmt`, `gantry-app --lib` 5, `daemon_lifecycle_and_shutdown` 14, `mission_05_b1_startup_recovery` 2, `--workspace` 109, `clippy --all-targets -- -D warnings`, 3개 바이너리 `build`, `git diff --check`)이 **전원 0 실패 통과**하였다.
  4. BLOCKER와 HIGH 결함은 0건이나, `REAUD-01`(MEDIUM) ~ `REAUD-04`(LOW) 후속 권고 항목과 실바이너리 `stderr` JSON / 일부 Win32 콘솔 이벤트 `NOT RUN`이 존재하므로 지시서 §11 기준에 따라 **`PASS_WITH_NON_BLOCKING_RISKS`**로 판정한다.

---

## 18. Commit / Push 권고 여부

- **권고: 조건부 승인 권고 (`RECOMMEND_APPROVE` for Phase B-2.1 Commit/Push)**
- **구체 지침**:
  1. 현재 Working Tree의 tracked 6개 수정 파일(`apps/daemon/src/main.rs`, `crates/gantry-app/src/daemon/mod.rs`, `crates/gantry-app/src/daemon/ports.rs`, `crates/gantry-app/src/service.rs`, `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`, `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`)은 Phase B-2.1 + `AUD-01` 커밋/푸시 대상으로 **기술적으로 준비 완료** 상태다.
  2. 커밋 전 `docs/missions/MISSION-05/*.md` untracked 거버넌스 문서들의 커밋 포함/제외 여부만 저장소 운영 정책에 맞게 분리 선택한다.
  3. `REAUD-01`~`REAUD-04`는 현 B-2.1 범위(`NoopTransportHook`, 단일 호스트 CLI/Daemon)의 핵심 안전성을 훼손하지 않는 비차단 후속 항목이므로, Phase B-2.2 Named Pipe IPC 착수 시 선결/병행 과제로 추적하는 조건으로 Phase B-2.1 Commit/Push 진행을 권고한다.
