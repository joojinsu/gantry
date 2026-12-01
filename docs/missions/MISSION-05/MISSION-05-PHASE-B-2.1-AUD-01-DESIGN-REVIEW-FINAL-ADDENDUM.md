# Mission 05 — Phase B-2.1 AUD-01 Final Design Review Addendum Report

- **작업 대상**: Mission 05 — Phase B-2.1 `AUD-01` Candidate B 최종 설계 보완 (`ADD-FINAL-01`, `ADD-FINAL-02`, `ADD-FINAL-03`)
- **기준 지시서**: `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-FINAL-ADDENDUM-WORK-ORDER.md`
- **선행 참조 문서**:
  - `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`
  - `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW.md`
  - `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-ADDENDUM.md`
- **작업 모드**: STRICT READ-ONLY / DESIGN ONLY (소스·테스트·타 문서 무수정, Cargo 미실행, Git 쓰기 미수행)
- **저장소 / 브랜치 / 기준 HEAD**: `C:\projects_ai\gantry` / `master` / `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- **최종 판정**: **`READY_WITH_CONDITIONS`** *(설계 완료 판정이며 구현 승인을 의미하지 않음; §12·§14의 범위/API 승인 조건 충족 후 구현 가능)*

---

## 1. 감사 개요 및 Git Preflight

본 최종 Addendum은 기존 Candidate B 설계 및 1차 Addendum에서 남아 있던 3개의 핵심 운영·동시성·테스트 경계 문제를 실제 Working Tree(`git diff HEAD`), 워크스페이스 의존성(`Cargo.toml`), Daemon Composition Root(`apps/daemon/src/main.rs`), 및 `crates/gantry-app/src/daemon/mod.rs`의 실제 심볼 가시성(visibility)에 근거하여 완결한다.

1. **`ADD-FINAL-01` (Runtime Storage Error Preservation)**: `run_until_stopped_inner()`에서 비종단 Storage 오류가 버려지지 않고 운영 환경까지 관찰 가능하도록 하는 유계 진단 보존 정책 확정
2. **`ADD-FINAL-02` (ExternalStopSignal at Attempt ID Exhaustion)**: `shutdown_attempt_id == u64::MAX` 고갈 및 `ExternalStopSignal` generation `u64::MAX` 도달 시 명시적 API와 OS Console Signal을 분리 처리하는 무손실·무루프·Fail-Closed 정책 확정
3. **`ADD-FINAL-03` (Private Method Test Boundary)**: 실제 Rust visibility 전수 점검에 기반한 Unit Test(`mod.rs` `#[cfg(test)]`) vs Integration Test(`daemon_lifecycle_and_shutdown.rs`) 경계 확정

### 시작 시점 Read-Only Git Preflight 결과

- **Branch (`git branch --show-current`)**: `master`
- **Current HEAD (`git rev-parse HEAD`)**: `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` (예상 HEAD 일치)
- **Staged 변경 (`git diff --cached --name-status`)**: 없음 (0건)
- **Diff 무결성 (`git diff --check`)**: 종료 코드 `0` (공백·충돌 마커 오류 0건; Windows LF/CRLF 안내 경고만 출력)
- **Tracked Modified 파일 (`git diff --name-status HEAD`)**: 승인된 B-2.1 정확히 6개 파일 무변경 보존
  1. `M apps/daemon/src/main.rs`
  2. `M crates/gantry-app/src/daemon/mod.rs`
  3. `M crates/gantry-app/src/daemon/ports.rs`
  4. `M crates/gantry-app/src/service.rs`
  5. `M crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
  6. `M crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`
- **Untracked 문서 (`git status --short --untracked-files=all`)**: `docs/missions/MISSION-05/` 하위 9개 거버넌스 문서만 존재.

---

## 2. 기존 Candidate B 재검토

기존 Candidate B의 6개 핵심 축(Private `shutdown_attempt_id`, `checked_add(1)`, Mode Promotion, In-Lock Send-Before-Mutate, Attempt-Guarded Rollback, Private `RollbackOutcome`)을 세 최종 보완 항목과 함께 재검증한 결과:

- **유지 가능성**: **안전하게 유지 가능(Retained with Final Refinements).**
- **재확인된 핵심 불변식 (`INV-01`~`INV-07`)**:
  - `admission` 락 내 `checked_add(1)` → unbounded `mpsc::Sender::send()` → 성공 시에만 상태/ID 갱신 순서는 deadlock 없이 phantom `Draining` 및 요청 유실을 차단한다.
  - Private `RollbackOutcome` 4분기는 승격·종단·불일치를 정확히 식별한다.
- **최종 보완으로 해소된 3개 잔여 틈새**:
  1. `run_until_stopped_inner()` (`mod.rs:1439, 1447`)가 비종단 `Err(storage_err)`를 소비하며 버리던 문제를 **유계·중복제거 `RuntimeDiagnostic` 링버퍼 + Composition Root `stderr` JSON 출력**으로 해소.
  2. `ExternalStopSignal`의 `fetch_add(1)` wrapping (`mod.rs:150`) 및 `shutdown_attempt_id == u64::MAX` 시 OS 신호 처리 공백을 **Saturating CAS + `overflow_pending` Latch + OS Signal Terminal Fail-Closed**로 해소.
  3. Integration Test에서 `process_control_event()`를 직접 호출해 실제 event loop를 우회하려던 설계를 제거하고, Unit Test(`mod.rs` `#[cfg(test)]`)와 Integration Test(`daemon_lifecycle_and_shutdown.rs`)로 엄격히 분리.

---

## 3. ADD-FINAL-01 Runtime Storage Error Preservation 결과

### 3.1 실제 코드 추적 및 지시서 §3.2 질문 7개 답변

1. **`check_idle_shutdown()`의 Storage error 소실 경로**:
   - 1차 소실: `crates/gantry-app/src/daemon/mod.rs:1168-1172`가 `Ok(Err(_)) | Err(_)`를 묶어 `Ok(None)`으로 반환하며 오류를 즉시 소실시킨다.
   - 2차 소실: `check_idle_shutdown()`이 `Err(storage_err)`를 반환하도록 고치더라도, `run_until_stopped_inner()` (`mod.rs:1447`)의 `if let Ok(Some(final_state)) = self.check_idle_shutdown()`이 `Err`를 버린다.
2. **`process_control_event()`의 Storage error 소실 경로**:
   - `process_control_event(RefuseIfBusy)` (`mod.rs:1271-1274`) 및 `process_control_event(Drain)` (`mod.rs:1362-1372`)이 `Err(err)`를 반환해도 `run_until_stopped_inner()` (`mod.rs:1439-1444`)의 `Err(_) => { let st = self.state(); if matches!(st, Stopped | FailedClosed) { return st; } }`에서 `st`가 `Ready` 또는 `Draining`이면 오류 객체가 버려진다.
3. **현재 event loop의 비종단/종단 오류 판정 기준 (`mod.rs:1436-1455`)**:
   - `Ok(Some(Stopped | FailedClosed))`, `Err(_)` + `self.state() ∈ {Stopped, FailedClosed}`, `RecvTimeoutError::Disconnected`만 종단으로 종료하고, `self.state() ∈ {Ready, Draining}`에서의 모든 `Err(_)`는 비종단으로 루프를 지속한다.
4. **`cleanup_errors` 외 운영자 관찰 기존 수단 유무**:
   - `OwnedDaemonSession`의 기존 공개 조회 API(`mod.rs:1060-1107`)는 `state()`, `shutdown_phase()`, `last_shutdown_outcome()`, `recovery_report()`, `cleanup_errors()`뿐이며, 비치명적 런타임 오류를 조회하는 API는 존재하지 않는다.
5. **기존 로그/진단 포트 존재 여부**:
   - 워크스페이스 루트 `Cargo.toml:21-45` 전수 확인 결과 `tracing`, `log` 크레이트 및 별도 `DiagnosticPort`는 **존재하지 않는다**.
6. **워크스페이스 전체 기존 진단 경로 확인 결과**:
   - 실제 데몬 운영 진단 경로는 `apps/daemon/src/main.rs:89-96, 102-109, 117-124, 203-212`의 **`stderr` 구조화 단일 라인 JSON 이벤트**뿐이다(`daemon_failed_closed`, `daemon_boot_aborted`). 반면 `main.rs:231-235`는 `run_until_stopped_with_signal()` 반환 후 아무런 종료/진단 JSON도 출력하지 않고 `0`/`1`만 반환한다. `crates/gantry-app/src/`에는 `eprintln!`/`stderr` 호출이 0건으로 순수 라이브러리 경계를 유지하고 있다.
7. **최소 API / 필드 확장 필요 여부**:
   - **필요(최소 가산형 읽기 전용 운영 API).** 테스트 전용이 아니라 `apps/daemon/src/main.rs` 종료 진단 및 Phase B-2.2/B-2.3 IPC 상태 조회가 공통으로 소비하는 최소 구조체 `RuntimeDiagnostic` 및 읽기 전용 getter(`OwnedDaemonSession::runtime_diagnostics()`, `DaemonControlRef::runtime_diagnostics()`)가 필요하다.

### 3.2 대안 비교 (Candidate A / B / C / D)

| 대안 | 운영 관찰성 | 기존 API·G03 호환 | OQ-M05-02 준수 | 메모리 유계 | 판정 |
|---|---|---|---|---|---|
| **A. 기존 진단 채널만 재사용** | 워크스페이스에 `tracing`/진단 포트 부재; `gantry-app` 내 직접 `eprintln!`은 라이브러리 순수성 훼손 | 유지 | 준수 | 해당 없음 | **단독 불충분** (`main.rs` 출력은 B와 결합 시 유효) |
| **B. 유계 Runtime Diagnostic Accumulator (+ `main.rs` stderr JSON 출력)** | **최상** (런타임 중 `control.runtime_diagnostics()` + 종료 후 `session.runtime_diagnostics()` + `main.rs` `stderr` JSON) | **100% 호환** (`run_until_stopped` 시그니처 불변, 가산형 getter만 추가) | **완전 준수** (`cleanup_errors`와 완전 분리) | **보장** (최대 32건 링버퍼 + 연속 동일 오류 `occurrences` 집계) | **채택 (B + A의 `main.rs` stderr JSON 결합)** |
| **C. `run_until_stopped()` 반환형 변경** | 종료 후에만 관찰 가능(런타임 중 불가) | **파괴적 변경** (`main.rs`, G03, 기존 통합 테스트 전면 수정 필요) | 혼동 위험(정상 종료 vs 진단) | - | **기각** |
| **D. 모든 Storage error에서 Fail-Closed** | `FailedClosed`로 강제 종료 | 유지 | **위반** (OQ-M05-02: 일시적 불확실성에서 강제 종료 금지) | - | **기각** |

---

## 4. 오류 분류 및 진단 보존 정책

### 4.1 5종 오류 분류 계약

| 오류 분류 | 구체 예시 | `cleanup_errors` 기록 | `runtime_diagnostics` 기록 | 상태 전이 및 이벤트 루프 동작 |
|---|---|---|---|---|
| **Expected Busy** | `ENGINE_BUSY_ACTIVE_WORK` (활성 작업, 미만료 non-singleton DB 락) | **금지** | **금지** (정상 업무 거부) | 승격 없으면 `Ready` 롤백; 승격 시 `Draining` 유지 후 `Drain` 실행 |
| **Transient Storage Error** | `AppError::Storage`, `LOCK_OWNERSHIP_UNCERTAIN` (일시 DB I/O/파싱 오류) | **금지** (거짓 `FailedClosed` 방지) | **필수 기록** (원본 `AppError`·`source`·`superseded_by_drain`·`occurred_at`·`occurrences`) | 승격 없으면 `Ready` 롤백(OQ-M05-02); 승격 시 `Draining` 유지 후 `Drain` 실행 |
| **Attempt ID Exhaustion** | `SHUTDOWN_ATTEMPT_ID_OVERFLOW` (`u64::MAX`) | 명시적 API: 금지 / **OS Signal: 필수 기록** | **필수 기록** | 명시적 API: `Err` 반환·무변경 / **OS Signal: `FailedClosed` 종단 전이** |
| **Ownership Uncertain / FatalStorageFencing** | `DaemonControlEvent::FatalStorageFencing` | **필수 기록** | 선택(종단 사유는 `cleanup_errors`가 정본) | 즉시 `FailedClosed`, `db_ownership = LostOrUncertain`, DB release 생략, OS guard 해제 |
| **HeartbeatLost** | `DaemonControlEvent::HeartbeatLost` | **필수 기록** | 선택(종단 사유는 `cleanup_errors`가 정본) | 즉시 `FailedClosed`, `db_ownership = LostOrUncertain`, DB release 생략, OS guard 해제 |

### 4.2 `RuntimeDiagnostic` 유계 보존 구조 (`SharedControlState` leaf mutex)
- `const MAX_RUNTIME_DIAGNOSTICS: usize = 32;`
- 구조체 (`crates/gantry-app/src/daemon/mod.rs`, `pub struct`, `Serialize` 포함):
  ```text
  pub struct RuntimeDiagnostic {
      pub source: &'static str,       // "check_idle_shutdown" | "process_control_event.refuse_if_busy" | "process_control_event.drain" | "external_stop_signal"
      pub error: AppError,            // 원본 operation/kind/message 완전 보존
      pub superseded_by_drain: bool,  // Drain 승격으로 중단된 RefuseIfBusy/Idle 오류 여부
      pub occurred_at: String,        // RFC3339 UTC (self.clock.now_utc())
      pub occurrences: u64,           // 연속 동일 (source, error, superseded_by_drain) saturating_add(1)
  }
  ```
- **락 안전성**: `SharedControlState`의 독립 leaf `Mutex<VecDeque<RuntimeDiagnostic>>`로 배치한다. **절대 `admission` 락을 보유한 상태에서 획득하지 않으며**, 내부에서 다른 락이나 `storage`를 호출하지 않는다. `Drop`과 무관하게 안전하다.
- **기록 시점**:
  1. `run_until_stopped_inner()`에서 `process_control_event(ev)`가 `Err(err)`를 반환하고 `err`가 Expected Busy(`ENGINE_BUSY_ACTIVE_WORK`, `ENGINE_DRAINING`)가 아닌 경우(`AppError::Storage`, `LOCK_OWNERSHIP_UNCERTAIN`, `ABORT_SHUTDOWN_UNCERTAIN`, `SHUTDOWN_ATTEMPT_ID_OVERFLOW` 등) 즉시 `control.record_runtime_diagnostic(...)` 호출. (`superseded_by_drain`은 현재 상태가 `Draining` + `Some(Drain)`인지로 정확히 표기.)
  2. `run_until_stopped_inner()`에서 `check_idle_shutdown()`이 `Err(err)`를 반환한 경우 동일하게 `control.record_runtime_diagnostic("check_idle_shutdown", err, superseded)` 호출.
  3. `ExternalStopSignal`이 `SHUTDOWN_ATTEMPT_ID_OVERFLOW`를 만난 경우 `record_runtime_diagnostic("external_stop_signal", err, false)` 호출.
- **운영 Composition Root 출력 (`apps/daemon/src/main.rs:231-236`, 3번째 승인 후보 파일)**:
  - `run_until_stopped_with_signal()` 종료 직후, `!session.runtime_diagnostics().is_empty() || !session.cleanup_errors().is_empty() || final_state == DaemonState::FailedClosed`이면 기존 `main.rs:203-212`와 동일한 단일 라인 비비밀 JSON을 `stderr`로 출력(`event`: `"daemon_stopped_with_diagnostics"` 또는 `"daemon_failed_closed"`, `state`, `cleanup_errors`, `runtime_diagnostics`). `stdout`의 `daemon_ready` 계약은 전혀 건드리지 않는다.

---

## 5. ADD-FINAL-02 ExternalStopSignal Attempt ID Exhaustion 결과

### 5.1 두 카운터의 엄격한 분리
1. **`ExternalStopSignal` generation (`requested_gen: AtomicU64`, `mod.rs:139`)**: Win32 `SetConsoleCtrlHandler`에서 호출되는 외부 OS 신호 감지용 카운터(lock-free 필수).
2. **`AdmissionState.shutdown_attempt_id: u64`**: 데몬 내부 Shutdown 시도 식별 및 stale rollback 방지용 카운터(`admission` 락 보호).

### 5.2 대안 비교 (Candidate A / B / C) 및 최종 조합 선정

| 대안 | 신호 유실 방지 | Busy Loop / 무한 재시도 방지 | `ExternalStopSignal` `u64::MAX` 안전 | `attempt_id == u64::MAX` 안전 | Win32 Handler Non-Blocking | 판정 |
|---|---|---|---|---|---|---|
| **A. Latched Pending Signal 단독** | Drain 진행 중 동시 신호를 세대 구분하기 어려움 | `attempt_id` 고갈 시 별도 종료 정책 없으면 busy loop | 가능하나 세대 추적 약화 | 미해결 | 충족 | 단독 기각 |
| **B. Saturating Generation + Overflow Latch** | **완전 보장** (`SeqCst` CAS + `overflow_pending`) | **완전 보장** (swap-before-attempt) | **완전 해결** (wrapping 제거) | `attempt_id` 고갈은 별도 처리 필요 | **충족** (lock-free) | **Signal 계층 채택** |
| **C. Terminal Shutdown Intent (Fail-Closed)** | **완전 보장** (1회 결정적 처리) | **완전 보장** (즉시 종단 전이) | Signal 자체 overflow는 B 필요 | **완전 해결** (거짓 `StoppedCleanly` 금지 + fencing 보존) | **충족** (메인 루프 처리) | **Attempt 고갈 계층 채택** |

**최종 채택**: **Candidate B (Signal Generation 계층) + Candidate C (Attempt ID Exhaustion 계층) 결합**.

---

## 6. Signal Generation 및 Pending Latch Overflow 정책

### 6.1 `ExternalStopSignal` 내부 구조 (`crates/gantry-app/src/daemon/mod.rs:138-160`)
```text
pub struct ExternalStopSignal {
    requested_gen: AtomicU64,
    overflow_pending: AtomicBool,
}
```
- `pub const fn new()` 유지 → `apps/daemon/src/main.rs:18`의 `static CONSOLE_SHUTDOWN_SIGNAL` 무변경 호환.
- **`pub fn notify(&self) -> u64`** (Win32 `ctrl_handler` 호출):
  - `requested_gen.load(SeqCst)`를 읽고 `cur == u64::MAX`이면 `overflow_pending.store(true, SeqCst)` 후 `u64::MAX` 반환(wait-free).
  - `cur < u64::MAX`이면 `compare_exchange(cur, cur + 1, SeqCst, SeqCst)` 루프로 wrapping 없이 `cur + 1` 반환(lock-free, 0 mutex, 0 allocation, 0 I/O).
- **`pub fn has_pending_since(&self, consumed_gen: u64) -> bool`**:
  - `self.requested_gen.load(SeqCst) > consumed_gen || self.overflow_pending.load(SeqCst)` → 기존 Early Shutdown (`mod.rs:776`, `has_pending_since(0)`)과 100% 호환.
- **Private `take_pending_attempt(&self, consumed_gen: u64) -> Option<SignalAttempt>`** (`run_until_stopped_inner` 전용):
  1. `let observed = self.requested_gen.load(SeqCst);`
  2. `if observed > consumed_gen { return Some(SignalAttempt::Generation(observed)); }`
  3. `if self.overflow_pending.swap(false, SeqCst) { return Some(SignalAttempt::OverflowLatch); }`
  4. `None`

### 6.2 `notify()` vs `consume` 동시성 무손실·무루프 증명 (`SeqCst` 전순서)
- **Normal 구간 (`requested_gen < u64::MAX`)**: `Generation(attempt_gen)` 스냅샷 후 Drain 실행; 타임아웃 시 `consumed_gen = attempt_gen`만 소비하므로 Drain 중 도착한 신규 `notify()`(`gen > attempt_gen` 또는 `u64::MAX` 포화 시 `overflow_pending = true`)는 절대 유실되지 않는다.
- **포화 구간 (`requested_gen == u64::MAX == consumed_gen`)**: `overflow_pending.swap(false, SeqCst)`를 Drain 실행 **직전에** 수행한다.
  - `swap(false)` 이전에 완료된 `notify()`의 `store(true, SeqCst)`는 이번 Drain 시도가 처리한다.
  - `swap(false)` 이후(Drain 진행 중 또는 타임아웃 정리 중) 도착한 `notify()`의 `store(true, SeqCst)`는 `overflow_pending`을 다시 `true`로 만들어 다음 루프 반복에서 반드시 1회 재관측된다.
  - 추가 `notify()`가 없으면 `overflow_pending`은 이미 `false`이므로 타임아웃 후 busy loop가 발생하지 않는다.

---

## 7. 명시적 Shutdown 요청과 OS Signal 정책 차이

### 7.1 정책 비교

| 구분 | Explicit API (`request_shutdown` / `check_idle_shutdown`) | OS Console Signal (`ExternalStopSignal` / `AtomicBool`) |
|---|---|---|
| **호출자 오류 수신** | 동기 `AppResult`로 즉시 수신 가능 | 비동기 신호(호출자 없음; OS 종료 의도) |
| **`u64::MAX` + 활성 `Drain` 존재 시** | `request_shutdown(Drain)`: 기존 `Drain`에 병합(`Ok(RequestAccepted)`, 비증가) | 기존 `Drain`의 `attempt_id`·timeout을 **재사용(비증가)** 하여 정상 Drain 실행 |
| **`u64::MAX` + `Ready` 또는 `RefuseIfBusy` 시** | **`Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)` 반환**, 상태·큐·ID 무변경, `RequestAccepted` 금지 | **Terminal Fail-Closed (`FailedClosed`)** 1회 실행: `RuntimeDiagnostic` + `cleanup_errors` 기록 → `DaemonState::FailedClosed` / `ShutdownPhase::FailedClosed` / `last_shutdown_outcome = None` → `cleanup_canonical(FailedClosed)` (transport/heartbeat/OS guard 해제, **DB singleton 미해제**로 fencing 안전 보존) → 루프 즉시 `FailedClosed` 반환 (exit 1) |

### 7.2 지시서 §4.5 필수 7개 시나리오 상태표

| # | 시나리오 | Signal Pending | `attempt_id` | `generation` / Latch | Event Queue | `DaemonState` | `ShutdownPhase` | Event Loop 다음 동작 | Cleanup 여부 | 최종 반환 / 오류 |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | `attempt_id == u64::MAX - 1`에서 OS signal | 소비됨 (`consumed = g`) | `u64::MAX` | `g` / `false` | 변동 없음 | Quiescent: `Stopped` / Timeout: `Ready` | `StoppedCleanly` / `Active` | `Stopped` 시 종료 / Timeout 시 `Ready` 유지 | Quiescent 시 1회 실행 | `Stopped` (0) / 비종단 Timeout 기록 |
| 2 | `attempt_id == u64::MAX` (`Ready`/`RefuseIfBusy`)에서 신규 OS signal | 1회 소비 완료 | `u64::MAX` (불변) | `g` / `false` | 추가 없음 | **`FailedClosed`** | **`FailedClosed`** | **즉시 종료 (`FailedClosed`)**, 재시도·busy loop 없음 | transport·heartbeat·OS guard 해제; **DB singleton 미해제** | `DaemonState::FailedClosed` (exit 1) + `RuntimeDiagnostic` & `cleanup_errors` |
| 3 | 명시적 `Drain { T }`와 OS signal 동시 발생 | 1회 소비 | `<MAX`: `k+1` (재사용) / `=MAX`+`Drain`: `u64::MAX` (재사용) | `g` / `false` | `[Shutdown(Drain { T })]` 병합 | `Draining` → `Stopped` (또는 Timeout `Ready`) | `RequestAccepted` → `DrainCompleted` → `StoppedCleanly` | 기존 `T` deadline으로 Drain 1회 실행 | Quiescent 시 1회 실행 | `Stopped` (0) / `Ready`에서 둘 다 `=MAX`면 API `Err(OVERFLOW)` + OS `FailedClosed` |
| 4 | Drain timeout 직후 OS signal 발생 | `g2 > g1` (또는 latch `true`) 관측 | `<MAX`: `k+1` / `=MAX`: `u64::MAX` | `g2` / `false` | 변동 없음 | `<MAX`: 새 30s `Draining` / `=MAX`: `FailedClosed` | `<MAX`: `RequestAccepted` / `=MAX`: `FailedClosed` | `<MAX`: 새 Drain 실행 / `=MAX`: 즉시 `FailedClosed` 종료 | `<MAX`: Quiescent 시 / `=MAX`: Fail-Closed cleanup | `<MAX`: `Stopped` / `=MAX`: `FailedClosed` |
| 5 | Signal `generation` 자체가 `u64::MAX` 도달 후 추가 `notify()` | `overflow_pending = true` → `swap(false)` 1회 소비 | 정상 증가 (`<MAX`) 또는 고갈 시 Fail-Closed | `u64::MAX` 고정 (wrapping 없음) / `true→false` | 변동 없음 | 정상 `Draining` → `Stopped` (또는 `=MAX` 시 `FailedClosed`) | `RequestAccepted` → `StoppedCleanly` (또는 `FailedClosed`) | 유실·wrapping·busy loop 없이 1회 처리 | 정상 또는 Fail-Closed cleanup | `Stopped` / `FailedClosed` |
| 6 | 동일 signal 다중 burst 발생 | 진입 전: 1회 병합; Drain 중: 다음 반복 1회 재관측 | 1회(또는 Timeout 후 유한 1회) | 단조 증가(포화 시 latch) | 중복 enqueue 없음 | `Draining` → `Stopped` | `StoppedCleanly` | 유한 종료, 무한 루프 없음 | 1회만 실행 (`cleanup_executed`) | `Stopped` (0) |
| 7 | Signal 처리 중 `HeartbeatLost` 발생 | Drain 중단 즉시 종료 | 불변 | 불변 | `HeartbeatLost` 소비 (`L1318/L1346`) | **`FailedClosed`** | **`FailedClosed`** | **즉시 종료 (`FailedClosed`)** | `db_ownership = LostOrUncertain` → DB release 생략, OS guard 해제 | `DaemonState::FailedClosed` (exit 1) + `cleanup_errors` |

---

## 8. ADD-FINAL-03 Unit / Integration Test Boundary 결과

### 8.1 실제 Rust Visibility 전수 감사 (`crates/gantry-app/src/daemon/mod.rs`)
- **현재 `pub fn`으로 확인된 `OwnedDaemonSession` 메서드**: `boot` (`L705`), `boot_with_hooks` (`L734`), `state` (`L1060`), `shutdown_phase` (`L1067`), `last_shutdown_outcome` (`L1074`), `control_handle` (`L1101`), `cleanup_errors` (`L1105`), `check_idle_shutdown` (`L1112`), **`process_control_event` (`L1208` — 실제로는 현재 `pub fn`이며 기존 B-1 테스트 `daemon_lifecycle_and_shutdown.rs:1686, 1703`이 호출 중)**, `run_until_stopped` (`L1381`), `run_until_stopped_with_signal` (`L1387`).
- **실제 private 심볼**: `AdmissionState` (`L183`, 신규 `shutdown_attempt_id`, `next_attempt_id()`), `SharedControlState` (`L192`), `RollbackOutcome` (신규), `rollback_shutdown_if_attempt()` (신규), `finish_stop_after_quiescence()` (`L1176`), `handle_fatal_control_event()` (`L1196`), `run_until_stopped_inner()` (`L1394`), `cleanup_canonical()` (`L1459`), `ExternalStopSignal::take_pending_attempt()` (신규), `record_runtime_diagnostic()` (신규).
- **기존 `#[cfg(test)] mod tests` 존재 여부**: `crates/gantry-app/src/daemon/mod.rs`에는 현재 `#[cfg(test)] mod tests` 블록이 **없음**. `crates/gantry-app/src/commands.rs:78`의 관례를 따라 `mod.rs` 하단에 `#[cfg(test)] mod tests`를 신설한다.

### 8.2 엄격한 테스트 경계 원칙 확정
- **`process_control_event()` 처리 원칙**: 기존 Phase B-1 회귀 테스트(`daemon_lifecycle_and_shutdown.rs:1686, 1703`) 호환을 위해 `process_control_event()`의 기존 `pub` 가시성을 깨뜨리지 않되, **신규 AUD-01 Integration Test에서는 `process_control_event()`를 단 한 번도 직접 호출하지 않는다.** 모든 신규 Integration Test는 실제 운영 경로인 `request_shutdown()` + `run_until_stopped()` / `run_until_stopped_with_signal()` + `runtime_diagnostics()` / `cleanup_errors()` / `state()` / `last_shutdown_outcome()`만 사용한다.
- **테스트 전용 Production API 금지**: `shutdown_attempt_id` 설정, `requested_gen` 포화 주입, `rollback_shutdown_if_attempt` 직접 호출은 일절 공개 API로 노출하지 않고 **`crates/gantry-app/src/daemon/mod.rs` 내부 `#[cfg(test)] mod tests` 전용 최소 fixture**(`StubStorage`, `StubClock`, `StubApi`로 `SharedControlState` / `OwnedDaemonSession` 직접 구성)에서만 검증한다.

---

## 9. TEST-01~TEST-05 최종 테스트 배치

모든 테스트는 `thread::sleep()` 0회, `Barrier` / `mpsc` 채널 / `VirtualClock` 기반 결정론적 동기화를 사용한다.

| 테스트 ID | 배치 위치 | 호출 경계 | 검증 대상 |
|---|---|---|---|
| **UT-01 (TEST-05 Whitebox)** | `crates/gantry-app/src/daemon/mod.rs` (`#[cfg(test)]`) | Private 직접 호출 | `rollback_shutdown_if_attempt()`의 4개 `RollbackOutcome` 변형(`RolledBackToReady`, `SupersededByDrain`, `AlreadyTerminal(Stopped/FailedClosed)`, `AttemptMismatch`/ABA) |
| **UT-02 (ADD-01 Overflow)** | `crates/gantry-app/src/daemon/mod.rs` (`#[cfg(test)]`) | Private 직접 호출 | `shutdown_attempt_id = u64::MAX - 1 -> u64::MAX` 허용 → 다음 `Drain` 승격·`Ready` 진입·`check_idle_shutdown`에서 `SHUTDOWN_ATTEMPT_ID_OVERFLOW` Fail-Closed(상태·모드·페이즈·큐 무변경, `RequestAccepted` 미반환) → `u64::MAX` 롤백 성공 |
| **UT-03 (ADD-FINAL-02 Signal)** | `crates/gantry-app/src/daemon/mod.rs` (`#[cfg(test)]`) | Private 직접 호출 | `ExternalStopSignal` `requested_gen = u64::MAX - 1 -> u64::MAX` saturating CAS + `overflow_pending` latch 1회 소비 및 동시 `notify()` 무손실 + `attempt_id == u64::MAX` 시 OS signal Terminal `FailedClosed`(DB release 0회, OS guard 1회, `RuntimeDiagnostic`·`cleanup_errors` 보존, `last_shutdown_outcome == None`) |
| **UT-04 (ADD-FINAL-01 Accumulator)** | `crates/gantry-app/src/daemon/mod.rs` (`#[cfg(test)]`) | Private 직접 호출 | `RuntimeDiagnostic` 링버퍼 상한(`32`) FIFO eviction, 연속 동일 오류 `occurrences` 중복 집계, Expected Busy 미기록, `cleanup_errors` 완전 분리 |
| **IT-01 (TEST-01)** | `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs` | Public API + `run_until_stopped` | `Auto` 모드 `check_idle_shutdown()` Call #1 barrier 중 `request_shutdown(Drain)` 승격 (Busy + Storage Error 서브케이스): `StoppedCleanly`, `resume_ready == 0`, Storage Error 서브케이스에서 **`session.runtime_diagnostics()`에 원본 `AppError::Storage` (`superseded_by_drain == true`) 보존** + `cleanup_errors().is_empty()` |
| **IT-02 (TEST-02B-1)** | `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs` | Public API + `run_until_stopped` | Call #1 Quiescent → `request_shutdown(RefuseIfBusy)` → 큐 대기 중 `request_shutdown(Drain)` 승격 → 라이브 루프가 `RefuseIfBusy` 스킵 후 `Drain` 실행 (Busy / Storage Error 서브케이스) |
| **IT-03 (TEST-02B-2)** | `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs` | Public API + `run_until_stopped` | Call #1 Quiescent → 라이브 루프 `RefuseIfBusy` Call #2 barrier 중 `request_shutdown(Drain)` 승격 → Call #2 Busy / Storage Error 반환 → 롤백 거부 → Call #3 `Drain` 실행 → `StoppedCleanly`, `resume_ready == 0`, **Storage Error 서브케이스에서 `session.runtime_diagnostics()`에 원본 `AppError::Storage` (`superseded_by_drain == true`) 보존** (`process_control_event()` 직접 호출 제거!) |
| **IT-04 (TEST-02B-3)** | `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs` | Public API + `run_until_stopped` | Promotion-first (`enter_barrier`/`proceed_barrier`) vs Rollback-first (`RecordingTransport::resume_ready()` 1회성 채널 알림 후 `Ready` 확인 + 신규 `request_shutdown(Drain)` 실행; `process_control_event()` 직접 호출 제거!) |
| **IT-05 (TEST-03)** | `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs` | Public API + `run_until_stopped_with_signal` | 활성 `Drain { 10 }` 중 중복 `Drain { 60 }` 병합 + `ExternalStopSignal` 동시 발생 시 10초 deadline 보존 + `transport.cleanups == 1` |
| **IT-06 (TEST-04)** | `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs` | Public API (`drop(sess)`) | `drop(sess)` 후 `request_shutdown(Drain)` / `request_shutdown(RefuseIfBusy)` → `Err(DAEMON_CONTROL_CHANNEL_CLOSED)` 및 `control.state() == Ready` (phantom `Draining` 0건) |

---

## 10. 세 보완 사항의 상호작용 분석

지시서 §6의 8개 경합 상호작용 검증:

1. **Drain 승격 직후 Storage error 발생**: `RefuseIfBusy`/`Idle`의 `rollback_shutdown_if_attempt`가 `SupersededByDrain` 반환 → 원본 `AppError::Storage`를 `RuntimeDiagnostic { superseded_by_drain: true }`로 기록(`cleanup_errors` 미기록) → `Draining` 유지 → 즉시 `Shutdown(Drain)` 소비 및 실행.
2. **Drain 승격 직후 Attempt ID overflow**: 승격 시 `attempt_id = u64::MAX`에 도달한 경우, 이미 승격된 `Drain`은 `process_control_event(Drain)`에서 기존 `attempt_id = u64::MAX`를 **재사용(비증가)** 하므로 정상 실행된다. 이후 다른 명시적 요청이 들어와도 활성 Drain 중 `Drain`은 병합(비증가), `RefuseIfBusy`는 `ENGINE_DRAINING` 반환.
3. **`ExternalStopSignal` 발생과 Attempt ID 고갈 동시 발생**: 활성 `Drain`이 있으면 재사용(비증가); `Ready` 또는 `RefuseIfBusy` 상태면 `RuntimeDiagnostic` + `cleanup_errors` 기록 후 Terminal `FailedClosed` 1회 전이(무한 재시도·신호 유실·거짓 `StoppedCleanly` 없음).
4. **Signal pending 중 `HeartbeatLost` 발생**: `HeartbeatLost`가 항상 최우선 Fail-Closed(`db_ownership = LostOrUncertain`, DB release 생략, OS guard 해제, 루프 즉시 `FailedClosed` 반환).
5. **Error diagnostic 기록 중 Cleanup 시작**: `runtime_diagnostics`는 독립 leaf `Mutex`이고 `cleanup_canonical`은 `runtime_diagnostics` 락을 잡지 않으므로 교착·충돌이 불가능하다.
6. **Runtime error 발생 후 Drain 재요청**: 일시 Storage error로 `Ready` 복귀 시 `RuntimeDiagnostic`이 기록되고 `cleanup_errors`는 비어 있으므로, 이후 재요청한 `Drain`이 정상 실행되어 `StoppedCleanly`에 도달할 수 있다.
7. **Runtime error가 기록된 상태에서 최종 `StoppedCleanly` 도달**: `cleanup_errors.is_empty() == true`이므로 `DaemonState::Stopped` / `ShutdownOutcome::StoppedCleanly`가 정상 성립하며, 과거 일시 Storage error는 `session.runtime_diagnostics()`에 그대로 남아 운영자가 사후 진단할 수 있다.
8. **Runtime error와 `FailedClosed` 동시 발생**: `FailedClosed`가 종단 우선권을 가지며 `cleanup_errors`(치명 사유)와 `runtime_diagnostics`(이전 비종단 사유)가 서로 덮어쓰지 않고 둘 다 보존된다.

---

## 11. 최종 Shutdown 상태 전이 및 오류 처리 표

| 현재 상태 | 트리거 | `attempt_id` | 상태 전이 | `runtime_diagnostics` | `cleanup_errors` | 반환 / 루프 동작 |
|---|---|---|---|---|---|---|
| `Ready` | `request_shutdown(RefuseIfBusy)` (Quiescent, `<MAX`) | `+1` | `Draining(RefuseIfBusy)` | 변경 없음 | 변경 없음 | `Ok(RequestAccepted)` (락 내 send 성공 후) |
| `Ready` | `request_shutdown(Drain { T })` (`<MAX`) | `+1` | `Draining(Drain { T })` | 변경 없음 | 변경 없음 | `Ok(RequestAccepted)` (락 내 send 성공 후) |
| `Draining(RefuseIfBusy)` | `request_shutdown(Drain { T })` (`<MAX`) | `+1` | `Draining(Drain { T })` 승격 | 변경 없음 | 변경 없음 | `Ok(RequestAccepted)` (락 내 send 성공 후) |
| `Draining(Drain { T0 })` | `request_shutdown(Drain { T1 })` | 불변 | `Draining(Drain { T0 })` 유지 | 변경 없음 | 변경 없음 | `Ok(RequestAccepted)` (병합, send 없음) |
| `Ready` / `Draining(RefuseIfBusy)` | `request_shutdown(...)` (`== u64::MAX`) | 불변 | 무변경 | 변경 없음 | 변경 없음 | `Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)` (send 없음) |
| `Ready` / `Draining(RefuseIfBusy)` | `request_shutdown(...)` (`SendError`) | 불변 | 무변경 | 변경 없음 | 변경 없음 | `Err(DAEMON_CONTROL_CHANNEL_CLOSED)` |
| `Draining(RefuseIfBusy)` | Busy (승격 없음) | 불변 | `Ready` 롤백 | 미기록 | 미기록 | `RefuseIfBusy`: `Err(ENGINE_BUSY)` / `Idle`: `Ok(None)`; 루프 지속 |
| `Draining(RefuseIfBusy)` | Storage Error (승격 없음) | 불변 | `Ready` 롤백 | **기록 (`superseded=false`)** | 미기록 | `Err(storage_err)`; 루프 지속 |
| `Draining(RefuseIfBusy)` | Busy (Drain 승격됨) | 불변 (`k+1`) | `Draining(Drain)` 유지 | 미기록 | 미기록 | 롤백 거부 → 즉시 `Shutdown(Drain)` 소비 |
| `Draining(RefuseIfBusy)` | Storage Error (Drain 승격됨) | 불변 (`k+1`) | `Draining(Drain)` 유지 | **기록 (`superseded=true`)** | 미기록 | 롤백 거부, `Err(storage_err)` → 즉시 `Shutdown(Drain)` 소비 |
| `Ready` / `Draining(RefuseIfBusy)` | OS `ExternalStopSignal` (`== u64::MAX`) | 불변 (`u64::MAX`) | **`FailedClosed`** | **기록 (`OVERFLOW`)** | **기록 (`OVERFLOW`)** | Fail-Closed cleanup(DB 미해제) → 루프 즉시 `FailedClosed` 종료 |
| `Draining(Drain { T0 })` | OS `ExternalStopSignal` (모든 `attempt_id`) | 불변 (재사용) | `Draining(Drain { T0 })` 유지 | 변경 없음 | 변경 없음 | 기존 `T0` Drain 1회 실행 |
| 임의 비종단 상태 | `HeartbeatLost` / `FatalStorageFencing` | 불변 | **`FailedClosed`** | 선택 | **기록** | `db_ownership = LostOrUncertain` → DB 미해제, OS guard 해제 → 즉시 `FailedClosed` 종료 |
| `Draining` | Quiescent + Cleanup 성공 | 불변 | **`Stopped`** (`StoppedCleanly`) | 기존 이력 보존 | 비어 있음 | 루프 즉시 `Stopped` 종료 (exit 0) |
| `Draining` | Quiescent + Cleanup 실패 | 불변 | **`FailedClosed`** | 기존 이력 보존 | **기록** | `last_shutdown_outcome = None` → 루프 즉시 `FailedClosed` 종료 (exit 1) |

---

## 12. 최종 Candidate 및 수정 파일 목록

### 최종 선정안
- **Candidate B (Finalized)**: Private Monotonic `shutdown_attempt_id` (`checked_add(1)` Fail-Closed) + Mode Promotion + In-Lock Send-Before-Mutate + Private `RollbackOutcome` + Bounded `RuntimeDiagnostic` Ring Buffer + `ExternalStopSignal` Saturating CAS & `overflow_pending` Latch + OS Signal Exhaustion Terminal Fail-Closed + Strict Unit/Integration Test Boundary.

### 수정 파일 범위 평가 (지시서 §8 기준)

#### 기본 핵심 파일 (2개 — 기존 후보)
1. `crates/gantry-app/src/daemon/mod.rs`
   - `AdmissionState.shutdown_attempt_id`, `next_attempt_id()`, `RollbackOutcome`, `rollback_shutdown_if_attempt()`
   - `RuntimeDiagnostic` 구조체 + `SharedControlState.runtime_diagnostics` 유계 링버퍼 + `OwnedDaemonSession::runtime_diagnostics()` / `DaemonControlRef::runtime_diagnostics()`
   - `ExternalStopSignal` saturating CAS + `overflow_pending` latch + `take_pending_attempt()`
   - `request_shutdown`, `check_idle_shutdown`, `process_control_event`, `run_until_stopped_inner` 보완
   - `#[cfg(test)] mod tests` (`UT-01`~`UT-04`)
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
   - `MockStorage.list_locks_hooks` FIFO 훅 및 `RecordingTransport` 1회성 `resume_ready` 알림 훅
   - `IT-01`~`IT-06` (신규 `process_control_event()` 직접 호출 0건, `thread::sleep` 0회)

#### 추가 제안 파일 (3번째 파일 — **사용자 승인 필요**)
- **파일 경로**: `apps/daemon/src/main.rs` (`L231-236`)
- **필요한 이유**: B-2.1 단독 `gantry-daemon` 바이너리는 아직 B-2.2/B-2.3 IPC가 없으므로, `run_until_stopped_with_signal()` 반환 후 `session`이 drop되기 전에 `stderr`로 구조화 JSON을 출력해야 운영자가 실제 런타임 Storage 오류 및 Fail-Closed 원인을 관찰할 수 있다.
- **기존 2개 파일만으로 해결할 수 없는 이유**: `crates/gantry-app`은 순수 라이브러리 크레이트로서 `stderr` I/O를 수행하지 않으며, 실제 `stderr` JSON 출력 책임은 Composition Root인 `apps/daemon/src/main.rs`에 있다.
- **최소 변경 제안**: `apps/daemon/src/main.rs:231-236`에서 `final_state` 수신 후 `!session.runtime_diagnostics().is_empty() || !session.cleanup_errors().is_empty() || final_state == DaemonState::FailedClosed`일 때 비비밀 JSON 1줄을 `stderr`로 출력(약 15줄, `stdout` 무변경).
- **공개 API 변경 여부**: `apps/daemon/src/main.rs`는 바이너리 크레이트이므로 공개 라이브러리 API 변경 0건. `crates/gantry-app/src/daemon/mod.rs`에는 가산형 읽기 전용 운영 API(`RuntimeDiagnostic`, `OwnedDaemonSession::runtime_diagnostics()`, `DaemonControlRef::runtime_diagnostics()`)만 추가되며 기존 공개 API 파괴 변경은 0건.
- **대안 (사용자가 2개 파일 엄격 제한을 선택할 경우)**: `apps/daemon/src/main.rs` `stderr` 출력만 Phase B-2.2로 이월하고 2개 파일(`mod.rs`, `daemon_lifecycle_and_shutdown.rs`)만으로 런타임 메모리 보존 + IPC 조회 기반을 먼저 구현 가능.

- **제외 범위**: `AUD-02`, `AUD-03`, `AUD-04`(잔여 `connected_clients` 항목)는 이번 AUD-01 수정 범위에 자동 포함하지 않는다. 신규 dependency 및 DB schema 변경 0건.

---

## 13. 잔여 위험

1. **런타임 중 실시간 `stderr` 스트리밍 vs 종료 시점 출력**: `apps/daemon/src/main.rs`에서 종료 시점에 `runtime_diagnostics`를 출력하면 데몬 종료·실패 시 진단이 보존되나, 장시간 상주 중인 데몬의 실시간 관찰은 Phase B-2.2/B-2.3 Named Pipe IPC 상태 조회(`control.runtime_diagnostics()`) 연결 후 완성된다.
2. **링버퍼 상한(`32`) 초과 시 오래된 항목 eviction**: 동일 연속 오류는 `occurrences`로 압축되지만 서로 다른 오류 33종 이상이 누적되면 가장 오래된 비종단 진단부터 FIFO로 퇴출된다(메모리 OOM 방지와의 의도적 트레이드오프).
3. **`check_idle_shutdown()`의 `connected_clients` TOCTOU (`AUD-04` 잔여)**: B-2.1(`NoopTransportHook`)에서는 무영향이나 B-2.2/B-2.3 클라이언트 연결 활성화 전 보강 권장.

---

## 14. 최종 판정

### 최종 판정: **`READY_WITH_CONDITIONS`**

- **판정 근거**:
  - `ADD-FINAL-01`(유계·중복제거 `RuntimeDiagnostic` + `cleanup_errors` 분리 + `main.rs` `stderr` JSON), `ADD-FINAL-02`(`ExternalStopSignal` saturating CAS + `overflow_pending` latch + OS Signal `u64::MAX` Terminal `FailedClosed`), `ADD-FINAL-03`(실제 visibility 검증 기반 `mod.rs` Unit Test vs `daemon_lifecycle_and_shutdown.rs` Integration Test 엄격 분리) 세 보완 사항과 기존 `INV-01`~`INV-07`이 모두 모순 없이 구체화되었다.
  - 다만 지시서 §8 원칙("사용자 승인 없이 기존 2개 파일 범위를 확장하지 않는다")에 따라 구현 착수 전 다음 **2가지 범위/API 승인 조건** 확정이 필요하다:
    1. **파일 범위 승인**: 운영 `gantry-daemon` 바이너리의 `stderr` JSON 진단 출력을 위해 3번째 파일 `apps/daemon/src/main.rs`(~15줄)를 AUD-01 구현 승인 목록에 포함할지, 아니면 기존 2개 파일(`crates/gantry-app/src/daemon/mod.rs`, `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`)로 제한하고 `main.rs` 출력은 Phase B-2.2로 이월할지 확정.
    2. **가산형 읽기 전용 운영 API 승인**: `crates/gantry-app/src/daemon/mod.rs`에 `pub struct RuntimeDiagnostic` 및 `OwnedDaemonSession::runtime_diagnostics()` / `DaemonControlRef::runtime_diagnostics()` 추가 승인.
- **중요 고지**: 본 판정은 설계 완료 보고이며 구현 승인을 의미하지 않는다. 본 단계에서는 코드·테스트 수정, Cargo 실행, Git 쓰기를 수행하지 않았으며 구현은 시작하지 않는다.
