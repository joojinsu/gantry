# Mission 05 — Phase B-2.1 AUD-01 Design Review Addendum Report

- **작업 대상**: Mission 05 — Phase B-2.1 `AUD-01` Candidate B 설계 보완 (`ADD-01`, `ADD-02`, `ADD-03`)
- **기준 지시서**: `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-ADDENDUM-WORK-ORDER.md`
- **선행 설계 문서**: `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW.md`
- **독립 감사 근거**: `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`
- **작업 모드**: STRICT READ-ONLY / DESIGN ONLY (소스·테스트·타 문서 무수정, Cargo 미실행, Git 쓰기 미수행)
- **저장소 / 브랜치 / 기준 HEAD**: `C:\projects_ai\gantry` / `master` / `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- **최종 판정**: **`READY_FOR_IMPLEMENTATION`** *(설계 완료 판정이며 구현 승인을 의미하지 않음)*

---

## 1. 감사 개요 및 Git Preflight

본 Addendum은 기존 AUD-01 설계 검토에서 선정한 Candidate B(`Mode Promotion + Private Monotonic shutdown_attempt_id + In-Lock Send-Before-Mutate + Attempt-Guarded Rollback`)에 대해 남아 있던 3개 정밀 설계 항목을 실제 Working Tree 소스(`git diff HEAD`)와 `AppError` / `run_until_stopped_inner()` / `MockStorage` 구조에 근거하여 검증·확정한다.

1. **`ADD-01`**: `shutdown_attempt_id`의 `checked_add(1)` 기반 엄격한 단조 증가 및 `u64::MAX` overflow Fail-Closed 계약
2. **`ADD-02`**: Drain 승격 이후 이전 `RefuseIfBusy` / `Idle` 처리 경로에서 발생하는 Busy / Storage error의 반환 및 event loop 소비·오류 보존 계약
3. **`ADD-03`**: `request_shutdown(RefuseIfBusy)`의 사전 DB 락 검사(`mod.rs:523`)를 반영한 `TEST-02B-1` / `TEST-02B-2` / `TEST-02B-3` 결정론적(zero-sleep) 재현 계약

### 시작 시점 Read-Only Git Preflight 결과

- **Branch (`git branch --show-current`)**: `master`
- **Current HEAD (`git rev-parse HEAD`)**: `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` (예상 HEAD 일치)
- **Staged 변경 (`git diff --cached --name-status`)**: 없음 (0건)
- **Diff 무결성 (`git diff --check`)**: 종료 코드 `0` (공백/충돌 오류 0건; Windows autocrlf 안내 경고만 존재)
- **Tracked Modified 파일 (`git diff --name-status HEAD`)**: 승인된 B-2.1 6개 파일 그대로 보존
  1. `M apps/daemon/src/main.rs`
  2. `M crates/gantry-app/src/daemon/mod.rs`
  3. `M crates/gantry-app/src/daemon/ports.rs`
  4. `M crates/gantry-app/src/service.rs`
  5. `M crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
  6. `M crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`
- **Untracked 문서 (`git status --short --untracked-files=all`)**: `docs/missions/MISSION-05/` 하위 7개 거버넌스 문서만 존재(기존 문서 수정·삭제·이동 없음).

---

## 2. 기존 Candidate B 설계 검토 결과

지시서 §6의 7개 핵심 검증 질문을 현재 `crates/gantry-app/src/daemon/mod.rs` 기준으로 재검증한 결과는 다음과 같다.

| # | 검증 항목 | 검증 결과 및 소스 근거 |
|---|---|---|
| 1 | `admission` mutex 내부에서 `control_tx.send()` 수행의 `std::sync::mpsc::Sender` 호환성 | **적합.** `mpsc::channel()` (`mod.rs:748`)은 unbounded MPSC 채널이며, `Sender::send()`는 non-blocking으로 내부 큐 적재 및 consumer unpark만 수행한다. 외부 콜백이나 `admission` / `last_activity_utc` 락을 획득하지 않는다. |
| 2 | 메인 스레드 전용 receiver(`OwnedDaemonSession`) 구조에서의 교착 가능성 | **교착 없음.** `OwnedDaemonSession` (`!Send + !Sync`, `mod.rs:666-695`)은 `control_rx.recv_timeout()` (`mod.rs:1342, 1435`), `cleanup_canonical()` (`mod.rs:1459-1514`), `Drop` (`mod.rs:1517-1527`) 어느 구간에서도 `admission` 락을 보유한 채 대기하지 않는다. |
| 3 | `send()` 성공 후 mode/state 반영 전 consumer가 이벤트를 먼저 처리할 가능성 | **불가능.** Consumer의 `process_control_event(RefuseIfBusy)` (`mod.rs:1220`) 및 `process_control_event(Drain)` (`mod.rs:1288`)은 진입 직후 `control.lock_admission()`을 최우선으로 획득하므로 producer가 `admission` 락을 해제한 뒤의 일관된 상태만 관찰한다. |
| 4 | `admission` mutex의 consumer 진입 직렬화 여부 | **충족.** `request_shutdown`, `check_idle_shutdown`, `process_control_event`, `try_admit_work` 모두 단일 `SharedControlState.admission` (`mod.rs:197`)으로 직렬화된다. |
| 5 | `SendError` 발생 시 상태 및 `attempt_id` 보존 여부 | **충족.** `admission` 락 내부 순서를 `상태/모드 검증 → checked_add(1) 계산 → control_tx.send() → 성공 시에만 상태·attempt_id 갱신`으로 고정하면 `SendError` 시 0필드 변경이 보장된다. |
| 6 | `RefuseIfBusy` 사전 DB 검사(`mod.rs:523`)를 락 외부에 유지해도 안전한지 여부 | **안전함.** `L523` 사전 검사는 빠른 busy 거절 최적화일 뿐이며, 이후 `L534-580`에서 `admission` 락을 재획득해 in-memory `Ready`/`in_flight_work == 0`/`active_workers == 0`을 원자적으로 재검증하고, 최종 authoritative DB quiescence 검사는 gate가 닫힌 뒤 `process_control_event(RefuseIfBusy)` (`L1260`)에서 `attempt_id` 가드 하에 수행된다. |
| 7 | 기존 Drain timeout 및 `ExternalStopSignal` 병합 계약 유지 여부 | **유지 및 보강.** 활성 Drain 중 중복 요청은 deadline을 연장하지 않으며, `ExternalStopSignal` (`mod.rs:1416-1433`)의 세대 추적은 불변이다. 추가로 `process_control_event(Drain)` (`L1296-1298`)이 선행 접수된 `Some(Drain { existing })` timeout을 보존하도록 수정한다. |

**기존 설계에서 보완이 필요한 3가지 결함을 확인하여 본 Addendum에서 교정함**:
1. 기존 설계 의사코드에 혼재했던 `wrapping_add(1)`을 폐기하고 **`checked_add(1)` 전용 Fail-Closed**로 확정(`ADD-01`).
2. 기존 설계의 `bool` 반환 `rollback_shutdown_if_attempt`를 **4-variant private `RollbackOutcome` enum**으로 교체하고, `check_idle_shutdown()`이 `Err(storage_err)`를 `Ok(None)`으로 삼키던 기존 동작(`mod.rs:1168`)을 **`Err(storage_err)` 보존 + `run_until_stopped_inner` 종단 상태 판정**으로 교정(`ADD-02`).
3. 기존 `TEST-02B` 설명이 `request_shutdown(RefuseIfBusy)`의 `L523` 사전 DB 검사와 충돌할 수 있던 순서를 교정하여 **`TEST-02B-1`, `TEST-02B-2`(Busy / Storage Error 분리), `TEST-02B-3`(Promotion-first / Rollback-first 분리)** 로 재설계(`ADD-03`).

---

## 3. ADD-01 Attempt ID Overflow 설계

### 3.1 `wrapping_add(1)` 폐기 및 `checked_add(1)` Fail-Closed 확정
- `wrapping_add(1)`은 `u64::MAX -> 0` 순환을 허용하여 엄격한 단조 증가 및 ABA 방지 계약을 위반하므로 **전면 금지**한다.
- Private helper `AdmissionState::next_attempt_id(&self) -> AppResult<u64>`를 도입한다:
  ```text
  impl AdmissionState {
      fn next_attempt_id(&self) -> AppResult<u64> {
          self.shutdown_attempt_id
              .checked_add(1)
              .ok_or_else(|| AppError::Conflict {
                  kind: "SHUTDOWN_ATTEMPT_ID_OVERFLOW".to_string(),
                  message: "shutdown attempt counter exhausted at u64::MAX; refusing new attempt fail-closed".to_string(),
              })
      }
  }
  ```
- `AppError::Conflict` (`crates/gantry-app/src/error.rs:26-27`)는 기존 공개 오류 계약 내 변형이므로 공개 API 변경이 없다.

### 3.2 Attempt ID 증가 지점 전수 조사 (총 6개 증가 지점 + 3개 비증가 지점)

| # | 위치 (`crates/gantry-app/src/daemon/mod.rs`) | 전이 유형 | `checked_add(1)` 수행 | 비고 |
|---|---|---|---|---|
| 1 | `request_shutdown(RefuseIfBusy)` (`L565-580`) | `Ready -> Draining(RefuseIfBusy)` | **증가** | `next_id` 계산 → `send` → 상태 반영 |
| 2 | `request_shutdown(Drain)` (`L626-644`) | `Ready -> Draining(Drain)` | **증가** | `next_id` 계산 → `send` → 상태 반영 |
| 3 | `request_shutdown(Drain)` (`L622-625`) | `Draining(RefuseIfBusy) -> Draining(Drain)` 승격 | **증가** | `next_id` 계산 → `send` → 승격 반영 |
| 4 | `check_idle_shutdown()` (`L1138-1150`) | `Ready -> Draining(RefuseIfBusy)` | **증가** | overflow 시 `Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)` 반환, 상태·transport 무변경 |
| 5 | `process_control_event(RefuseIfBusy)` (`L1222-1236`) | 직접 `Ready -> Draining(RefuseIfBusy)` 진입 | **증가** | `Draining + RefuseIfBusy` 재진입(`L1237-1242`)은 **비증가**(기존 ID 캡처) |
| 6 | `process_control_event(Drain)` (`L1290-1298`) | 직접 `Ready -> Draining(Drain)` 또는 `ExternalStopSignal`에 의한 `Draining(RefuseIfBusy) -> Draining(Drain)` 승격 | **증가** | `Draining + Drain { existing }` 재진입은 **비증가**(기존 ID·timeout 캡처) |
| - | `request_shutdown(Drain)` (`Draining + Drain`) | 중복 Drain 병합 | **비증가** | 기존 활성 attempt 공유 |
| - | `request_shutdown(RefuseIfBusy)` (`Draining + RefuseIfBusy`) | 중복 RefuseIfBusy 병합 | **비증가** | 기존 활성 attempt 공유 |
| - | `rollback_shutdown_if_attempt()` | `Draining -> Ready` 롤백 | **비증가** | 아래 3.3 검증 참조 |

### 3.3 Rollback 시 Attempt ID 비증가 적절성 검증
- Attempt `#k`가 `Draining -> Ready`로 롤백할 때 `shutdown_attempt_id`를 `k` 그대로 유지하는 것이 **필수적으로 올바르다**:
  1. 롤백 완료 즉시 `adm.daemon_state = Ready`, `adm.shutdown_in_progress = false`, `adm.active_shutdown_mode = None`이 되므로, 동일 `k`로 중복 롤백을 시도해도 `daemon_state != Draining` 조건으로 거부된다.
  2. 이후 `Ready`에서 어떤 새 Shutdown attempt가 시작되든 `checked_add(1)`이 `k + 1`을 할당하므로 과거 `k`와 신규 `k + 1`이 절대로 충돌하지 않는다.
  3. **`u64::MAX` 경계 안전성**: `u64::MAX - 1 -> u64::MAX`로 시작한 마지막 유효 attempt가 busy/timeout으로 `Ready`로 롤백할 때, 롤백이 증가를 시도하지 않으므로 롤백 자체가 overflow로 실패해 데몬이 `Draining`에 영구 고착되는 결함을 방지한다.

### 3.4 엄격한 실행 순서 및 Rust Panic / 프로세스 종료 경계
모든 `request_shutdown` 신규 진입 및 승격 경로는 단일 `admission` 락 안에서 다음 순서를 엄수한다:
1. `admission` mutex 획득
2. `daemon_state` / `shutdown_in_progress` / `active_shutdown_mode` 검증
3. `let next_id = adm.next_attempt_id()?;` (`checked_add(1)`; overflow 시 즉시 `Err` 반환 — **enqueue 없음, 상태 변경 없음, `RequestAccepted` 미반환**)
4. `self.inner.control_tx.send(event).map_err(|err| AppError::Conflict { kind: "DAEMON_CONTROL_CHANNEL_CLOSED", .. })?;` (`SendError` 시 즉시 `Err` 반환 — **상태 변경 없음, `attempt_id` 변경 없음**)
5. 순수 메모리 대입으로 `adm.daemon_state`, `adm.shutdown_in_progress`, `adm.active_shutdown_mode`, `adm.shutdown_phase`, `adm.shutdown_attempt_id = next_id` 반영
6. `admission` mutex 해제
7. `Ok(ShutdownOutcome::RequestAccepted)` 반환

**원자성 경계에 대한 명시적 한계 기술**:
- 단계 4(`send` 성공)와 단계 5(구조체 필드 5개 대입) 사이에는 실패 가능한 연산, 힙 할당, 오버플로 가능 산술, 사용자 콜백이 **단 하나도 존재하지 않으므로** 정상 Rust 실행 경로에서 panic이 발생할 수 없다.
- 다만 비동기 프로세스 강제 종료(`TerminateProcess` / `SIGKILL` / OOM abort)가 단계 4~5 사이에 발생하면 프로세스 전체가 종료되므로 생존 스레드가 불일치 상태를 관찰하는 상황은 발생하지 않으며, 만일 외부 요인으로 mutex 보유 중 panic이 발생하면 mutex가 poisoned 상태가 된다(`lock_admission()`은 `unwrap_or_else(|p| p.into_inner())`를 사용하므로 단계 4~5 사이 무-panic 보장이 핵심이다). 따라서 본 설계는 OS 프로세스 크래시-트랜잭션이 아닌 **동일 프로세스 내 스레드 간 정상 실행 원자성**을 보장한다.

### 3.5 Overflow 테스트 설계 (`crates/gantry-app/src/daemon/mod.rs` 내부 `#[cfg(test)]`)
- **Production API 추가 없음**: `shutdown_attempt_id`는 private 필드이므로 `crates/gantry-app/src/daemon/mod.rs` 하단의 `#[cfg(test)] mod tests`에서만 테스트용 초기값(`u64::MAX - 1`)을 설정한다.
- **검증 절차**:
  1. `AdmissionState.shutdown_attempt_id = u64::MAX - 1`, `daemon_state = Ready`로 설정.
  2. `request_shutdown(RefuseIfBusy)` 호출 → `Ok(RequestAccepted)`, `shutdown_attempt_id == u64::MAX`, `daemon_state == Draining`, `control_rx`에 `Shutdown(RefuseIfBusy)` 1건 적재 확인.
  3. 이어서 `request_shutdown(Drain { timeout_secs: 30 })` 호출(승격 시도, `u64::MAX.checked_add(1)`) → `Err(AppError::Conflict { kind: "SHUTDOWN_ATTEMPT_ID_OVERFLOW", .. })` 단언.
  4. 상태 불변 단언: `daemon_state == Draining`, `active_shutdown_mode == Some(RefuseIfBusy)`, `shutdown_phase == RequestAccepted`, `shutdown_attempt_id == u64::MAX`, `control_rx`에 추가 `Drain` 이벤트 **0건**(`try_recv()`로 기존 1건만 존재 확인), `RequestAccepted` 미반환.
  5. `rollback_shutdown_if_attempt(u64::MAX, RefuseIfBusy)` 호출 → `RollbackOutcome::RolledBackToReady` 성공(롤백이 overflow로 막히지 않음), `daemon_state == Ready`, `shutdown_attempt_id == u64::MAX`.
  6. `Ready` 상태에서 `request_shutdown(Drain { timeout_secs: 10 })` 및 `check_idle_shutdown()` 호출 → 모두 `Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)` 반환, `daemon_state == Ready`, `active_shutdown_mode == None`, `shutdown_phase == Active`, 채널 추가 이벤트 0건 단언.

---

## 4. ADD-02 Drain 승격 이후 오류 처리 설계

### 4.1 실제 소스 오류 처리 구조 확인
- **`run_until_stopped_inner()` (`mod.rs:1435-1455`)**:
  - `process_control_event(ev)`가 `Ok(Some(final_state))`를 반환하면 즉시 종료(`L1437`).
  - `process_control_event(ev)`가 `Err(_)`를 반환하면 `self.state()`를 재조회하여 **`Stopped | FailedClosed`일 때만 종료**하고, `Ready | Draining`이면 비종단 오류로 취급해 루프를 계속 돌며 즉시 다음 이벤트를 처리한다(`L1439-1444`).
  - `check_idle_shutdown()` (`L1447`)은 현재 `if let Ok(Some(final_state)) = self.check_idle_shutdown()`만 확인한다. `Err(_)` 반환 시에도 종단 상태 확인(`if matches!(self.state(), Stopped | FailedClosed) { return st; }`)을 추가하면 `process_control_event`와 완전히 대칭적인 종단/비종단 처리가 된다.
- **`cleanup_errors` 오염 금지 (`mod.rs:691, 1158, 1182`)**:
  - `self.cleanup_errors`는 `finish_stop_after_quiescence` (`L1182`) 및 `check_idle_shutdown` (`L1158`)에서 `if self.cleanup_errors.is_empty()`로 `StoppedCleanly` vs `FailedClosed`를 가르는 **치명적/정리 오류 전용 벡터**이다.
  - 따라서 승격 이전 `RefuseIfBusy` / `Idle`의 비치명적 `Storage` 오류를 `cleanup_errors`에 추가하면, 이후 정상적으로 완료된 `Drain`이 거짓 `FailedClosed`로 전락하므로 **절대 `cleanup_errors`에 기록하면 안 된다**.
- **`gantry-app` 진단 수단 확인**:
  - `crates/gantry-app/Cargo.toml`에는 `tracing`/`log` 의존성이 없고 `crates/gantry-app/src/` 전역에 `eprintln!`/`stderr` 호출이 0건이다.
  - 따라서 신규 API·신규 프로덕션 필드·`eprintln!` 없이 **함수의 기존 반환값 `AppResult<Option<DaemonState>>`에 원본 `AppError::Storage` (또는 `LOCK_OWNERSHIP_UNCERTAIN`)를 그대로 반환하여 보존**하는 것이 가장 정확하고 최소 침습적인 계약이다.

### 4.2 Private `RollbackOutcome` 도입 (지시서 §4 질문 1~2 해소)
`bool`만 반환하면 `Drain 승격`, `Stopped/FailedClosed 종단 진입`, `기타 attempt 불일치`를 구분할 수 없으므로 private enum을 도입한다:

```text
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RollbackOutcome {
    RolledBackToReady,
    SupersededByDrain { timeout_secs: u64 },
    AlreadyTerminal(DaemonState),
    AttemptMismatch {
        state: DaemonState,
        mode: Option<ShutdownMode>,
        current_attempt_id: u64,
    },
}
```

### 4.3 지시서 §4 핵심 질문 7개에 대한 확정 답변
1. **Rollback `false`만으로 Drain 승격 확정 가능 여부**: **불가능.** `RollbackOutcome`으로 `SupersededByDrain`, `AlreadyTerminal(Stopped | FailedClosed)`, `AttemptMismatch`를 단일 `admission` 락 안에서 정확히 판별한다.
2. **`AlreadyTerminal` vs `AttemptMismatch` 구분**: `admission` 락 안에서 `match adm.daemon_state`를 먼저 분기하여 `Stopped | FailedClosed`이면 `AlreadyTerminal(st)`, `Draining` + `Some(Drain { timeout_secs })`이면 `SupersededByDrain { timeout_secs }`, 그 외 불일치는 `AttemptMismatch`를 반환한다.
3. **승격된 Drain event 대기 중 이전 `RefuseIfBusy` 오류의 소비 완료 처리**: `process_control_event(RefuseIfBusy)`는 이전 `Shutdown(RefuseIfBusy)` 이벤트를 소비 완료하고 `Err(...)`를 반환하며(롤백 없음, `Draining + Drain` 유지), `run_until_stopped_inner()` (`L1439-1444`)가 `self.state() == Draining`(비종단)을 확인하고 즉시 다음 반복에서 채널의 `Shutdown(Drain)`을 꺼내 처리한다.
4. **`run_until_stopped_inner()`의 terminal vs non-terminal 기준**:
   - **Terminal**: `Ok(Some(Stopped | FailedClosed))`, `Err(_)`이면서 `self.state() == Stopped | FailedClosed`인 경우(예: `CANONICAL_CLEANUP_FAILED`), 또는 `RecvTimeoutError::Disconnected`.
   - **Non-terminal**: `Ok(None)`, 또는 `Err(_)`이면서 `self.state() == Ready | Draining`인 경우(예: `ENGINE_BUSY_ACTIVE_WORK`, `ENGINE_DRAINING`, `ABORT_SHUTDOWN_UNCERTAIN`, `SHUTDOWN_ATTEMPT_ID_OVERFLOW`, 일시적 `AppError::Storage`).
5. **이전 Storage error 보존 경로**: `process_control_event(RefuseIfBusy)`와 `check_idle_shutdown()` 모두 `check_quiescent()`가 `Err(storage_err)`를 반환하면 롤백 결과와 무관하게 **원본 `Err(storage_err)`를 치환 없이 그대로 반환**한다(직접 호출자·테스트가 원본 오류를 100% 관찰 가능; `run_until_stopped_inner`는 `self.state()`가 비종단이면 루프를 유지해 승격된 Drain을 실행).
6. **신규 API / 프로덕션 상태 필드 필요 여부**: **불필요.** 기존 `AppResult<Option<DaemonState>>` 반환 계약으로 완전 보존된다.
7. **최소 기존 결과 구조 활용**: `process_control_event` / `check_idle_shutdown`의 `Err(storage_err)` 반환을 그대로 유지하며 `cleanup_errors`는 오염시키지 않는다.

### 4.4 상황별 반환 및 Event Loop 동작 확정표

| 상황 | `process_control_event(RefuseIfBusy)` 반환값 | `check_idle_shutdown()` 반환값 | Event Loop 다음 동작 | Drain Event 소비 여부 | 원래 오류 보존 여부 | `DaemonState` | `ShutdownPhase` | Cleanup 실행 여부 |
|---|---|---|---|---|---|---|---|---|
| **Rollback 성공 + Busy** | `Err(ENGINE_BUSY_ACTIVE_WORK)` | `Ok(None)` (`resume_ready()` 호출) | 비종단 → 루프 지속 | 해당 없음 (Drain 없음) | Busy 사유 보존 | `Ready` | `Active` | 미실행 |
| **Rollback 성공 + Storage error** | `Err(storage_err)` (원본 그대로) | `Err(storage_err)` (`resume_ready()` 호출) | 비종단 → 루프 지속 | 해당 없음 (Drain 없음) | **원본 `storage_err` 보존** | `Ready` | `Active` | 미실행 |
| **Rollback 실패(`SupersededByDrain`) + Busy** | `Err(ENGINE_DRAINING)` (메시지에 busy 사유 포함) | `Ok(None)` (`resume_ready()` 미호출) | 비종단 → 즉시 다음 반복 | **즉시 소비 및 실행** | Busy 사유 + 승격 사실 보존 | `Draining` | `RequestAccepted` | Drain 완료 시 실행 |
| **Rollback 실패(`SupersededByDrain`) + Storage error** | **`Err(storage_err)`** (원본 그대로) | **`Err(storage_err)`** (`resume_ready()` 미호출) | 비종단(`Draining`) → 즉시 다음 반복 | **즉시 소비 및 실행** | **원본 `storage_err` 보존** (무음 치환 금지) | `Draining` | `RequestAccepted` | Drain 완료 시 실행 |
| **Rollback 실패(`AlreadyTerminal(Stopped)`)** | Busy: `Ok(Some(Stopped))` / Storage err: `Err(storage_err)` | Busy: `Ok(Some(Stopped))` / Storage err: `Err(storage_err)` | `self.state() == Stopped` → 루프 종료 (`Stopped`) | 불필요 (이미 종료됨) | Storage err 시 보존 | `Stopped` | `StoppedCleanly` | 이미 1회 실행됨 (`cleanup_executed=true`) |
| **Rollback 실패(`AlreadyTerminal(FailedClosed)`)** | Busy: `Ok(Some(FailedClosed))` / Storage err: `Err(storage_err)` | Busy: `Ok(Some(FailedClosed))` / Storage err: `Err(storage_err)` | `self.state() == FailedClosed` → 루프 종료 (`FailedClosed`) | 미소비 (Fail-Closed 우선) | Storage err 시 보존 | `FailedClosed` | `FailedClosed` | 이미 Fail-Closed 정리됨 |
| **FatalStorageFencing / HeartbeatLost** (Drain 승격 유무 무관) | `Ok(Some(FailedClosed))` (`handle_fatal_control_event`) | 메인 루프가 즉시 `HeartbeatLost` / `FatalStorageFencing` 소비 (Drain 루프 `L1318, L1346`에서도 즉시 중단) | 즉시 루프 종료 (`FailedClosed`) | Drain 중단 / 미실행 | `cleanup_errors`에 치명 사유 기록 | `FailedClosed` | `FailedClosed` | DB release 생략(`LostOrUncertain`), OS guard 해제 |

---

## 5. ADD-03 TEST-02B 재현 순서 보완

### 5.1 기존 `MockStorage`와의 양립성 및 최소 Fixture 확장
현재 `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs:173-191, 451-453`의 `MockStorage::list_execution_locks`는 `self.locks`를 단순 반환한다. 프로덕션 코드에 테스트 훅을 전혀 추가하지 않고 다음 **단 1개 테스트 전용 필드**만 `MockStorage`에 추가한다:

```text
type ListLocksHook = Box<dyn FnOnce(&MockStorage) -> Option<AppResult<Vec<ExecutionLockInfo>>> + Send>;

// MockStorage 필드에 추가:
list_locks_hooks: Mutex<VecDeque<ListLocksHook>>
```

- `list_execution_locks()` 진입 시 `list_locks_hooks.lock().unwrap().pop_front()`로 훅을 꺼낸 뒤 **락을 해제하고** 훅을 실행한다.
- 훅이 `Some(res)`를 반환하면 그 결과를 그대로 반환하고(Busy 락 목록 또는 `Err(AppError::Storage)` 주입), `None`을 반환하면 실시간 `self.locks` 스냅샷을 반환한다.
- 기존 테스트들은 `list_locks_hooks`가 비어 있으므로 동작 변화 0%.

### 5.2 실제 호출 순서 분석 (`request_shutdown(RefuseIfBusy)` 사전 DB 검사 반영)
1. **Call #1**: `control.request_shutdown(ShutdownMode::RefuseIfBusy)` 내부 `mod.rs:523` (`self.check_quiescent_db_locks()`) → **반드시 Quiescent를 반환해야** `RefuseIfBusy`가 `Draining`에 진입하고 `Shutdown(RefuseIfBusy)`를 큐에 넣는다.
2. **Call #2 (조건부)**:
   - `Shutdown(RefuseIfBusy)`가 소비되기 **전에** Drain이 승격된 경우(`TEST-02B-1`): `process_control_event(RefuseIfBusy)`는 `L1243`에서 즉시 `Err(ENGINE_DRAINING)`을 반환하므로 `list_execution_locks()`를 호출하지 않는다! 따라서 Call #2는 곧바로 `process_control_event(Drain)`의 첫 번째 quiescence 검사가 된다.
   - `Shutdown(RefuseIfBusy)`가 소비되어 `L1260` `check_quiescent()`에 **진입한 뒤** Drain이 승격된 경우(`TEST-02B-2`): Call #2는 `process_control_event(RefuseIfBusy)`의 `L1260` 검사이고, Call #3이 `process_control_event(Drain)`의 첫 번째 quiescence 검사가 된다.

### 5.3 세분화된 3개 결정론적 테스트 시나리오 (`thread::sleep` 0회)

#### `TEST-02B-1` — RefuseIfBusy 사전 검사 통과 → Queue 대기 중 Drain 승격 (Busy / Storage Error 서브케이스 분리)
- **목적**: `Shutdown(RefuseIfBusy)`가 큐에 적재된 뒤 메인 루프가 소비하기 전 Drain으로 승격되었을 때, 선행 `Shutdown(RefuseIfBusy)`가 롤백 없이 `ENGINE_DRAINING`으로 건너뛰어지고 직후 `Shutdown(Drain)`이 정상 실행됨을 검증.
- **절차**:
  1. `MockStorage` Call #1 = Quiescent (`locks` 비어 있음).
  2. `control.request_shutdown(RefuseIfBusy)` → `Ok(RequestAccepted)` 단언 (`Draining + RefuseIfBusy`, 큐 = `[Shutdown(RefuseIfBusy)]`).
  3. 아직 메인 루프가 이벤트를 꺼내기 전, `control.request_shutdown(Drain { timeout_secs: 30 })` 호출 → `Ok(RequestAccepted)` 단언 (`Draining + Drain`, 큐 = `[Shutdown(RefuseIfBusy), Shutdown(Drain { 30 })]`).
  4. **서브케이스 A (Drain 시점 활성 Busy 락 존재)**: 활성 non-singleton 락 삽입 + Call #2 훅에 `drain_entered_barrier(2)` 장착 → 메인 스레드 `run_until_stopped(None)` 실행 → `RefuseIfBusy`는 `L1243`에서 DB 호출 없이 스킵되고 `Drain`이 Call #2에서 `drain_entered_barrier` 도달 → 보조 스레드가 활성 락 제거 → 다음 Drain 폴링에서 Quiescent → `DaemonState::Stopped`, `StoppedCleanly`, `cleanup_errors().is_empty()`, `resume_ready == 0` 단언.
  5. **서브케이스 B (Drain 시점 일시 Storage Error 발생)**: Call #2 훅에 `Err(AppError::Storage)` 주입 → `RefuseIfBusy`는 `L1243`에서 스킵되고 `Drain`이 Call #2에서 Storage error를 만나 OQ-M05-02에 따라 `ABORT_SHUTDOWN_UNCERTAIN` → `Ready` 복귀(`resume_ready == 1`) 후, 재차 `Drain` 요청 시 정상 `Stopped` 확인.

#### `TEST-02B-2` — RefuseIfBusy 처리 중(`check_quiescent` barrier) Drain 승격 (Busy / Storage Error 서브케이스 분리)
- **목적**: `process_control_event(RefuseIfBusy)`가 `L1260`에서 DB 검사를 수행하는 도중 다른 스레드가 Drain으로 승격시키고, 이어서 `RefuseIfBusy` 검사가 Busy 또는 Storage Error로 실패할 때 stale rollback이 거부되고 승격된 Drain이 실행됨을 검증.
- **절차 (Busy 서브케이스 & Storage Error 서브케이스 각각 독립 실행)**:
  1. Call #1 훅(`L523` 사전 검사): `None` (Quiescent 반환).
  2. Call #2 훅(`L1260` `RefuseIfBusy` 처리 중 검사): `enter_barrier(2).wait()` → `proceed_barrier(2).wait()` →
     - **Busy 서브케이스**: 활성 non-singleton 락을 `MockStorage.locks`에 삽입하고 `None` 반환 (Busy!).
     - **Storage Error 서브케이스**: `Some(Err(AppError::Storage { operation: "list_execution_locks", message: "simulated db error" }))` 반환.
  3. Call #3 훅(`process_control_event(Drain)` 첫 검사): `drain_entered_barrier(2).wait()` → `drain_release_barrier(2).wait()` → `None` (보조 스레드가 락 제거 후 Quiescent).
  4. `control.request_shutdown(RefuseIfBusy)` → `Ok(RequestAccepted)` (Call #1 소비, 큐 = `[Shutdown(RefuseIfBusy)]`).
  5. 메인 스레드 `sess.run_until_stopped(None)` 시작 → `RefuseIfBusy`가 Call #2의 `enter_barrier` 도달.
  6. 보조 스레드가 `enter_barrier` 통과 → `control.state() == Draining` 단언 → `control.request_shutdown(Drain { timeout_secs: 30 })` 호출 → `Ok(RequestAccepted)` 단언 → `proceed_barrier` 해제.
  7. `RefuseIfBusy`가 Busy 또는 Storage Error 수신 → `rollback_shutdown_if_attempt`가 `SupersededByDrain` 반환(롤백 거부, `Draining` 유지) → 메인 루프가 즉시 `Shutdown(Drain)` 소비 → Call #3 `drain_entered_barrier` 도달!
  8. 보조 스레드가 `drain_entered_barrier` 통과 → (Busy 서브케이스에서 락 제거) → `drain_release_barrier` 해제.
  9. **단언**: `run_until_stopped` == `DaemonState::Stopped`, `last_shutdown_outcome() == Some(StoppedCleanly)`, `cleanup_errors().is_empty()`, `"resume_ready"` 0회.
- **추가 직접 호출 단언 (Storage Error 원본 보존 검증)**:
  - Storage Error 서브케이스에서 메인 스레드가 `sess.process_control_event(DaemonControlEvent::Shutdown(ShutdownMode::RefuseIfBusy))`를 직접 호출(보조 스레드가 Call #2 barrier 중 `request_shutdown(Drain)` 호출) → 반환값이 **`Err(AppError::Storage { .. })`**(원본 보존, 무음 치환 없음)이고 `sess.state() == DaemonState::Draining`임을 직접 단언한 뒤, 이어서 `sess.run_until_stopped(None)` 호출로 큐에 대기 중이던 `Shutdown(Drain)`이 소비되어 `DaemonState::Stopped` + `StoppedCleanly`에 도달함을 검증한다.

#### `TEST-02B-3` — Drain 승격 직전 vs 직후 Rollback 경합 (Mutex 획득 순서 결정론적 제어)
- **순서 1 — Promotion 먼저 획득 (`Promotion -> Rollback`)**:
  - `TEST-02B-2`의 `enter_barrier` / `proceed_barrier` 구조로 `request_shutdown(Drain)`이 `proceed_barrier` 해제 전에 완료되므로 Promotion이 Rollback보다 선행함이 수학적으로 보장된다.
  - 단언: 이전 `RefuseIfBusy` 롤백이 아무 상태도 변경하지 않고(`Draining` 유지), 승격된 `Drain`이 실행되어 `Stopped` / `StoppedCleanly` 완료.
- **순서 2 — Rollback 먼저 획득 (`Rollback -> Ready -> 신규 Drain attempt`)**:
  - **RefuseIfBusy 경로**: Call #1(직접 `process_control_event(RefuseIfBusy)` 호출)에 Busy 반환 → `process_control_event`가 동기적으로 `Err(ENGINE_BUSY_ACTIVE_WORK)`를 반환하며 `Ready`로 롤백 완료(`attempt_id = 1`) → 직후 `control.state() == DaemonState::Ready` 단언 → `control.request_shutdown(Drain { timeout_secs: 30 })` 호출하여 `Ready`에서 신규 `Drain` attempt(`attempt_id = 2`)로 진입 → `sess.run_until_stopped(None)` 실행 후 `DaemonState::Stopped` + `StoppedCleanly` 단언.
  - **Idle 경로 (라이브 루프)**: `RecordingTransport::resume_ready()`에 테스트 전용 1회성 `mpsc::Sender<()>` 알림 장착 → `check_idle_shutdown()`이 Busy로 `Ready` 롤백 후 `resume_ready()`가 알림 전송 → 보조 스레드가 알림 수신 직후 `control.state() == DaemonState::Ready` 단언 및 `control.request_shutdown(Drain { 30 })` 호출 → 라이브 `run_until_stopped(None)`이 신규 `Drain` attempt를 실행해 `Stopped` + `StoppedCleanly` 완료.

---

## 6. RefuseIfBusy / Drain Event Queue 처리 계약

| 채널 큐 상태 (`control_rx` FIFO) | `AdmissionState` | Consumer 동작 및 최종 결과 |
|---|---|---|
| `[Shutdown(RefuseIfBusy)]` | `Draining + RefuseIfBusy (id=k)` | `RefuseIfBusy` 처리. Quiescent면 `Stopped`; Busy/Error면 `rollback(k)` 성공 → `Ready`. |
| `[Shutdown(RefuseIfBusy), Shutdown(Drain { T })]` | `Draining + Drain { T } (id=k+1)` | 1) `RefuseIfBusy` 소비 시 `L1243`에서 DB 호출·롤백 없이 `Err(ENGINE_DRAINING)` 반환(비종단). 2) 다음 반복에서 `Shutdown(Drain { T })` 소비 및 실행. |
| `[Shutdown(Drain { T })]` (`RefuseIfBusy` 처리 중 승격됨) | `Draining + Drain { T } (id=k+1)` | 진행 중 `RefuseIfBusy`가 Quiescent면 즉시 `Stopped`(Drain 동시 충족); Busy/Error면 `rollback(k) -> SupersededByDrain`으로 롤백 거부 후, 다음 반복에서 `Shutdown(Drain { T })` 즉시 소비 및 실행. |
| `[Shutdown(Drain { T1 }), HeartbeatLost]` 또는 역순 | `Draining + Drain { T1 }` | `HeartbeatLost`가 앞이면 즉시 `FailedClosed`; `Drain`이 앞이면 Drain 루프 상단 `try_recv()` (`L1316-1325`)가 즉시 `HeartbeatLost`를 포착해 `FailedClosed`(DB release 생략, OS guard 해제). |
| `[Shutdown(Drain { T1 })]` + `ExternalStopSignal` 동시 발생 | `Draining + Drain { T1 }` | `ExternalStopSignal`이 `process_control_event(Drain { 30 })` 호출 시 `Some(Drain { T1 })`의 `T1`을 보존하며 Drain 실행; 이후 채널의 중복 `Shutdown(Drain { T1 })`은 Drain 루프 `L1322/L1351`에서 무해하게 병합. |

---

## 7. 함수별 수정 제안

*(구현 코드가 아닌 설계 확정 명세이며, 모든 변경은 `crates/gantry-app/src/daemon/mod.rs` 내부에 한정된다.)*

1. **`AdmissionState` (`mod.rs:183-190`)**:
   - Private 필드 `shutdown_attempt_id: u64` 추가(부팅 시 `0` 초기화, `mod.rs:879-886`).
   - Private helper `next_attempt_id(&self) -> AppResult<u64>` (`checked_add(1)` → `Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)`).
2. **Private `RollbackOutcome` 및 `DaemonControlRef::rollback_shutdown_if_attempt(&self, expected_attempt_id: u64, expected_mode: ShutdownMode) -> RollbackOutcome`**:
   - 단일 `admission` 락에서 `Stopped | FailedClosed => AlreadyTerminal(st)`, `Draining` + 4중 조건 일치 시 `Ready` 복귀 + `RolledBackToReady`, `Draining` + `Some(Drain { timeout_secs })` 시 `SupersededByDrain { timeout_secs }`, 그 외 `AttemptMismatch` 반환.
3. **`DaemonControlRef::request_shutdown(ShutdownMode::RefuseIfBusy)` (`mod.rs:475-591`)**:
   - `L565-589` `Ready` 분기: `admission` 락 내부에서 `let next_id = adm.next_attempt_id()?;` → `self.inner.control_tx.send(Shutdown(RefuseIfBusy))` → 성공 시에만 `Draining + Some(RefuseIfBusy)` + `adm.shutdown_attempt_id = next_id` 반영.
4. **`DaemonControlRef::request_shutdown(ShutdownMode::Drain { timeout_secs })` (`mod.rs:592-645`)**:
   - `Draining` 분기: `shutdown_in_progress && Some(Drain { .. })` → 병합(`Ok(RequestAccepted)`, enqueue·증가 없음); `shutdown_in_progress && Some(RefuseIfBusy)` → `next_id = adm.next_attempt_id()?` → `control_tx.send(Shutdown(Drain { timeout_secs }))?` → 승격 + `shutdown_attempt_id = next_id` → `Ok(RequestAccepted)`; 그 외(`None` 또는 `!shutdown_in_progress`) → `Err(ILLEGAL_DAEMON_STATE_TRANSITION)`.
   - `Ready` 분기: `next_id = adm.next_attempt_id()?` → `control_tx.send(Shutdown(Drain { timeout_secs }))?` → 상태 반영 + `shutdown_attempt_id = next_id` → `Ok(RequestAccepted)`.
5. **`OwnedDaemonSession::check_idle_shutdown()` (`mod.rs:1112-1174`)**:
   - `L1138-1150`: `let next_id = adm.next_attempt_id()?;` → `Draining + RefuseIfBusy` + `adm.shutdown_attempt_id = next_id`.
   - `L1168-1172` 분리:
     - `Ok(Err(_))` (Busy): `match control.rollback_shutdown_if_attempt(attempt_id, RefuseIfBusy)` → `RolledBackToReady`면 `resume_ready(); Ok(None)`, `AlreadyTerminal(st)`면 `Ok(Some(st))`, `SupersededByDrain | AttemptMismatch`면 `Ok(None)` (`resume_ready` 미호출).
     - `Err(err)` (Storage error): `if matches!(control.rollback_shutdown_if_attempt(attempt_id, RefuseIfBusy), RollbackOutcome::RolledBackToReady) { self.transport.resume_ready(); }` 후 **`Err(err)` 그대로 반환**.
6. **`OwnedDaemonSession::process_control_event(RefuseIfBusy)` (`mod.rs:1217-1276`)**:
   - `Ready` 진입 시 `next_id = adm.next_attempt_id()?` + 반영; `Draining + RefuseIfBusy` 진입 시 기존 `attempt_id` 캡처; 그 외 `Draining`은 `Err(ENGINE_DRAINING)`.
   - `Ok(Err(reason))`: `match control.rollback_shutdown_if_attempt(attempt_id, RefuseIfBusy)` → `RolledBackToReady => Err(ENGINE_BUSY_ACTIVE_WORK)`, `AlreadyTerminal(st) => Ok(Some(st))`, `SupersededByDrain { .. } | AttemptMismatch { .. } => Err(ENGINE_DRAINING)` (busy 사유 포함).
   - `Err(err)`: `let _ = control.rollback_shutdown_if_attempt(attempt_id, RefuseIfBusy); Err(err)` (원본 Storage error 무변경 보존).
7. **`OwnedDaemonSession::process_control_event(Drain { timeout_secs })` (`mod.rs:1277-1375`)**:
   - `Ready`: `next_id = adm.next_attempt_id()?`, `effective_timeout_secs = timeout_secs`.
   - `Draining`: `Some(Drain { timeout_secs: existing })` → 기존 `attempt_id`와 `existing` 보존; `Some(RefuseIfBusy)` → `next_id = adm.next_attempt_id()?`로 승격; `None` / `!shutdown_in_progress` → `Err(ILLEGAL_DAEMON_STATE_TRANSITION)`.
   - 타임아웃 / quiescence 오류 시 `if matches!(control.rollback_shutdown_if_attempt(attempt_id, Drain { timeout_secs: effective_timeout_secs }), RollbackOutcome::RolledBackToReady) { self.transport.resume_ready(); }`.
8. **`OwnedDaemonSession::run_until_stopped_inner()` (`mod.rs:1446-1450`)**:
   - `Err(RecvTimeoutError::Timeout)` 분기를 `match self.check_idle_shutdown()`으로 확장하여 `Ok(Some(st)) => return st`, `Ok(None) => {}`, `Err(_) => { let st = self.state(); if matches!(st, DaemonState::Stopped | DaemonState::FailedClosed) { return st; } }`로 통일한다.

---

## 8. TEST-01~TEST-05 보완 결과

| 테스트 ID | 위치 | 보완 내용 (`thread::sleep` 0회) |
|---|---|---|
| **TEST-01** | `daemon_lifecycle_and_shutdown.rs` | `check_idle_shutdown()` Call #1 barrier 중 `request_shutdown(Drain)` 승격 — **Busy 서브케이스** + **Storage Error 서브케이스** 모두 검증 (오류 시에도 Drain 유지·실행, `resume_ready == 0`). |
| **TEST-02B-1** | `daemon_lifecycle_and_shutdown.rs` | `RefuseIfBusy` Call #1 사전 검사 Quiescent 통과 → 큐 적재 후 소비 전 `Drain` 승격 → `RefuseIfBusy` DB 호출 없이 스킵 → `Drain` 정상 실행 (Busy / Storage Error 서브케이스 분리). |
| **TEST-02B-2** | `daemon_lifecycle_and_shutdown.rs` | Call #1 Quiescent → Call #2 (`RefuseIfBusy` 처리 중 barrier)에서 `Drain` 승격 → Call #2 Busy / Storage Error 종료 → stale rollback 거부 → Call #3 `Drain` 실행 + **직접 `process_control_event` 호출로 원본 `AppError::Storage` 보존 단언**. |
| **TEST-02B-3** | `daemon_lifecycle_and_shutdown.rs` | (1) Promotion-first (`enter_barrier`/`proceed_barrier`) vs (2) Rollback-first (직접 `RefuseIfBusy` 롤백 완료 후 신규 Drain + Idle `resume_ready` 알림 후 신규 Drain) 결정론적 검증. |
| **TEST-03** | `daemon_lifecycle_and_shutdown.rs` | 활성 Drain 중 중복 `Drain { 60 }` 병합 및 `ExternalStopSignal` 경합 시 기존 `Drain { 10 }` deadline 보존 + `transport.cleanups == 1`. |
| **TEST-04** | `daemon_lifecycle_and_shutdown.rs` | `drop(sess)`로 `control_rx` 폐쇄 후 `request_shutdown(Drain)` / `request_shutdown(RefuseIfBusy)` 호출 → `Err(DAEMON_CONTROL_CHANNEL_CLOSED)` 및 `control.state() == Ready` (phantom `Draining` 0건). |
| **TEST-05 + ADD-01 Overflow** | `crates/gantry-app/src/daemon/mod.rs` (`#[cfg(test)]`) | (1) `rollback_shutdown_if_attempt` 4개 `RollbackOutcome` 변형(ABA 포함) 화이트박스 검증, (2) `u64::MAX - 1 -> u64::MAX` 허용 → 다음 시도 `SHUTDOWN_ATTEMPT_ID_OVERFLOW` Fail-Closed(상태·모드·페이즈·큐 무변경, `RequestAccepted` 미반환) → `u64::MAX` 롤백 성공 → `Ready`에서 재시도 overflow 검증. |

---

## 9. 정확한 구현 파일 범위

확정 구현 후보 파일은 **정확히 2개**이며 추가 파일 및 공개 API 변경은 불필요하다.

1. `crates/gantry-app/src/daemon/mod.rs`
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

- `AUD-02`, `AUD-03`, `AUD-04`(잔여 `connected_clients` 항목)는 이번 AUD-01 수정 범위에 자동 포함하지 않는다.

---

## 10. 기존 설계에서 수정된 결정사항

| 항목 | 기존 Design Review (`MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW.md`) | 본 Addendum 확정 결정 |
|---|---|---|
| **Attempt ID 증가 연산** | `checked_add(1)` / `wrapping_add(1)` 혼기 | **`checked_add(1)` 전용 + `SHUTDOWN_ATTEMPT_ID_OVERFLOW` Fail-Closed** (`wrapping_add` 전면 금지) |
| **Rollback 반환 타입** | `rollback_shutdown_if_attempt(...) -> bool` | **Private `RollbackOutcome` 4-variant enum** (`RolledBackToReady`, `SupersededByDrain`, `AlreadyTerminal`, `AttemptMismatch`) |
| **Idle Storage error 처리** | `Ok(Err(_)) \| Err(_)` 묶음 → `Ok(None)` 반환 | **`Err(storage_err)` 분리 반환**으로 원본 오류 보존 + `run_until_stopped_inner`의 `check_idle_shutdown` 결과에서 종단 상태 확인 추가 |
| **`RefuseIfBusy` Storage error + 승격** | `rollback` 무시 후 `Err(err)` 반환 (종단 판정 미상세) | `RollbackOutcome`으로 `AlreadyTerminal` / `SupersededByDrain` 명시 구분, **`Err(storage_err)` 원형 보존** 및 `cleanup_errors` 무오염 원칙 확정 |
| **`TEST-02B` 시나리오 구조** | 2A / 2B 단순 2분할 (`L523` 사전 검사 순서 미반영) | `L523` Call #1 Quiescent 선행 조건을 반영해 **`TEST-02B-1`, `TEST-02B-2`(Busy / Storage Error + 직접 오류 보존), `TEST-02B-3`(양방향 락 순서)** 로 재구성 |

---

## 11. 잔여 위험

1. **`OwnedDaemonSession::drop()` 시 `control.state()` 미전환**: `drop(sess)` 후 `control.state()`가 `Ready`로 남는 기존 동작은 유지되나, send-before-mutate로 인해 `request_shutdown`이 `DAEMON_CONTROL_CHANNEL_CLOSED`로 안전하게 Fail-Closed 처리되므로 phantom `Draining` 위험은 해소된다.
2. **`check_idle_shutdown()`의 `connected_clients()` 락 내 재검증 (`AUD-04` 잔여)**: B-2.1에서는 클라이언트 0명으로 영향 없으나, B-2.2/B-2.3 Named Pipe 리스너 연결 전 별도 보강이 권장된다.
3. **비정상 프로세스 강제 종료**: 프로세스 자체의 비동기 강제 종료 시점 원자성은 OS/DB crash recovery(Phase B-1 singleton/fencing) 계층이 담당하며, 본 설계는 동일 프로세스 내 스레드 간 정상 실행 원자성을 보장한다.

---

## 12. 최종 판정

### 최종 판정: **`READY_FOR_IMPLEMENTATION`**

- **판정 근거**:
  - `ADD-01`(엄격한 `checked_add(1)` 단조 증가 및 `u64::MAX` Fail-Closed), `ADD-02`(`RollbackOutcome` 4분기 + 원본 Storage error 무손실 보존 + `cleanup_errors` 무오염 + `run_until_stopped_inner` 종단 판정), `ADD-03`(`L523` 사전 검사 반영 `TEST-02B-1/2/3` zero-sleep 결정론적 계약) 세 항목을 모두 실제 소스 코드와 일치하게 확정하였다.
  - 수정 범위는 공개 API 변경 없이 정확히 2개 파일(`crates/gantry-app/src/daemon/mod.rs`, `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`)로 한정된다.
- **중요 고지**: `READY_FOR_IMPLEMENTATION`은 **설계 완료 판정**일 뿐 구현 승인을 의미하지 않는다. 본 단계에서는 코드·테스트 수정, Cargo 실행, Git 쓰기를 수행하지 않았으며, 별도의 구현 작업 지시 및 승인 전까지 구현을 시작하지 않는다.
