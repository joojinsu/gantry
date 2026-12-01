# Mission 05 — Phase B-2.1 독립 구현 감사 보고서

- **감사 대상**: Mission 05 — Phase B-2.1 (`Boot / Readiness / Seed / Shutdown Hardening`) Working Tree 미커밋 변경분 (`git diff HEAD`, 승인된 6개 파일)
- **감사 기준 지시서**: `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT-WORK-ORDER.md`
- **저장소**: `C:\projects_ai\gantry`
- **브랜치 / 기준 HEAD**: `master` / `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- **감사 모드**: STRICT READ-ONLY (소스·테스트·타 문서 무수정, Git 쓰기/Commit/Push 미수행)
- **최종 판정**: **`BLOCKED`**

---

## 1. 감사 개요

본 감사는 Mission 05 Phase B-2.1 구현 결과(HEAD `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` 대비 Working Tree 미커밋 변경분)에 대해 기존 구현 완료 보고서의 주장을 전제로 삼지 않고, `git diff HEAD`, 실제 소스 코드 및 테스트 코드, 그리고 독립적으로 재실행한 포맷·테스트·Clippy·빌드 결과를 근거로 수행한 **독립 적대적 감사(Independent Adversarial Audit)**이다.

감사 범위는 다음 핵심 계약 전반을 포괄한다.

1. 승인된 6개 파일 범위 준수 및 `service.rs` / `mission_05_b1_startup_recovery.rs` 최소 변경 제한 준수 여부
2. NB-01 (`boot()` Step 10.5 Seed / Readiness 순서 및 오류 보존)
3. NB-02 (Windows Console Control Handler 5종 등록 및 lock-free 신호 전달)
4. NB-03 (`ExternalStopSignal` 세대 추적 및 stale drain 소비 / 신규 신호 보존)
5. Shutdown Lifecycle (`ShutdownPhase` / `ShutdownOutcome` 의미 분리 및 실패 시 Fail-Closed)
6. Admission Gate / Concurrency / Coalescing / Idle Auto-Shutdown 동시성 안전성
7. Heartbeat / Fencing 손실 및 Canonical Cleanup 멱등성·순서
8. OBS-05 (`shutdown_for_tests` 완전 제거) 및 G03 테스트 계약 보존
9. 워크스페이스 전체 테스트·Clippy·빌드 독립 검증

감사 결과, 대부분의 핵심 계약(NB-01, NB-02, NB-03, OBS-05, Heartbeat/Fencing Fail-Closed, G03 보존, 6개 파일 범위 준수)은 잘 구현되어 있었으나, **`request_shutdown(Drain)`가 `RefuseIfBusy` / `check_idle_shutdown()`의 일시적 `Draining` 구간과 경합할 때 `Ok(RequestAccepted)`를 반환한 뒤 롤백으로 인해 Drain 요청이 무음 유실되는 동시성 결함(`AUD-01`, `HIGH`)**을 독립적으로 발견하였다. 지시서 §14 판정 기준에 따라 `HIGH` 이상 결함 및 동시성 요청 유실 결함이 존재하므로 최종 판정은 **`BLOCKED`**로 결정한다.

---

## 2. 기준 HEAD 및 감사 시작 Git 상태

감사 시작 시점의 Read-Only Git 상태 검증 결과는 다음과 같다.

- **Repository**: `C:\projects_ai\gantry`
- **Branch**: `master`
- **Base HEAD == Current HEAD**: `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- **Staged 변경 (`git diff --cached --name-status`)**: 없음 (0건)
- **Tracked Modified 파일 (`git diff --name-status HEAD`)**: 정확히 승인된 6개 파일
  1. `M apps/daemon/src/main.rs`
  2. `M crates/gantry-app/src/daemon/mod.rs`
  3. `M crates/gantry-app/src/daemon/ports.rs`
  4. `M crates/gantry-app/src/service.rs`
  5. `M crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
  6. `M crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`
- **감사 시작 시점 Untracked 파일 (`git status --short --untracked-files=all`)**: 총 4개 (`docs/missions/MISSION-05/` 하위 거버넌스 문서만 존재)
  1. `?? docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-IMPLEMENTATION-WORK-ORDER.md`
  2. `?? docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT-WORK-ORDER.md`
  3. `?? docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md` *(감사 시작 시점에 198줄짜리 감사 요청 초안 파일이 이미 존재하였으며, 사용자 지시에 따라 본 최종 감사 보고서로 덮어씀)*
  4. `?? docs/missions/MISSION-05/phase-b-2-read-only-design-audit.md`
- **주석(관찰)**: 기존 구현 보고서는 Untracked 문서를 2개로 기록했으나, 이후 감사 작업 지시서와 보고서 경로 초안 2개가 추가되어 감사 시작 시점에는 4개였다(`AUD-05`). 구현 작업 중 소스·테스트 영역에 비승인 파일이 생성된 흔적은 없다.

---

## 3. Working Tree Diff 검토 결과

`git diff --stat HEAD` 및 `git diff --check` 실행 결과:

- **총 변경량**: 6 files changed, **+1,412 insertions / -168 deletions**
  - `apps/daemon/src/main.rs`: 78줄 변경
  - `crates/gantry-app/src/daemon/mod.rs`: 830줄 변경
  - `crates/gantry-app/src/daemon/ports.rs`: 7줄 추가
  - `crates/gantry-app/src/service.rs`: 14줄 변경
  - `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`: 646줄 변경
  - `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`: 5줄 변경
- **Whitespace / Conflict Marker 검증 (`git diff --check`)**: 종료 코드 `0` (공백 오류, conflict marker, EOF 누락 없음; Windows `core.autocrlf` 안내 경고만 출력).
- **비승인 영역 변경 여부**: `Cargo.toml`, `Cargo.lock`, SQLite migration/schema, `gantry-domain`, `gantry-adapters`, `apps/cli`, `apps/desktop` 변경 **0건**.

---

## 4. 6개 파일별 감사 결과

### 4.1 `apps/daemon/src/main.rs`
- **주요 변경**:
  - `static CONSOLE_SHUTDOWN_SIGNAL: ExternalStopSignal = ExternalStopSignal::new();` 도입 (`main.rs:18`).
  - Windows `SetConsoleCtrlHandler`에 5종 신호(`CTRL_C_EVENT`, `CTRL_BREAK_EVENT`, `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT`, `CTRL_SHUTDOWN_EVENT`) 등록 및 콜백 내부에서 `CONSOLE_SHUTDOWN_SIGNAL.notify()`만 호출하고 `1` 반환 (`main.rs:50-78`).
  - `PlatformApp::with_runtime(...).with_execution_mode("LocalEngineDaemon (Windows Named Pipe IPC)")` 설정 (`main.rs:152-160`).
  - `seed_runtime` 클로저 구성 후 `OwnedDaemonSession::boot_with_hooks(..., Some(&CONSOLE_SHUTDOWN_SIGNAL), Some(seed_runtime), open_runtime)` 전달 (`main.rs:172-200`).
  - `daemon_ready` JSON 마커를 `boot_with_hooks` 성공(= seed + `start_serving` + `Ready` 완료) 직후 `stdout` 출력 및 flush (`main.rs:217-229`).
  - `session.run_until_stopped_with_signal(Some(&CONSOLE_SHUTDOWN_SIGNAL))` 호출 (`main.rs:231-235`).
- **감사 판정**: **충족** (NB-01, NB-02, Thin Composition Root 계약 준수. 단, Windows 콘솔 신호 4종 미실행 한계는 §6 및 §13에 명시).

### 4.2 `crates/gantry-app/src/daemon/mod.rs`
- **주요 변경**:
  - `ShutdownPhase` (`Active`, `RequestAccepted`, `DrainCompleted`, `StoppedCleanly`, `FailedClosed`) 및 `ShutdownOutcome` (`RequestAccepted`, `DrainCompleted`, `StoppedCleanly`) 정의 (`mod.rs:106-120`).
  - `ExternalStopSignal` (`AtomicU64` 기반 `notify()`, `current_generation()`, `has_pending(u64)`) 구현 (`mod.rs:124-156`).
  - `AdmissionState` 단일 `Mutex`로 `daemon_state`, `in_flight_work`, `active_workers`, `shutdown_in_progress`, `active_shutdown_mode`, `shutdown_phase` 통합 (`mod.rs:188-200`) 및 `AdmittedWorkGuard` RAII 도입 (`mod.rs:212-239`).
  - `try_admit_work()` 구현 (`mod.rs:445-470`) 및 `request_shutdown()` 재작성 (`mod.rs:472-647`).
  - `SeedRuntimeFn` 타입 및 `boot_with_hooks()` Step 10.5(`seed_runtime`) 추가 (`mod.rs:661`, `778-1058`).
  - `check_idle_shutdown()` 및 `finish_stop_after_quiescence()`에서 `DrainCompleted -> cleanup_canonical -> cleanup_errors.is_empty() 시에만 StoppedCleanly` 적용 (`mod.rs:1112-1194`).
  - `process_control_event()` Drain 루프에서 `HeartbeatLost` / `FatalStorageFencing` 즉시 Fail-Closed 처리 및 `shutdown_for_tests()` 완전 삭제 (`mod.rs:1207-1377`).
  - `run_until_stopped_with_signal()` 및 `run_until_stopped_inner()`의 `consumed_gen = attempt_gen` 세대 소비 구현 (`mod.rs:1387-1457`).
  - `cleanup_canonical()`의 `cleanup_executed` 1회성 플래그 및 `Drop` 안전 가드 (`mod.rs:1459-1527`).
- **감사 판정**: **결함 발견 (`AUD-01` HIGH, `AUD-02` MEDIUM, `AUD-03`/`AUD-04` LOW)** — 특히 `mod.rs:622-625`의 무조건적 `Drain` 병합이 `RefuseIfBusy` / `check_idle_shutdown()` 롤백(`mod.rs:1169, 1263, 1272`)과 경합하여 승인된 `Drain` 요청을 유실시킴.

### 4.3 `crates/gantry-app/src/daemon/ports.rs`
- **주요 변경**:
  - `DaemonControlHandle` trait에 `fn shutdown_phase(&self) -> crate::daemon::ShutdownPhase;` (`ports.rs:101`) 및 `fn try_admit_work(&self) -> AppResult<crate::daemon::AdmittedWorkGuard>;` (`ports.rs:118`) 추가.
  - 문서 주석 보완 (`ports.rs:115-117`, `120-124`).
- **감사 판정**: **충족** (최소 포트 확장 계약 준수).

### 4.4 `crates/gantry-app/src/service.rs`
- **주요 변경** (`git diff HEAD -- crates/gantry-app/src/service.rs` 전수 확인):
  1. `PlatformApp` 구조체에 `execution_mode: String` 필드 추가 (`service.rs:421`) 및 기본 생성자들에서 `"EmbeddedLocalApp"` 초기화 (`service.rs:433`, `452`, `486`).
  2. `pub fn with_execution_mode(mut self, execution_mode: impl Into<String>) -> Self` 빌더 추가 (`service.rs:456-462`).
  3. `get_platform_info()`에서 `execution_mode: self.execution_mode.clone()` 반환 (`service.rs:1497`).
- **감사 판정**: **충족** (지시서 §2 승인된 정확히 3개 항목 외 변경 **0건**, 비즈니스 로직·스토리지·도메인 변경 없음).

### 4.5 `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
- **주요 변경**:
  - 기존 2개 통합 테스트의 `shutdown_for_tests()` 호출 제거 및 새 `ShutdownOutcome::RequestAccepted` / `ShutdownPhase` 계약 반영.
  - B-2.1 신규 통합 테스트 6개 추가 (`daemon_lifecycle_and_shutdown.rs:1780-2390`):
    1. `b2_1_boot_seed_readiness_ordering_and_cleanup_error_preservation`
    2. `b2_1_shutdown_outcomes_cleanup_failure_and_coalescing`
    3. `b2_1_admission_gate_concurrency_and_drain_handover`
    4. `b2_1_drain_timeout_generation_signal_retry_and_concurrent_stop`
    5. `b2_1_heartbeat_and_fencing_loss_during_drain_fail_closed`
    6. `b2_1_platform_app_execution_mode_builder`
- **감사 판정**: **부분 보완 필요 (`AUD-02` MEDIUM, `AUD-03` LOW)** — 핵심 시나리오는 광범위하게 검증하나, `b2_1_drain_timeout_generation_signal_retry_and_concurrent_stop`의 30ms sleep 의존성과 `RefuseIfBusy`/`check_idle_shutdown()` vs `Drain` 경합 테스트 부재(`AUD-01`) 확인.

### 4.6 `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`
- **주요 변경** (`git diff HEAD -- crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs` 전수 확인):
  - G03 테스트(`group_f_option_2a_unexpired_non_singleton_fails_closed_and_expired_recovers`, `mission_05_b1_startup_recovery.rs:377-386`)에서 `shutdown_for_tests()` 대신 `control.request_shutdown(ShutdownMode::RefuseIfBusy) == ShutdownOutcome::RequestAccepted`, `sess.run_until_stopped(None) == DaemonState::Stopped`, `assert!(sess.cleanup_errors().is_empty())`로 교체.
- **감사 판정**: **충족** (G03 구간 외 변경 0건, `WaitingApproval` / `Paused` DB 불변성 검증 완전 보존).

---

## 5. NB-01 Seed / Readiness 결과

`OwnedDaemonSession::boot_with_hooks()` (`crates/gantry-app/src/daemon/mod.rs:782-1058`) 및 `apps/daemon/src/main.rs:148-229`를 라인 단위로 추적한 결과:

1. **실제 실행 순서 검증**:
   - Step 1~3: OS Singleton 획득 (`mod.rs:804-836`)
   - Step 4: `transport.bind_endpoint(&boot_ctx)` (`mod.rs:845-859`)
   - Step 5: `open_runtime(&identity)` (`mod.rs:861-876`)
   - Step 6~7: DB Singleton claim + `attach_fence` (`mod.rs:878-929`)
   - Step 8: Heartbeat 스레드 기동 (`mod.rs:931-935`)
   - Step 9~10: `Recovering` 전이 및 `startup_recovery_sweep` (`mod.rs:937-971`)
   - Early Shutdown 체크 1 (`mod.rs:973-995`)
   - **Step 10.5**: `seed_runtime` 실행 (`mod.rs:997-1008`)
   - Early Shutdown 체크 2 (`mod.rs:1010-1032`)
   - **Step 11**: `transport.start_serving(control_arc)` (`mod.rs:1034-1044`)
   - **Step 12**: `control.set_state(DaemonState::Ready)` (`mod.rs:1046-1055`)
   - **Readiness 마커 출력**: `main.rs:217-229`에서 `boot_with_hooks`가 `Ok(session)`을 반환한 뒤에만 `daemon_ready` JSON 출력.
2. **Seed 실패 경로 검증 (`mod.rs:999-1007`)**:
   - `seed_fn()`이 `Err(err)`를 반환하면 `start_serving()` 및 `Ready` 전이를 호출하지 않고 즉시 `control.set_state(DaemonState::FailedClosed)` → `session.cleanup_canonical(DaemonState::FailedClosed)` 실행.
   - `BootFailure { state: FailedClosed, error: err, cleanup_errors: session.cleanup_errors.clone() }`를 반환하여 원본 `seed_err`와 `cleanup_errors`를 **모두 보존**함.
   - `cleanup_canonical` 시 `db_ownership == VerifiedOwned`, `current_state == FailedClosed`, `cleanup_errors.is_empty()`이므로 `allow_pre_ready_failed_release` (`mod.rs:1481-1489`)가 참이 되어 DB singleton을 in-place CAS 해제한 뒤 OS guard를 해제함.
3. **테스트 근거**: `b2_1_boot_seed_readiness_ordering_and_cleanup_error_preservation` (`daemon_lifecycle_and_shutdown.rs:1780-1921`)에서 정상 순서, seed 실패 시 `start_serving` 미호출 + 원본 오류/cleanup 오류 동시 보존, early shutdown 시 `EARLY_SHUTDOWN` 반환 및 `start_serving` 미호출 검증 확인.

**NB-01 판정**: **PASS**.

---

## 6. NB-02 Console Signal 결과

`apps/daemon/src/main.rs:18`, `50-83`, `101-111`, `197`, `231` 검증 결과:

1. **등록 신호 5종**: `CTRL_C_EVENT`, `CTRL_BREAK_EVENT`, `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT`, `CTRL_SHUTDOWN_EVENT` (`main.rs:59-60`).
2. **핸들러 내부 안전성 (`main.rs:57-66`)**:
   - 콜백 `ctrl_handler` 내부에서 실행하는 코드는 오직 `CONSOLE_SHUTDOWN_SIGNAL.notify()`(= `AtomicU64::fetch_add(1, Ordering::SeqCst)`, lock-free / wait-free) 및 `1` (`TRUE`) 반환뿐임.
   - Mutex 잠금, 메모리 할당, SQLite I/O, 로깅, 블로킹 작업이 일절 존재하지 않음.
3. **Boot 및 Runtime 일관 전달**:
   - 핸들러 등록(`main.rs:101`)이 `boot_with_hooks` 호출(`main.rs:188`)보다 먼저 수행됨.
   - 동일한 `static CONSOLE_SHUTDOWN_SIGNAL` 참조가 `boot_with_hooks` (`main.rs:197`, `EARLY_SHUTDOWN` 감지)와 `run_until_stopped_with_signal` (`main.rs:231`) 양쪽에 전달됨.
4. **OS 검증 범위 및 미실행 제한사항**:
   - `CTRL_BREAK_EVENT`: `crates/gantry-daemon/tests/daemon_multiprocess_windows.rs` (`group_h_multiprocess_windows_singleton_kill_takeover_and_ctrl_break`)에서 실제 멀티프로세스 `GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child_pid)`로 **PASS** 확인.
   - `CTRL_C_EVENT`, `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT`, `CTRL_SHUTDOWN_EVENT`: 코드 등록은 확인되었으나 비대화형 Windows 테스트 러너 제약으로 실제 OS 이벤트 전달 테스트는 **`NOT RUN`** 상태임(PASS로 승격하지 않음).

**NB-02 판정**: **PASS (코드 계약 충족; 4종 콘솔 이벤트 실제 OS 실행은 `NOT RUN` 명시)**.

---

## 7. NB-03 ExternalStopSignal 결과

`crates/gantry-app/src/daemon/mod.rs:124-156` 및 `1394-1457` 검증 결과:

1. **자료구조 (`mod.rs:124-156`)**:
   - `generation: AtomicU64` 단조 증가 카운터, `notify()`는 `fetch_add(1, Ordering::SeqCst) + 1`, `current_generation()`은 `load(Ordering::SeqCst)`, `has_pending(consumed)`는 `load(Ordering::SeqCst) > consumed`.
   - `u64` 단조 증가이므로 현실적 수명 내 wrap-around 우려 없음.
2. **세대 소비 정확성 (`mod.rs:1416-1433`)**:
   - `observed_gen = sig.current_generation()`이 `consumed_gen`보다 크면 `attempt_gen = observed_gen`으로 스냅샷을 저장한 뒤 `process_control_event(Shutdown(Drain { timeout_secs: 30 }))` 수행.
   - Drain이 타임아웃(`ABORT_SHUTDOWN_UNCERTAIN`)으로 `Ready`로 복귀한 경우에만 `consumed_gen = attempt_gen`으로 갱신 (`mod.rs:1431`).
   - **Stale 신호 무한 재처리 방지**: `gen == attempt_gen`인 기존 신호는 `consumed_gen == attempt_gen`이 되어 재처리되지 않음.
   - **신규 신호 유실 방지**: `observed_gen` 스냅샷 이후(Drain 진행 중 또는 타임아웃 정리 중) 도착한 모든 신규 신호는 `SeqCst` 전순서에 의해 `gen >= attempt_gen + 1 > consumed_gen`을 만족하므로 다음 루프 반복에서 반드시 관측됨.
   - **Wakeup 지연 상한**: `control_rx.recv_timeout(Duration::from_millis(100))` (`mod.rs:1435`)에 의해 최대 100ms 이내 재평가.
3. **한계 및 테스트 약점 (`AUD-02`)**:
   - `attempt_gen`을 Drain 진입 시점(`mod.rs:1419`)에 스냅샷하므로, Drain 진행 중 사용자가 Ctrl+C를 1회 더 누르면(`gen = 2`) 현재 진행 중인 Drain에 통합되지 않고 타임아웃 직후 2차 30s Drain을 1회 더 수행한다(유한하며 안전하지만, 타임아웃 직전 중복 신호의 의도적 병합 여부는 설계 선택지).
   - 실제 `run_until_stopped_with_signal` 루프 경로에서 타임아웃 정리 중 도착한 신규 신호를 통합 검증하는 테스트가 없으며(`daemon_lifecycle_and_shutdown.rs:2199-2208`은 `ExternalStopSignal` 메서드 단위 검증만 수행), 레거시 `run_until_stopped(Some(&AtomicBool))` 경로의 타임아웃 소비 테스트도 부재함.

**NB-03 판정**: **PASS (핵심 신호 보존·stale 소비 불변식 성립; `AUD-02` MEDIUM 테스트 보강 권고)**.

---

## 8. Shutdown Lifecycle 결과

`crates/gantry-app/src/daemon/mod.rs:106-120`, `304-330`, `1154-1194`, `1328-1375` 검증 결과:

1. **`RequestAccepted` vs `StoppedCleanly` 분리**:
   - `request_shutdown()` (`mod.rs:590, 644`)은 항상 `ShutdownOutcome::RequestAccepted`만 반환하며, 이 시점의 `ShutdownPhase`는 `RequestAccepted` (`mod.rs:578, 630`).
   - `StoppedCleanly`는 오직 `cleanup_canonical(DaemonState::Stopped)` 실행 후 `self.cleanup_errors.is_empty()`가 참일 때만 `control.set_state(DaemonState::Stopped)` (`mod.rs:318-321`, `1158-1160`, `1182-1184`)를 통해 설정됨.
2. **Cleanup 실패 시 Fail-Closed**:
   - `self.cleanup_errors`가 비어 있지 않으면 `StoppedCleanly` 및 `Stopped`로 절대 전이하지 않으며, `DaemonState::FailedClosed` + `ShutdownPhase::FailedClosed` + `last_shutdown_outcome = None`으로 전이함 (`mod.rs:1162-1166`, `1186-1193`).
   - `b2_1_shutdown_outcomes_cleanup_failure_and_coalescing` (`daemon_lifecycle_and_shutdown.rs:1924-2025`)에서 DB release 실패 및 OS guard release 실패 시 `FailedClosed` 전이와 `last_shutdown_outcome() == None` 검증 확인.
3. **Drain 타임아웃 / Quiescence 불확실 시 OQ-M05-02**:
   - `mod.rs:1331-1341`, `1362-1372`에서 강제 종료하지 않고 `DaemonState::Ready` + `ShutdownPhase::Active` 복귀 및 `transport.resume_ready()` 호출, `ABORT_SHUTDOWN_UNCERTAIN` 반환.
4. **식별된 미흡점 (`AUD-03`, `LOW`)**:
   - `ShutdownOutcome::DrainCompleted` 변형(`mod.rs:118`)은 프로덕션·테스트 코드 전체에서 단 한 번도 생성/반환되지 않는 미사용 변형임.
   - `ShutdownPhase::DrainCompleted` (`mod.rs:1156, 1180`)가 `cleanup_canonical` 실행 **중** 실제로 관측되는지 직접 단언하는 테스트가 없음.

**Shutdown Lifecycle 판정**: **PASS (핵심 안전성 불변식 성립; `AUD-03` LOW 개선 권고)**.

---

## 9. Admission Gate / Concurrency 결과

`crates/gantry-app/src/daemon/mod.rs:188-246`, `445-647`, `1112-1174`, `1207-1308`을 적대적으로 검토한 결과:

1. **단일 Mutex 원자성 (`AdmissionState`)**:
   - `try_admit_work()` (`mod.rs:445-470`)와 `request_shutdown()` (`mod.rs:534-581`, `602-633`) 및 `check_idle_shutdown()` (`mod.rs:1138-1150`)은 모두 `control.lock_admission()` 단일 뮤텍스 하에서 `daemon_state`, `in_flight_work`, `active_workers`, `shutdown_in_progress`를 원자적으로 검사/변경함.
   - 따라서 `Draining` 전이 직후 신규 작업이 수락되는 race나 `AdmittedWorkGuard` drop 후 `in_flight_work` 불일치(saturating_sub, `mod.rs:236`)는 차단됨.
   - `b2_1_admission_gate_concurrency_and_drain_handover` (`daemon_lifecycle_and_shutdown.rs:2028-2110`)에서 4 스레드 동시 `try_admit_work()` + `request_shutdown(Drain)` 경합 시 음수/누수 없음 검증 확인.
2. **치명적 동시성 결함 발견 — `AUD-01` (`HIGH`)**:
   - `request_shutdown(ShutdownMode::Drain { timeout_secs })` (`mod.rs:622-625`)가 `DaemonState::Draining` 상태를 만나면 **`adm.active_shutdown_mode`를 확인하지 않고 무조건 `Ok(ShutdownOutcome::RequestAccepted)`를 반환하며 `control_tx`로 `Drain` 이벤트를 보내지 않는다.**
   - 그러나 `DaemonState::Draining`은 `Drain` 모드뿐 아니라 두 가지 `RefuseIfBusy` 경로에서도 진입한다:
     1. **`check_idle_shutdown()` (`mod.rs:1146-1172`)**: `daemon_state = Draining`, `active_shutdown_mode = Some(RefuseIfBusy)`로 전이한 뒤 뮤텍스 밖에서 `control.check_quiescent()`(SQLite 조회)를 수행한다. 이 창(window) 동안 `request_shutdown(Drain)`이 호출되면 `Ok(RequestAccepted)`를 받고 종료되지만, 이어서 `check_quiescent()`가 활성 DB 락(또는 DB 오류)을 발견하면 `mod.rs:1169`가 `control.set_state(DaemonState::Ready)`로 롤백한다. 결과적으로 승인된 `Drain` 요청이 **영구 유실**된다.
     2. **`request_shutdown(RefuseIfBusy)` (`mod.rs:575-590`) → `process_control_event(RefuseIfBusy)` (`mod.rs:1260-1275`)**: 스레드 A의 `RefuseIfBusy`가 `Draining` 진입 후 이벤트를 큐에 넣은 상태에서, `process_control_event`의 `check_quiescent()`(`mod.rs:1260`) 전에 스레드 B가 `request_shutdown(Drain)`을 호출하면 `Ok(RequestAccepted)`만 받고 이벤트가 큐에 들어가지 않는다. 이후 `check_quiescent()`가 실패하면 `mod.rs:1263/1272`가 `Ready`로 롤백하여 스레드 B의 `Drain` 요청이 **영구 유실**된다.
3. **추가 경미 동시성 이슈 (`AUD-04`, `LOW`)**:
   - `check_idle_shutdown()` (`mod.rs:1119` vs `1138-1150`): `connected_clients()` 검사가 `admission` 락 획득 전에 1회만 수행되어 락 내부에서 재검증되지 않음(B-2.1에서는 `NoopTransportHook`으로 클라이언트가 0명이므로 실영향 없으나 B-2.2/B-2.3 파이프 리스너 연결 시 강화 필요).
   - `request_shutdown()` (`mod.rs:575-590, 627-644`): `control_tx.send(...)` 실패 시 이미 변경한 `Draining` 상태를 롤백하지 않음.
   - `process_control_event(Drain)` (`mod.rs:1296-1298`): 선행 `Drain { timeout_secs: 10 }` 요청이 큐에 대기 중일 때 `ExternalStopSignal`이 먼저 `Drain { timeout_secs: 30 }`으로 진입하면 `active_shutdown_mode`가 30초로 덮어써짐.

**Admission Gate / Concurrency 판정**: **FAIL (`AUD-01` HIGH 동시성 요청 유실 결함)**.

---

## 10. Heartbeat / Fencing / Canonical Cleanup 결과

`crates/gantry-app/src/daemon/mod.rs:1196-1205`, `1316-1325`, `1342-1359`, `1459-1527` 검증 결과:

1. **Drain 중 HeartbeatLost / FatalStorageFencing 즉시 Fail-Closed**:
   - Drain 루프 상단(`mod.rs:1316-1326`)과 폴링 대기(`mod.rs:1342-1359`) 모두 `HeartbeatLost` / `FatalStorageFencing` 수신 시 즉시 `handle_fatal_control_event(reason)` (`mod.rs:1196-1205`)을 호출함.
   - `handle_fatal_control_event`는 `self.db_ownership = DbSingletonOwnership::LostOrUncertain`, `self.cleanup_errors.push(reason)`, `control.set_state(DaemonState::FailedClosed)`, `self.cleanup_canonical(DaemonState::FailedClosed)`를 실행함.
   - `cleanup_canonical` (`mod.rs:1474-1505`)에서 `db_ownership == LostOrUncertain`이므로 `allow_db_release == false && allow_pre_ready_failed_release == false`가 되어 **타 소유자 DB singleton 행을 절대 건드리지 않고** OS guard만 해제함.
2. **Canonical Cleanup 순서 및 1회성 (`mod.rs:1459-1527`)**:
   - `if self.cleanup_executed { return; } self.cleanup_executed = true;` (`mod.rs:1460-1463`) 및 `Drop`의 `!self.cleanup_executed` 가드 (`mod.rs:1519`)로 중복 정리 차단.
   - 순서: `1. transport.stop_and_cleanup()` → `2. heartbeat.stop_and_join()` → `3. 조건부 DB singleton in-place CAS release` → `4-5. os_guard.release()`.
3. **테스트 근거**: `b2_1_heartbeat_and_fencing_loss_during_drain_fail_closed` (`daemon_lifecycle_and_shutdown.rs:2213-2361`)에서 `HeartbeatLost` 및 `FatalStorageFencing` 발생 시 즉시 `FailedClosed`, DB release 미호출(0회), OS guard 해제(1회), `Drop` 후에도 중복 호출 없음 검증 확인.

**Heartbeat / Fencing / Canonical Cleanup 판정**: **PASS**.

---

## 11. OBS-05 결과

전체 워크스페이스(`crates/`, `apps/`, `docs/`)에 대해 `shutdown_for_tests` 문자열을 전수 검색한 결과:

- **`crates/` (프로덕션 코드, 공개 API, 테스트 코드)**: **0건**
- **`apps/` (daemon, cli, desktop)**: **0건**
- **`docs/`**: `docs/missions/MISSION-05/` 설계·작업 지시서 문서 내 이력/요구사항 기술 8건만 존재

**OBS-05 판정**: **PASS** (`shutdown_for_tests` 프로덕션·API·테스트 전역 완전 제거 확인).

---

## 12. G03 테스트 계약 결과

`crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs:377-386`의 실제 diff 검토 결과:

- 기존 `sess.shutdown_for_tests()` 호출이 다음 표준 종료 계약으로 정확히 대체됨:
  - `control.request_shutdown(ShutdownMode::RefuseIfBusy)` → `ShutdownOutcome::RequestAccepted` 단언 (`L380-383`)
  - `sess.run_until_stopped(None)` → `DaemonState::Stopped` 단언 (`L384`)
  - `assert!(sess.cleanup_errors().is_empty())` 단언 (`L385`)
- `WaitingApproval` 및 `Paused` 상태에 대한 기존 DB 보존 단언과 G03 외 테스트 코드는 단 1줄도 훼손되지 않음.
- 독립 실행 `cargo test -p gantry-storage --test mission_05_b1_startup_recovery --offline` 결과 2/2 PASS.

**G03 테스트 계약 판정**: **PASS**.

---

## 13. 테스트 및 빌드 독립 검증 결과

감사자 본인이 7개 검증 명령을 순차 독립 실행한 결과(Windows AppContainer 샌드박스에서 Cargo lockfile 접근 시 `os error 5`가 발생하여 `cargo test`/`clippy`/`build`는 호스트 실행, `cargo fmt --check` 및 `git diff --check`는 샌드박스 실행; 모든 명령 실행 후 Working Tree 무변경 재확인):

| # | 검증 명령 | 종료 코드 | 실제 관찰 결과 |
|---|-----------|-----------|----------------|
| 1 | `cargo fmt --all -- --check` | `0` | 포맷 위반 0건 |
| 2 | `cargo test -p gantry-app --test daemon_lifecycle_and_shutdown --offline` | `0` | **8 passed**, 0 failed, 0 ignored (3.07s) |
| 3 | `cargo test -p gantry-storage --test mission_05_b1_startup_recovery --offline` | `0` | **2 passed**, 0 failed, 0 ignored (0.42s) |
| 4 | `cargo test --workspace --offline` | `0` | **91 unit/integration + 8 doc-tests = 99 passed**, 0 failed, 0 ignored *(아래 집계 상세 참조)* |
| 5 | `cargo clippy --workspace --all-targets --offline -- -D warnings` | `0` | 경고 0건, 오류 0건 (1.13s) |
| 6 | `cargo build -p gantry-daemon -p gantry-cli -p gantry-desktop --offline` | `0` | 3개 바이너리 모두 정상 빌드 (0.93s) |
| 7 | `git diff --check` | `0` | 공백/충돌 마커 오류 0건 |

### 워크스페이스 테스트 바이너리별 정확한 집계 (`cargo test --workspace --offline`)
- `gantry-adapters` unit: `5` / `daemon_identity_and_os_singleton`: `8` *(주: 실행 도중 자식 프로세스가 `os_singleton_child_entrypoint_helper`를 `--exact`로 재호출하며 stdout에 `running 1 test ... 1 passed; 7 filtered out`이 중첩 출력되나, 이 함수는 이미 `8`건에 포함된 동일 테스트이므로 독립 테스트 총수는 99건이며 100건이 아님 — `AUD-05`)*
- `gantry-app` unit: `1` / `daemon_lifecycle_and_shutdown`: `8` / doc-tests: `8`
- `gantry-cli` unit: `0` / `cli_smoke`: `4`
- `gantry-daemon` unit: `0` / `daemon_multiprocess_windows`: `1`
- `gantry-desktop` lib unit: `1` / bin unit: `0`
- `gantry-domain` unit: `10`
- `gantry-graph` unit: `7`
- `gantry-harness` unit: `5`
- `gantry-loop` unit: `4`
- `gantry-storage` unit: `0` / `mission_02_governance`: `4` / `mission_03_runtime`: `7` / `mission_04_loop`: `13` / `mission_05_b1_singleton_storage`: `5` / `mission_05_b1_startup_recovery`: `2` / `schema_foundation`: `6`
- **합계**: 단위·통합 **91건** + Doc-test **8건** = **총 99건 PASS, 0건 FAIL, 0건 IGNORED**.

### 미실행(`NOT RUN`) OS 검증 항목
- `CTRL_C_EVENT`, `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT`, `CTRL_SHUTDOWN_EVENT`에 대한 실제 Windows OS 이벤트 주입 및 프로세스 종료 검증: **`NOT RUN`** (코드 등록만 검증됨).

### 테스트 실행 후 Working Tree 안전성 검증
- 모든 테스트/빌드 완료 후 `git status --short --untracked-files=all`, `git diff --name-status HEAD`, `git diff --cached --name-status`, `git rev-parse HEAD` 재확인 결과: 변경 파일 6개, Staged 0건, HEAD `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`로 감사 시작 시점과 100% 동일.

---

## 14. 발견 사항 목록

### Finding `AUD-01`
- **Finding ID**: `AUD-01`
- **Severity**: `HIGH`
- **관련 파일**: `crates/gantry-app/src/daemon/mod.rs`
- **라인 번호**: `575-590`, `622-625`, `1138-1173`, `1260-1275`
- **재현 조건**:
  - **경로 A (`--mode auto` idle 체크 경합)**: `check_idle_shutdown()`가 `L1146-1149`에서 `daemon_state = Draining`, `active_shutdown_mode = Some(RefuseIfBusy)`를 설정하고 `L1154`의 `control.check_quiescent()`(SQLite 락 조회)를 실행하는 창 동안, 다른 스레드(또는 추후 IPC 클라이언트)가 `control.request_shutdown(ShutdownMode::Drain { timeout_secs: 30 })`를 호출하고, 직후 `check_quiescent()`가 활성 non-singleton DB 락 또는 일시적 DB 오류를 관측하는 경우.
  - **경로 B (`RefuseIfBusy` vs `Drain` 경합)**: 스레드 A가 `request_shutdown(RefuseIfBusy)`로 `L575-578`에서 `Draining` + `active_shutdown_mode = Some(RefuseIfBusy)`를 설정하고 `Shutdown(RefuseIfBusy)` 이벤트를 전송한 뒤, 메인 루프가 `L1260`의 `check_quiescent()`를 완료하기 전에 스레드 B가 `request_shutdown(Drain { timeout_secs: 30 })`를 호출하고, `L1260`이 활성 DB 락 또는 오류를 관측하여 `L1263`/`L1272`에서 `Ready`로 롤백하는 경우.
- **실제 동작**: `request_shutdown(Drain)`의 `L622-625`가 `adm.active_shutdown_mode`를 검사하지 않고 `DaemonState::Draining => return Ok(ShutdownOutcome::RequestAccepted)`로 즉시 반환하며 `DaemonControlEvent::Shutdown(Drain { timeout_secs })`를 `control_tx`로 전송하지 않는다. 이어서 `check_idle_shutdown()` (`L1169`) 또는 `process_control_event(RefuseIfBusy)` (`L1263`/`L1272`)가 `control.set_state(DaemonState::Ready)`를 호출하면서 `shutdown_in_progress = false`, `active_shutdown_mode = None`, `shutdown_phase = Active`로 초기화한다.
- **기대 동작**: `request_shutdown(Drain)`이 `Ok(ShutdownOutcome::RequestAccepted)`를 반환했다면 해당 `Drain` 종료 절차는 절대로 `RefuseIfBusy` 또는 idle 체크의 롤백으로 인해 유실되지 않고 실제로 실행되어야 한다(또는 `RefuseIfBusy` 진행 중에는 `Drain`으로 안전하게 승격·큐잉되고 `RefuseIfBusy`/idle 롤백이 승격된 `Drain`을 덮어쓰지 않아야 한다).
- **근거**:
  - `mod.rs:622-625`: `DaemonState::Draining => { return Ok(ShutdownOutcome::RequestAccepted); }` (`active_shutdown_mode` 미확인, `control_tx.send` 생략).
  - `mod.rs:1146-1149, 1168-1171`: `check_idle_shutdown`이 `Draining` + `RefuseIfBusy` 설정 후 실패 시 무조건 `control.set_state(DaemonState::Ready)` 호출.
  - `mod.rs:575-578, 1260-1274`: `RefuseIfBusy`가 `Draining` 설정 후 `check_quiescent()` 실패 시 무조건 `control.set_state(DaemonState::Ready)` 호출.
  - `mod.rs:308-312`: `set_state(DaemonState::Ready)`가 `shutdown_in_progress`, `active_shutdown_mode`, `shutdown_phase`를 모두 초기화.
- **영향**: 호출자가 `Ok(ShutdownOutcome::RequestAccepted)`를 받고 정상 Drain이 진행 중이라고 믿었음에도 데몬이 `Ready`로 되돌아가 종료되지 않는 **무음 종료 요청 유실(Silent Shutdown Request Loss)** 발생. Phase B-2.2/B-2.3에서 Named Pipe RPC 핸들러가 동시 `request_shutdown`을 호출할 때 실운영 장애로 직결됨.
- **최소 수정 제안**:
  1. `mod.rs:622-625`: `matches!(adm.active_shutdown_mode, Some(ShutdownMode::Drain { .. }))`일 때만 전송 없이 `Ok(ShutdownOutcome::RequestAccepted)`로 병합하고, `Some(ShutdownMode::RefuseIfBusy)`(또는 `None`)이면 `adm.active_shutdown_mode = Some(ShutdownMode::Drain { timeout_secs })`로 승격한 뒤 `L635-643`으로 fall-through하여 `DaemonControlEvent::Shutdown(Drain { timeout_secs })`를 전송.
  2. `mod.rs:1168-1171` 및 `1262-1274`: 롤백 전 `admission` 락 하에서 `adm.active_shutdown_mode == Some(ShutdownMode::RefuseIfBusy)`인 경우에만 `Ready`로 복귀시키고, 이미 `Drain`으로 승격된 경우 `Ready`로 롤백하지 않고(또한 `resume_ready()` 호출하지 않고) 큐에 들어간 `Drain` 이벤트가 즉시 실행되도록 위임.
  3. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`에 `check_idle_shutdown()`/`RefuseIfBusy` 롤백 경합 중 `request_shutdown(Drain)` 승격·실행 회귀 테스트 1건 추가.
- **후속 Slice 영향**: Phase B-2.2/B-2.3 Named Pipe IPC에서 다중 클라이언트가 `daemon stop --drain`과 `--mode auto` idle 체크 또는 `RefuseIfBusy`와 동시에 경합할 때 필수 안전성 기반이 됨.

### Finding `AUD-02`
- **Finding ID**: `AUD-02`
- **Severity**: `MEDIUM`
- **관련 파일**: `crates/gantry-app/src/daemon/mod.rs`, `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
- **라인 번호**: `mod.rs:1402-1433`, `daemon_lifecycle_and_shutdown.rs:2164-2209`
- **재현 조건**:
  1. `b2_1_drain_timeout_generation_signal_retry_and_concurrent_stop` 실행 시 `L2181`의 `thread::sleep(Duration::from_millis(30))`에 의존하여 백그라운드 스레드의 Drain 진입 타이밍을 가정함.
  2. 또한 `mod.rs:1419`에서 `attempt_gen = observed_gen`을 Drain 진입 시점에 고정하므로, 30초 Drain 진행 중 사용자가 추가 `Ctrl+C`를 입력(`gen = 2`)한 뒤 첫 Drain이 타임아웃되면 `consumed_gen = 1`만 소비되어 즉시 2차 30초 Drain이 연쇄 실행됨.
  3. 타임아웃 정리 중 신규 신호 도착 시나리오(`L2199-2208`)가 `run_until_stopped_with_signal` 루프가 아닌 `ExternalStopSignal` 단독 단위 호출로만 검증되며, 레거시 `run_until_stopped(Some(&AtomicBool))` 경로의 타임아웃 소비 테스트가 없음.
- **실제 동작**: 부하가 높은 CI/Windows 호스트에서 30ms sleep이 Drain 진입 전 깨어나면 테스트가 flaky할 여지가 있으며, 실제 메인 루프 경유 타임아웃 직후 신규 신호 보존 및 레거시 `AtomicBool` 경로가 통합 테스트로 직접 증명되지 않음.
- **기대 동작**: sleep 대신 상태 폴링(`DaemonState::Draining` 관측) 또는 동기화 배리어로 결정론적 타이밍을 보장하고, `run_until_stopped_with_signal` 실제 루프 경로에서 타임아웃 정리 중 신규 신호 보존과 레거시 `AtomicBool` 경로까지 검증.
- **근거**: `daemon_lifecycle_and_shutdown.rs:2181` (`thread::sleep(Duration::from_millis(30))`), `2199-2208` (`ExternalStopSignal` 직접 메서드 호출), `mod.rs:1402-1414` (레거시 `AtomicBool` 분기).
- **영향**: 신호 유실이나 무한 루프는 발생하지 않으나, 테스트 결정성 저하 및 일부 분기 커버리지 공백 존재.
- **최소 수정 제안**: `L2181` sleep을 `wait_until(|| control.state() == DaemonState::Draining)` 폴링으로 교체하고, `transport.resume_ready()` 훅에서 `signal.notify()`를 주입해 `run_until_stopped_with_signal`이 타임아웃 정리 중 도착한 신호로 즉시 재시도함을 통합 검증하며, `AtomicBool` 타임아웃 소비 케이스 1건 보강.
- **후속 Slice 영향**: Phase B-2.2/B-2.3 이후 CI 안정성 및 신호 처리 회귀 방지 강화.

### Finding `AUD-03`
- **Finding ID**: `AUD-03`
- **Severity**: `LOW`
- **관련 파일**: `crates/gantry-app/src/daemon/mod.rs`, `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
- **라인 번호**: `mod.rs:116-120`, `1156`, `1180`, `daemon_lifecycle_and_shutdown.rs:1924-1969`
- **재현 조건**: 코드베이스 전체에서 `ShutdownOutcome::DrainCompleted` 검색 및 `ShutdownPhase::DrainCompleted` 테스트 관측 지점 확인.
- **실제 동작**: `ShutdownOutcome::DrainCompleted` enum 변형(`mod.rs:118`)은 어디에서도 생성/반환되지 않으며, `ShutdownPhase::DrainCompleted` (`mod.rs:1156, 1180`)는 `cleanup_canonical` 직전에 설정되지만 cleanup 콜백 내부에서 해당 중간 상태가 실제로 관측되는지 테스트에서 직접 단언하지 않음.
- **기대 동작**: `ShutdownOutcome::DrainCompleted`의 실제 사용 시점(예: B-2.3 IPC 프로토콜 이벤트)을 명시적 문서화하거나 불필요 시 정리하고, `stop_and_cleanup` 훅 내에서 `control.shutdown_phase() == ShutdownPhase::DrainCompleted`를 직접 단언해 `DrainCompleted -> cleanup -> StoppedCleanly` 순서를 테스트로 고정.
- **근거**: `crates/` 및 `apps/` 전역 검색 결과 `ShutdownOutcome::DrainCompleted` 참조는 정의(`mod.rs:118`) 1건뿐.
- **영향**: 런타임 안전성 결함은 없으나, API 계약과 테스트 관측성 간의 사소한 불일치 존재.
- **최소 수정 제안**: `b2_1_shutdown_outcomes_cleanup_failure_and_coalescing`의 mock transport `stop_and_cleanup` 훅에서 `control.shutdown_phase() == ShutdownPhase::DrainCompleted` 기록/단언 추가; `ShutdownOutcome::DrainCompleted`는 B-2.3 프로토콜 응답 매핑 예정임을 doc comment로 명시하거나 미사용 시 정리.
- **후속 Slice 영향**: Phase B-2.3 IPC 종료 응답 스키마 설계 시 `ShutdownOutcome` 매핑 명확화.

### Finding `AUD-04`
- **Finding ID**: `AUD-04`
- **Severity**: `LOW`
- **관련 파일**: `crates/gantry-app/src/daemon/mod.rs`
- **라인 번호**: `575-590`, `627-644`, `1119-1150`, `1296-1298`
- **재현 조건**:
  1. `check_idle_shutdown()`가 `L1119`에서 `connected_clients() == 0`을 확인한 직후, `L1138`에서 `admission` 락을 잡기 전 `record_client_connected()`가 호출되는 경우.
  2. `OwnedDaemonSession`이 드롭되어 `control_rx`가 닫힌 뒤 `request_shutdown()`이 호출되어 `L585`/`L637` `control_tx.send`가 `Err`를 반환하는 경우.
  3. `request_shutdown(Drain { timeout_secs: 10 })`가 큐에 들어간 직후 `ExternalStopSignal`이 `process_control_event(Drain { timeout_secs: 30 })`을 먼저 실행해 `L1297`이 `active_shutdown_mode`를 30초로 덮어쓰는 경우.
- **실제 동작**:
  1. `L1138-1150`에서 `connected_clients() == 0`을 재확인하지 않고 `Draining`에 진입함.
  2. `send` 실패 시 `adm.daemon_state`가 `Draining`에 남음(단, 이미 세션이 드롭된 상황).
  3. `L1297`이 선행 `Drain`의 `timeout_secs`를 덮어씀.
- **기대 동작**: `check_idle_shutdown()`의 `admission` 임계 구역 내부에서 `connected_clients() == 0`을 재확인하고, `control_tx.send` 실패 시 상태를 롤백하며, `process_control_event(Drain)`가 기존 `Drain` timeout과 충돌할 때의 우선순위를 명시.
- **근거**: `mod.rs:1119` vs `1138-1150`, `mod.rs:575-590`, `mod.rs:627-644`, `mod.rs:1296-1298`.
- **영향**: B-2.1에서는 `NoopTransportHook`으로 인해 실운영 영향이 극히 제한적이나, B-2.2/B-2.3 Named Pipe 클라이언트 연결 도입 시 idle auto-shutdown이 막 연결된 클라이언트를 끊는 TOCTOU로 확대될 수 있음.
- **최소 수정 제안**: `L1139` 조건에 `|| control.connected_clients() > 0` 추가; `send` 실패 시 `admission` 롤백 처리.
- **후속 Slice 영향**: Phase B-2.2/B-2.3 클라이언트 연결 추적(`record_client_connected`) 활성화 전 보강 권장.

### Finding `AUD-05`
- **Finding ID**: `AUD-05`
- **Severity**: `OBSERVATION`
- **관련 파일**: `crates/gantry-adapters/tests/daemon_identity_and_os_singleton.rs`, `apps/daemon/src/main.rs`, `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`
- **라인 번호**: `daemon_identity_and_os_singleton.rs:26-30, 113-130`, `main.rs:57-66`
- **재현 조건**: `cargo test --workspace --offline` 실행 출력 검토 및 감사 시작 시점 `git status --short --untracked-files=all` 비교.
- **실제 동작**:
  1. `daemon_identity_and_os_singleton` 실행 시 내부 자식 프로세스가 `os_singleton_child_entrypoint_helper`를 `--exact`로 실행하며 `running 1 test ... 1 passed; 7 filtered out`을 stdout에 출력함(이미 8건에 포함된 동일 함수의 재실행이므로 총 테스트 수는 99건).
  2. 감사 시작 시점 Untracked 문서는 기존 구현 보고서의 2개가 아니라 4개였음(이후 추가된 감사 지시서 + 감사 보고서 초안).
  3. Windows 콘솔 이벤트 5종 중 `CTRL_BREAK_EVENT`만 실제 멀티프로세스 테스트로 검증되었으며, 나머지 4종(`CTRL_C`, `CTRL_CLOSE`, `CTRL_LOGOFF`, `CTRL_SHUTDOWN`)은 `NOT RUN`.
- **기대 동작**: 보고서 및 거버넌스 기록에서 총 테스트 수(91 + 8 = 99), Untracked 문서 현황, `NOT RUN` OS 이벤트 범위를 과장 없이 정확히 구분해 기록.
- **근거**: §2 Git 상태 출력 및 §13 `cargo test --workspace --offline` 바이너리별 전수 집계.
- **영향**: 코드 결함은 아니며 감사 추적성 및 증거 정확성 제고 항목.
- **최소 수정 제안**: 코드 변경 불필요; 본 감사 보고서에 정확한 수치와 `NOT RUN` 상태를 명시 완료.
- **후속 Slice 영향**: Phase B-2.2/B-2.3 이후 Windows 통합 검증 시 대화형 콘솔 수동/자동 검증 체크리스트에 4종 이벤트 포함 권장.

---

## 15. 승인 범위 준수 여부

| 항목 | 승인 기준 | 감사 확인 결과 | 판정 |
|------|-----------|----------------|------|
| 수정 파일 목록 | 정확히 6개 승인 파일만 수정 | `git diff --name-status HEAD` 정확히 6개 일치 | **PASS** |
| `service.rs` 제한 | `execution_mode` 필드, `with_execution_mode()`, `get_platform_info()` 3개만 | diff 전수 확인 결과 정확히 3개 항목만 변경 | **PASS** |
| `mission_05_b1_startup_recovery.rs` 제한 | G03 `shutdown_for_tests()` 교체 구간만 | `L377-386` 1개 블록만 변경, 기존 단언 보존 | **PASS** |
| 신규 소스/테스트 파일 생성 | 금지 | 0건 | **PASS** |
| Cargo / Migration / Schema 변경 | 금지 | 0건 | **PASS** |
| Git Stage / Commit / Push | 금지 | Staged 0건, HEAD `0789f1dd...` 불변 | **PASS** |

---

## 16. 잔여 위험 및 후속 Slice

1. **즉시 해소 필수 (B-2.1 Commit/Push 이전)**:
   - **`AUD-01` (`HIGH`)**: `crates/gantry-app/src/daemon/mod.rs:622-625`, `1168-1171`, `1262-1274`에서 `RefuseIfBusy` / `check_idle_shutdown()`과 `request_shutdown(Drain)` 경합 시 승인된 `Drain` 요청이 유실되지 않도록 승격·큐잉 및 롤백 가드 보강 + 회귀 테스트 추가.
2. **권장 보강 (B-2.1 재작업 시 함께 처리 가능 또는 B-2.2 이월)**:
   - **`AUD-02` (`MEDIUM`)**: `b2_1_drain_timeout_generation_signal_retry_and_concurrent_stop`의 30ms sleep 제거(상태 폴링 치환) 및 실제 `run_until_stopped_with_signal` 타임아웃 정리 중 신규 신호 보존 + 레거시 `AtomicBool` 타임아웃 소비 테스트 보강.
   - **`AUD-03` (`LOW`)**: `ShutdownPhase::DrainCompleted`의 cleanup 콜백 내 직접 관측 테스트 및 `ShutdownOutcome::DrainCompleted` 용도 명확화.
   - **`AUD-04` (`LOW`)**: `check_idle_shutdown()`의 `admission` 락 내 `connected_clients() == 0` 재검증(Phase B-2.2/B-2.3 Named Pipe 클라이언트 연결 전 필수) 및 `control_tx.send` 실패 시 롤백.
3. **Phase B-2.2 / B-2.3 연계 사항**:
   - Windows 콘솔 이벤트 4종(`CTRL_C`, `CTRL_CLOSE`, `CTRL_LOGOFF`, `CTRL_SHUTDOWN`)은 현재 `NOT RUN`이므로 수동/전용 Windows 콘솔 검증 체크리스트로 추적 필요.
   - Named Pipe 리스너 구현(B-2.2) 및 Handshake/Session/RPC(B-2.3) 진입 시, `AUD-01`과 `AUD-04`가 해결된 상태에서 다중 클라이언트 동시 요청/종료 경합을 통합 테스트해야 함.

---

## 17. 최종 판정

### 최종 판정: **`BLOCKED`**

- **판정 근거 (지시서 §14 기준)**:
  - NB-01, NB-02, NB-03, OBS-05, Heartbeat/Fencing Fail-Closed, G03 계약, 6개 파일 승인 범위, 포맷·99개 테스트·Clippy·빌드는 모두 독립적으로 통과하였다.
  - 그러나 **`AUD-01` (`HIGH`)** — `request_shutdown(Drain)`이 `check_idle_shutdown()` 또는 `request_shutdown(RefuseIfBusy)`의 `Draining` 구간과 경합할 때 `Ok(ShutdownOutcome::RequestAccepted)`를 반환하고도 `Drain` 이벤트를 큐잉하지 않아 직후 롤백으로 **승인된 Drain 종료 요청이 무음 유실되는 동시성 결함**이 `crates/gantry-app/src/daemon/mod.rs:622-625, 1138-1173, 1260-1275`에서 확인되었다.
  - 지시서 §14는 `PASS` / `PASS_WITH_NON_BLOCKING_RISKS` 조건으로 **"Blocker 및 High 없음"**을 명시하고 있으며, **"동시성 또는 fencing 안전성 문제"** 및 요청/신호 유실을 **`BLOCKED`** 사유로 규정한다.
- **Commit / Push 권고**: **보류 (DO NOT COMMIT / DO NOT PUSH)**.
- **차단 해제(Unblock) 최소 조건**:
  1. `AUD-01` 수정 승인 후 `crates/gantry-app/src/daemon/mod.rs`의 `Drain` 병합/승격 및 `RefuseIfBusy`/idle 롤백 가드 수정(약 15~20줄).
  2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`에 `RefuseIfBusy`/idle 롤백 vs `request_shutdown(Drain)` 경합 회귀 테스트 추가(가능하면 `AUD-02` sleep 제거 및 `AUD-04` `connected_clients` 재검증도 함께 정리).
  3. 대상 테스트·워크스페이스 테스트·Clippy·빌드 재검증 및 짧은 재감사 후 Commit/Push 승인.
