# Mission 05 — Phase B-2.1 AUD-01 READ-ONLY Design Review

- **작업 대상**: Mission 05 — Phase B-2.1 독립 감사 Finding `AUD-01` (`HIGH` — Shutdown Request Loss Race)
- **기준 작업 지시서**: `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW-WORK-ORDER.md`
- **작업 모드**: STRICT READ-ONLY / DESIGN ONLY (소스·테스트·타 문서 무수정, Cargo 미실행, Git 쓰기/Stage/Commit/Push 미수행)
- **저장소 / 브랜치 / 기준 HEAD**: `C:\projects_ai\gantry` / `master` / `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- **최종 판정**: **`READY_FOR_IMPLEMENTATION`** *(설계 완료 판정이며 구현 승인을 의미하지 않음)*

---

## 1. 감사 개요 및 시작 Git 상태

본 문서는 Mission 05 Phase B-2.1 독립 구현 감사(`docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`)에서 `HIGH`로 판정된 **`AUD-01` 동시성 종료 요청 유실 결함**을 현재 Working Tree 실제 소스(`git diff HEAD`) 기준으로 재검증하고, 모든 안전성 불변식(`INV-01`~`INV-07`)을 충족하는 최소 위험 수정 설계 및 결정론적 회귀 테스트 계약(`TEST-01`~`TEST-05`)을 확정한다.

### 시작 시점 Read-Only Git Preflight 결과

- **Branch (`git branch --show-current`)**: `master`
- **Current HEAD (`git rev-parse HEAD`)**: `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` (기준 HEAD 일치)
- **Staged 변경 (`git diff --cached --name-status`)**: 없음 (0건)
- **Diff 무결성 (`git diff --check`)**: 종료 코드 `0` (공백 오류·충돌 마커 없음; Windows LF/CRLF 경고만 출력)
- **Tracked Modified 파일 (`git diff --name-status HEAD`)**: 승인된 정확히 6개 파일만 존재
  1. `M apps/daemon/src/main.rs`
  2. `M crates/gantry-app/src/daemon/mod.rs`
  3. `M crates/gantry-app/src/daemon/ports.rs`
  4. `M crates/gantry-app/src/service.rs`
  5. `M crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
  6. `M crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`
- **기존 Untracked 문서 (`git status --short --untracked-files=all`)**: 5개 모두 `docs/missions/MISSION-05/` 하위 거버넌스 문서(수정·삭제·이동 없음)
  1. `MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW-WORK-ORDER.md`
  2. `MISSION-05-PHASE-B-2.1-IMPLEMENTATION-WORK-ORDER.md`
  3. `MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT-WORK-ORDER.md`
  4. `MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`
  5. `phase-b-2-read-only-design-audit.md`

---

## 2. AUD-01 원인 재검증

현재 Working Tree의 `crates/gantry-app/src/daemon/mod.rs`를 직접 추적한 결과, `AUD-01` 결함은 실제 코드에 존재하며 아래 세 가지 구조적 원인이 결합되어 발생함을 재확인하였다.

1. **Mode 미확인 무조건 Coalescing (`mod.rs:622-625`)**:
   - `DaemonControlRef::request_shutdown(ShutdownMode::Drain { timeout_secs })` (`mod.rs:592-645`)는 `adm.daemon_state == DaemonState::Draining` 분기(`L622-625`)에서 `adm.active_shutdown_mode`를 검사하지 않고 즉시 `return Ok(ShutdownOutcome::RequestAccepted);`를 반환한다.
   - 이 분기에서는 `active_shutdown_mode`를 `Drain`으로 승격하지도 않고, `self.inner.control_tx.send(DaemonControlEvent::Shutdown(Drain { timeout_secs }))`도 실행하지 않는다.
2. **임시 `Draining` 상태의 `RefuseIfBusy` / `Idle` 경로와 무조건적 `Ready` 롤백 (`mod.rs:1146-1172`, `575-590`, `1260-1275`)**:
   - `DaemonState::Draining`은 실제 `Drain`뿐 아니라 `check_idle_shutdown()` (`L1146-1149`)과 `request_shutdown(RefuseIfBusy)` (`L575-578`) / `process_control_event(RefuseIfBusy)` (`L1232-1235`)에서도 Admission Gate를 닫기 위한 임시 상태로 사용된다.
   - 이후 뮤텍스 외부에서 수행하는 `control.check_quiescent()` (`L1154`, `L1260`)가 활성 non-singleton DB 락(`Ok(Err(_))`) 또는 스토리지 오류(`Err(_)`)를 만나면, `check_idle_shutdown()` (`L1169`)과 `process_control_event(RefuseIfBusy)` (`L1263`, `L1272`)는 현재 `active_shutdown_mode`나 attempt 변화 여부를 검사하지 않고 무조건 `control.set_state(DaemonState::Ready)`를 호출한다.
   - `set_state(DaemonState::Ready)` (`mod.rs:308-312`)는 `shutdown_phase = Active`, `shutdown_in_progress = false`, `active_shutdown_mode = None`을 무조건 초기화한다.
3. **상태 변경과 채널 Enqueue 분리 (`mod.rs:575-590`, `627-644`)**:
   - 현재 `request_shutdown(RefuseIfBusy)` (`L575-589`)과 `request_shutdown(Drain)` (`L627-644`) 모두 `admission` 뮤텍스 안에서 `adm.daemon_state = DaemonState::Draining`으로 변경한 뒤 뮤텍스를 해제(`L581`, `L633`)하고 나서 `control_tx.send(...)` (`L585`, `L637`)를 호출한다.
   - 이로 인해 (a) `OwnedDaemonSession` drop 이후 `control_tx.send`가 `Err(SendError)`를 반환하면 `adm`이 phantom `Draining` 상태에 고착되며, (b) `L581`~`L585` 사이 스레드 선점 시 이후 Drain 타임아웃 복귀 후 지연 도착한 stale `Shutdown(RefuseIfBusy)`가 건강한 `Ready` 데몬에 실행될 수 있는 추가 race window까지 존재한다.

---

## 3. 경합 A — Idle Auto-Shutdown vs Drain

`crates/gantry-app/src/daemon/mod.rs`의 `check_idle_shutdown()` (`L1112-1174`)과 `request_shutdown(Drain)` (`L592-645`) 간 실제 인터리빙은 다음과 같다.

| 단계 | 실행 스레드 | 보유 락 | 상태 (`AdmissionState`) | 채널 (`control_rx`) | 코드 위치 |
|---|---|---|---|---|---|
| 1 | Main (`OwnedDaemonSession`) | `admission` 획득 | `Ready -> Draining`, `shutdown_in_progress=true`, `active_shutdown_mode=Some(RefuseIfBusy)`, `shutdown_phase=RequestAccepted` | `[]` | `mod.rs:1138-1150` |
| 2 | Main | 없음 (`admission` 해제) | `Draining + RefuseIfBusy` | `[]` | `mod.rs:1150-1151` (`begin_draining()`) |
| 3 | Main | 없음 (SQLite/Storage 조회 중) | `Draining + RefuseIfBusy` | `[]` | `mod.rs:1154` (`check_quiescent()`) |
| 4 | Worker / RPC | `admission` 획득 | `Draining` 관측 → `active_shutdown_mode` 미확인, 상태 변경 없음 | `[]` (**enqueue 없음**) | `mod.rs:602-625` |
| 5 | Worker / RPC | 없음 | 호출자에게 `Ok(RequestAccepted)` 반환 | `[]` | `mod.rs:624` |
| 6 | Main | 없음 | `check_quiescent()`가 활성 non-singleton DB 락(`Ok(Err)`) 또는 DB 오류(`Err`) 반환 | `[]` | `mod.rs:1154, 1168` |
| 7 | Main | `admission` 획득 (`set_state`) | `Draining -> Ready`, `shutdown_in_progress=false`, `active_shutdown_mode=None`, `shutdown_phase=Active` | `[]` | `mod.rs:1169, 308-312` |
| 8 | Main | 없음 | `transport.resume_ready()`, `Ok(None)` 반환 | `[]` | `mod.rs:1170-1171` |

### 경합 A 분석 결과
- **Drain event enqueue 여부**: 현재 코드에서는 enqueue되지 않는다.
- **`active_shutdown_mode` 승격 여부**: 승격되지 않는다.
- **Idle rollback의 상태 덮어쓰기**: 단계 4에서 승격하더라도 단계 7이 무조건 `set_state(DaemonState::Ready)` 및 `resume_ready()`를 호출하면 승격된 `Drain` 상태와 transport draining 상태가 모두 파괴된다.
- **순서 역전 방지 조건**:
  1. `request_shutdown(Drain)`은 `admission` 뮤텍스 내부에서 `RefuseIfBusy -> Drain` 승격과 `control_tx.send(Shutdown(Drain))`를 함께 수행해야 한다.
  2. `check_idle_shutdown()`은 단계 1에서 `attempt_id`를 캡처하고, 단계 7에서 `admission` 뮤텍스 내부에서 `daemon_state == Draining && shutdown_in_progress && active_shutdown_mode == Some(RefuseIfBusy) && shutdown_attempt_id == attempt_id`를 만족할 때만 `Ready`로 롤백하며, 그때만 `transport.resume_ready()`를 호출해야 한다.
  3. 롤백이 거절된 경우(= Drain으로 승격됨) `check_idle_shutdown()`은 `Ready`로 되돌리지 않고 `Ok(None)`을 반환하며, 메인 루프(`mod.rs:1435`)의 다음 반복에서 이미 채널에 적재된 `Shutdown(Drain)`이 즉시 소비된다.
  4. 반대로 단계 6에서 `check_quiescent()`가 `Ok(Ok(()))`를 반환한 경우, Admission Gate가 단계 1부터 연속으로 닫혀 있었고 현재 완전히 quiescent하므로 `finish_stop_after_quiescence`로 즉시 정상 종료(`Stopped` / `StoppedCleanly`)하면 Idle과 Drain 요청 모두를 안전하게 충족한다.

---

## 4. 경합 B — RefuseIfBusy vs Drain

`request_shutdown(RefuseIfBusy)` (`mod.rs:475-591`), `process_control_event(RefuseIfBusy)` (`mod.rs:1217-1276`), `request_shutdown(Drain)` (`mod.rs:592-645`) 간 인터리빙을 모든 도착 시점별로 분해한다.

| 단계 | 실행 스레드 | 보유 락 | 상태 (`AdmissionState`) | 채널 (`control_rx`) | 코드 위치 |
|---|---|---|---|---|---|
| 1 | Thread A | 없음 | `check_quiescent_db_locks()` 통과 | `[]` | `mod.rs:523` |
| 2 | Thread A | `admission` 획득 | `Ready -> Draining`, `active_shutdown_mode=Some(RefuseIfBusy)` | `[]` | `mod.rs:534-581` |
| 3 | Thread A | 없음 (**락 외부 전송**) | `Draining + RefuseIfBusy` | `[Shutdown(RefuseIfBusy)]` | `mod.rs:583-585` |
| 4 | Thread B | `admission` 획득 | `Draining` 관측 → `Ok(RequestAccepted)` 반환 (enqueue 누락) | `[Shutdown(RefuseIfBusy)]` | `mod.rs:602-625` |
| 5 | Main | `admission` 획득→해제 | `RefuseIfBusy` 확인 후 `check_quiescent()` 진입 | `[]` | `mod.rs:1218-1260` |
| 6 | Main | `admission` 획득 (`set_state`) | `check_quiescent()` 실패 → 무조건 `Ready` 롤백 | `[]` | `mod.rs:1262-1274` |

### Drain 도착 시점별 전수 시나리오 검증 (설계 목표 기준)

1. **`RefuseIfBusy`가 큐에 있고 소비 전 Drain 도착**:
   - Thread B가 `admission` 락 내에서 `RefuseIfBusy -> Drain` 승격(`attempt_id` 증가) 및 `Shutdown(Drain)` enqueue 수행 → 큐는 `[Shutdown(RefuseIfBusy), Shutdown(Drain)]`.
   - Main이 `Shutdown(RefuseIfBusy)`를 먼저 꺼내면 `mod.rs:1237-1248`에서 `active_shutdown_mode != Some(RefuseIfBusy)`이므로 `check_quiescent()`와 롤백을 건너뛰고 `Err(ENGINE_DRAINING)` 반환.
   - `run_until_stopped_inner` (`mod.rs:1439-1444`)는 비종단 `Err`에서 루프를 지속하고 즉시 다음 이벤트 `Shutdown(Drain)`을 소비해 Drain 실행.
2. **Main이 `process_control_event(RefuseIfBusy)`의 `admission` 락을 통과해 `check_quiescent()` 실행 중 Drain 도착**:
   - Main은 `L1239`에서 `attempt_id = k`를 캡처한 상태.
   - Thread B가 `admission` 락 내에서 `Drain` 승격(`attempt_id = k + 1`) 및 `Shutdown(Drain)` enqueue 수행.
   - Main의 `check_quiescent()`가 실패하면 `rollback_shutdown_if_attempt(k)`가 `attempt_id` 불일치 + mode 불일치로 롤백을 거부(`false`). `Ready` 복귀 없음.
   - Main 루프가 즉시 다음 반복에서 `Shutdown(Drain)` 소비.
3. **Drain이 `RefuseIfBusy`의 `check_quiescent()` 진입 직전 도착**:
   - 시나리오 1과 동일하게 `process_control_event(RefuseIfBusy)` 진입부(`L1243`)에서 `ENGINE_DRAINING`으로 무해하게 종료되고 `Shutdown(Drain)`이 실행됨.
4. **Drain이 `RefuseIfBusy` rollback 직전 도착**:
   - Thread B가 `admission` 락을 먼저 획득하면 `attempt_id = k + 1` 및 `Drain` 승격 + enqueue 완료 → 직후 Main의 `rollback_shutdown_if_attempt(k)`가 락을 획득하지만 `attempt_id` 불일치로 롤백 거부 → Drain 실행.
5. **Drain이 `RefuseIfBusy` rollback 직후 도착**:
   - Main이 `admission` 락을 먼저 획득해 `Ready`로 롤백 완료 → 직후 Thread B가 `admission` 락을 획득하면 `DaemonState::Ready` 분기로 진입해 신규 `Drain` attempt(`k + 1`) 생성 + enqueue → Drain 실행.
6. **Thread A가 `RefuseIfBusy` `admission` 락을 해제한 직후 enqueue 전에 선점되는 문제**:
   - `control_tx.send(...)`를 `admission` 락 **내부**로 이동함으로써 해당 선점 창 자체가 구조적으로 소멸한다.

---

## 5. Mutex 및 Channel Ownership 분석

현재 `crates/gantry-app/src/daemon/mod.rs`의 동기화 구조는 다음과 같다.

- **Lock 목록 및 계층**:
  1. `SharedControlState.admission: Mutex<AdmissionState>` (`mod.rs:197`) — 최상위 상태·admission·shutdown 제어 락.
  2. `SharedControlState.last_activity_utc: Mutex<UtcTimestamp>` (`mod.rs:199`) — 항상 `admission` 해제 이후 단독 획득 (`mod.rs:224-229, 256-260, 466-467`).
  3. `StoragePort` 내부 락 (`check_quiescent_db_locks()`, `mod.rs:332-356`) — **절대 `admission` 보유 중 호출하지 않음**.
- **Channel 구조 (`mod.rs:7, 204, 689, 748`)**:
  - 타입: `std::sync::mpsc::channel::<DaemonControlEvent>()` (**unbounded MPSC**).
  - Sender: `SharedControlState.control_tx: Sender<DaemonControlEvent>` (다중 스레드 공유; `DaemonControlRef`는 `Arc<SharedControlState>` 보유).
  - Receiver: `OwnedDaemonSession.control_rx: Receiver<DaemonControlEvent>` (단일 소유자, `!Send + !Sync` 메인 스레드 전용, `mod.rs:666-695`).
  - **`send()` 블로킹 여부**: Unbounded `mpsc::Sender::send()`는 **non-blocking**이며 내부 큐 push + consumer unpark만 수행한다. 외부 콜백이나 `admission` / `last_activity_utc` 락을 절대 획득하지 않는다.
  - **`send()` 실패 조건**: 오직 `Receiver`(`OwnedDaemonSession.control_rx`)가 drop되었을 때만 `Err(SendError)` 발생.
  - **Deadlock 부재 증명**:
    - Consumer(`OwnedDaemonSession`)는 `control_rx.recv_timeout(...)` (`mod.rs:1342, 1435`) 호출 시 `admission` 락을 보유하지 않는다.
    - `OwnedDaemonSession::drop()` (`mod.rs:1517-1527`)은 `self.state()`에서 `admission`을 짧게 획득·해제한 뒤 `cleanup_canonical`을 수행하고, 마지막에 `control_rx`를 drop할 때 어떤 락도 보유하지 않는다.
    - Producer(`request_shutdown`)가 `admission` 보유 중 `control_tx.send()`를 호출해도 consumer는 `process_control_event` 진입 시 `admission`을 잠깐 대기할 뿐 순환 대기가 불가능하다.
- **원자적 Send-Before-Mutate 패턴**:
  - `admission` 락을 보유한 상태에서 **`control_tx.send(event)`를 먼저 호출하고 `Ok(())`일 때만 `adm` 필드를 변경**한다.
  - `send()`가 `Err(SendError)`를 반환하면 `adm`은 단 1필드도 변경되지 않은 원본 상태를 유지하고 `Err(DAEMON_CONTROL_CHANNEL_CLOSED)`를 반환한다.
  - `send()`가 `Ok(())`를 반환하고 직후 메인 스레드가 깨어나더라도, 메인 스레드의 `process_control_event` 첫 단계가 `control.lock_admission()` (`mod.rs:1220, 1288`)이므로 producer가 `adm` 갱신을 마치고 락을 해제한 뒤의 일관된 상태만 관찰한다.

---

## 6. 현재 상태 전이 및 Rollback 분석

`crates/gantry-app/src/daemon/mod.rs`의 모든 `Draining` 진입 및 `Ready` 복귀 지점을 전수 점검한 결과:

| 코드 위치 | 함수 | 현재 동작 | 문제 여부 |
|---|---|---|---|
| `mod.rs:304-326` | `DaemonControlRef::set_state` | `Ready`/`Stopped`/`FailedClosed` 전이 시 `shutdown_in_progress=false`, `active_shutdown_mode=None` 무조건 초기화 | 범용 전이 함수로 롤백 가드 없음 |
| `mod.rs:575-590` | `request_shutdown(RefuseIfBusy)` | `Ready -> Draining(RefuseIfBusy)` 후 락 해제하고 `control_tx.send` | send 실패 시 phantom `Draining`, 선점 시 stale send |
| `mod.rs:622-625` | `request_shutdown(Drain)` | `Draining`이면 mode 미확인 + enqueue 없이 `Ok(RequestAccepted)` | **AUD-01 핵심 결함** |
| `mod.rs:627-644` | `request_shutdown(Drain)` | `Ready -> Draining(Drain)` 후 락 해제하고 `control_tx.send` | send 실패 시 phantom `Draining` |
| `mod.rs:1146-1172` | `check_idle_shutdown()` | `Ready -> Draining(RefuseIfBusy)` 후 실패 시 무조건 `set_state(Ready)` + `resume_ready()` | **AUD-01 경합 A 롤백 덮어쓰기** |
| `mod.rs:1232-1275` | `process_control_event(RefuseIfBusy)` | `RefuseIfBusy` 실패 시 무조건 `set_state(Ready)` | **AUD-01 경합 B 롤백 덮어쓰기** |
| `mod.rs:1296-1298` | `process_control_event(Drain)` | `Draining` 진입 시 기존 `active_shutdown_mode`를 무조건 새 `Drain { timeout_secs }`로 덮어씀 | 기존 명시적 Drain timeout이 `ExternalStopSignal`(30s)에 덮어써질 수 있음 |
| `mod.rs:1333, 1364` | `process_control_event(Drain)` | 타임아웃/오류 시 `set_state(Ready)` + `resume_ready()` | Attempt 가드 통일 적용 시 일관성 향상 |

---

## 7. INV-01~INV-07 충족 방안

### INV-01 — Accepted Request Preservation
- `request_shutdown(Drain)`이 `Ok(ShutdownOutcome::RequestAccepted)`를 반환하는 경우는 정확히 3가지로 제한한다:
  1. `Ready` → `admission` 락 내 `control_tx.send(Shutdown(Drain))` 성공 후 `Draining + Some(Drain)` 전이 (`attempt_id += 1`).
  2. `Draining + Some(RefuseIfBusy)` → `admission` 락 내 `control_tx.send(Shutdown(Drain))` 성공 후 `Some(Drain)` 승격 (`attempt_id += 1`).
  3. `Draining + Some(Drain { .. })` (단, `shutdown_in_progress == true`) → 이미 큐잉 또는 실행 중인 활성 Drain에 병합.
- 단순 `DaemonState::Draining`만으로 enqueue 없이 `RequestAccepted`를 반환하는 경로를 전면 제거한다.

### INV-02 — Mode-aware Coalescing (확정 상태표)

| 현재 `AdmissionState` | 새 요청 (`Drain { timeout_secs }`) | 기대 동작 및 반환값 |
|---|---|---|
| `Ready` (`!shutdown_in_progress`) | `Drain { T }` | 락 내 `send(Drain { T })` → 성공 시 `Draining`, `shutdown_in_progress=true`, `active_shutdown_mode=Some(Drain { T })`, `shutdown_phase=RequestAccepted`, `attempt_id+=1` → `Ok(RequestAccepted)` |
| `Draining` + `shutdown_in_progress` + `Some(Drain { existing })` | `Drain { T }` | 기존 활성 Drain과 병합(enqueue 없음, `existing` deadline 유지, `attempt_id` 유지) → `Ok(RequestAccepted)` |
| `Draining` + `shutdown_in_progress` + `Some(RefuseIfBusy)` | `Drain { T }` | 락 내 `send(Drain { T })` → 성공 시 `active_shutdown_mode=Some(Drain { T })`, `shutdown_phase=RequestAccepted`, `attempt_id+=1` 승격 → `Ok(RequestAccepted)` |
| `Draining` + (`active_shutdown_mode == None` 또는 `!shutdown_in_progress`) | `Drain { T }` | 비일관 상태 Fail-Closed → `Err(AppError::Conflict { kind: "ILLEGAL_DAEMON_STATE_TRANSITION", ... })` (무음 병합 금지) |
| `Stopped` 또는 `FailedClosed` | `Drain { T }` | 기존 계약 보존 → `Err(AppError::Conflict { kind: "DAEMON_UNAVAILABLE", ... })` |
| `Starting` 또는 `Recovering` | `Drain { T }` | 기존 계약 보존 → `Err(AppError::Conflict { kind: "ILLEGAL_DAEMON_STATE_TRANSITION", ... })` |

*(참고: `request_shutdown(RefuseIfBusy)`는 기존 계약대로 `Draining + Some(RefuseIfBusy)`만 병합하고 `Draining + Some(Drain)` / `None`에는 `Err(ENGINE_DRAINING)` 반환, `Ready` 진입 시 락 내 send-before-mutate + `attempt_id += 1` 적용.)*

### INV-03 — Conditional Rollback
- 전용 helper `DaemonControlRef::rollback_shutdown_if_attempt(&self, expected_attempt_id: u64, expected_mode: ShutdownMode) -> bool`을 도입한다.
- 단일 `admission` 락 내부에서 다음 4개 조건을 모두 검사한다:
  1. `adm.daemon_state == DaemonState::Draining`
  2. `adm.shutdown_in_progress`
  3. `adm.active_shutdown_mode == Some(expected_mode)`
  4. `adm.shutdown_attempt_id == expected_attempt_id`
- 4개 조건이 모두 참일 때만 `Draining -> Ready`, `shutdown_phase = Active`, `shutdown_in_progress = false`, `active_shutdown_mode = None`으로 복귀하고 `true` 반환. 하나라도 불일치하면 상태를 전혀 건드리지 않고 `false` 반환.
- 호출자는 반환값이 `true`일 때만 `self.transport.resume_ready()`를 호출한다.

### INV-04 — Event Delivery Consistency
- `control_tx`가 unbounded `mpsc::Sender`이므로 `admission` 락 내부에서 **send-before-mutate**를 수행한다.
- `send()` 실패 시 `adm` 미변경 + `Err(DAEMON_CONTROL_CHANNEL_CLOSED)` 반환 → phantom `Draining` 원천 불가능, `RequestAccepted` 오반환 불가능.
- `send()` 성공 시에만 상태 전이 후 락 해제 → `RequestAccepted` 반환 시점에는 상태 전이와 이벤트 큐잉이 이미 모두 완료되어 있다.

### INV-05 — No Stale Rollback
- Private `AdmissionState.shutdown_attempt_id: u64`를 도입하여, `Ready -> Draining` 및 `RefuseIfBusy -> Drain` 승격 시마다 단조 증가시킨다(`checked_add(1)` / `wrapping_add(1)`).
- 과거 `RefuseIfBusy` / `Idle` 처리 경로는 자신이 캡처한 `attempt_id`로만 `rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy)`를 호출하므로, Drain 승격 상태·실행 중인 Drain·신규 attempt·`Stopped`·`FailedClosed` 그 어느 것도 절대 덮어쓸 수 없다.
- 도입 필요성 근거: 단일 `u64` private 필드로 외부 API 변경 없이 ABA 내성과 `TEST-05`의 명시적 attempt 식별을 수학적으로 보장한다.

### INV-06 — Deadline Policy
- **승격 시 timeout 시작 시점**: `RefuseIfBusy -> Drain { T }` 승격 후 실제 `process_control_event(Drain { T })`가 Drain 루프에 진입하는 시점에 `deadline = clock.now_utc() + T`를 시작한다(기존 `request_shutdown(Drain)`의 `mod.rs:1311-1314` 계약과 동일).
- **이미 Drain 중 반복 Drain 요청**: `request_shutdown(Drain)` (`mod.rs:622-625`) 및 Drain 루프 내 `DaemonControlEvent::Shutdown(_)` (`mod.rs:1322, 1351`) 모두 기존 deadline을 **연장·단축하지 않고** 병합한다(기존 B-2.1 계약 보존).
- **서로 다른 timeout의 Drain 충돌 (명시적 Drain vs `ExternalStopSignal`)**: `request_shutdown(Drain { timeout_secs: 10 })`이 먼저 `active_shutdown_mode = Some(Drain { 10 })`으로 접수된 상태에서 `ExternalStopSignal`(기본 30s)이 `process_control_event(Drain { 30 })`을 먼저 호출하는 경우, `adm.active_shutdown_mode`에 이미 `Some(ShutdownMode::Drain { timeout_secs: existing })`가 있으면 `existing`(10s)을 우선 보존하여 먼저 수락된 명시적 Drain의 timeout이 30s로 임의 연장되지 않도록 한다. 반대로 `active_shutdown_mode`가 `Some(RefuseIfBusy)`였다면 `ExternalStopSignal`의 `Drain { 30 }`으로 승격하고 `attempt_id += 1`한다.

### INV-07 — Phase B-1 Safety Preservation
- Singleton ownership(`DbSingletonOwnership`), fencing token, `HeartbeatLost` / `FatalStorageFencing` 즉시 Fail-Closed(`mod.rs:1196-1205, 1318-1321, 1346-1349`), `cleanup_canonical` 순서 및 `cleanup_executed` 멱등성(`mod.rs:1459-1527`), Admission Gate(`try_admit_work`, `mod.rs:446-471`), `RequestAccepted` / `DrainCompleted` / `StoppedCleanly` 분리(`mod.rs:1156-1194`)는 전혀 변경하지 않고 100% 보존한다.
- 특히 `FailedClosed` 전이(`handle_fatal_control_event`, `mod.rs:1201`)는 기존대로 `set_state(DaemonState::FailedClosed)`를 통해 무조건 종단 상태에 진입하며, 이후 지연된 `rollback_shutdown_if_attempt`는 `daemon_state != Draining`이므로 절대 `FailedClosed`를 되돌릴 수 없다.

---

## 8. Candidate A/B/C 비교표

| 비교 기준 | Candidate A (Mode Promotion + Mode-Only Guard) | **Candidate B (Mode Promotion + Private `shutdown_attempt_id` + In-Lock Enqueue)** | Candidate C (Serialized Shutdown Transition) |
|---|---|---|---|
| **Request loss (INV-01)** | In-lock enqueue 결합 시 방지 가능 | **완전 방지** (승격 + 락 내 send-before-mutate) | 방지 가능하나 비동기 시 Admission Gate 공백 발생 |
| **Stale rollback (INV-03/05)** | Mode만 검사 (단일 소비자 비-ABA 가정에 암묵 의존) | **완전 방지** (`attempt_id` + `mode` + `state` 4중 검증, ABA 내성) | 단일 스레드 직렬화로 방지 |
| **Event delivery (INV-04)** | 락 외부 send 유지 시 phantom `Draining` 잔존; 락 내 이동 시 안전 | **완전 보장** (unbounded `mpsc` 락 내 send-before-mutate) | Oneshot 응답 필요 시 단일 스레드 호출자(G03 등) **자체 Deadlock** |
| **Deadlock** | 없음 | **없음** (`mpsc::send` non-blocking leaf 호출) | **높음** (`request_shutdown()` 후 같은 스레드에서 `run_until_stopped()` 호출 시 교착) |
| **Deadline (INV-06)** | `process_control_event(Drain)` 덮어쓰기 별도 수정 필요 | **명확히 보존** (기존 `Drain { existing }` 우선 + 중복 병합) | 별도 구현 필요 |
| **API impact** | 없음 | **없음** (`shutdown_attempt_id`는 private `AdmissionState` 내부 필드) | 크고 파괴적 (`request_shutdown` 동기 Admission Gate 계약 변경) |
| **Change scope** | 2개 파일, ~35줄 | **2개 파일, ~50줄** (Candidate A 대비 private 필드 1개 + helper 1개) | 다수 파일·테스트 대규모 재작성 필요 |
| **Testability** | 높음 (단, ABA/Attempt 식별 직접 검증 약함) | **최상** (`TEST-01`~`TEST-05` 모두 zero-sleep 결정론적 검증) | 기존 단일 스레드 테스트 다수 호환 불가 |
| **Future compatibility (B-2.2/B-2.3)** | 보통 | **높음** (다중 Named Pipe 워커 동시 종료 요청에 안전) | 리팩터링 비용 과다 |

---

## 9. 최종 권장 설계

### 선정안: **Candidate B — Mode Promotion + Private Monotonic `shutdown_attempt_id` + In-Lock Send-Before-Mutate + Attempt-Guarded Rollback**

선정 사유:
1. **모든 불변식(`INV-01`~`INV-07`)을 암묵적 가정 없이 명시적으로 증명**한다.
2. **외부 공개 API 변경이 0건**이다(`DaemonControlEvent`, `DaemonControlHandle`, `ShutdownMode`, `ShutdownOutcome`, `ShutdownPhase` 시그니처 불변).
3. Candidate A 대비 추가 비용이 private `AdmissionState.shutdown_attempt_id: u64` 1필드와 private helper `rollback_shutdown_if_attempt` 1개뿐이면서, `INV-03`/`INV-05`의 ABA 내성과 `TEST-05`의 결정론적 검증을 직접 제공한다.
4. Candidate C가 유발하는 단일 스레드 호출자(`request_shutdown` → `run_until_stopped`, G03 포함) 자체 deadlock 위험이 전혀 없다.

---

## 10. 함수별 최소 수정 제안

*(설계 설명용 의사코드만 포함하며 실제 구현은 수행하지 않는다.)*

### 10.1 상태 전이 Helper — `DaemonControlRef::rollback_shutdown_if_attempt` (신규 private helper, `mod.rs`)
- **현재 동작**: 없음 (`set_state(DaemonState::Ready)`가 무조건 상태를 초기화).
- **결함 발생 조건**: 과거 `RefuseIfBusy` / `Idle` 경로가 승격된 `Drain` 또는 신규 attempt를 `Ready`로 덮어씀.
- **권장 변경**:
  ```text
  fn rollback_shutdown_if_attempt(&self, expected_attempt_id: u64, expected_mode: ShutdownMode) -> bool:
      lock admission:
          if adm.daemon_state == Draining
             && adm.shutdown_in_progress
             && adm.active_shutdown_mode == Some(expected_mode)
             && adm.shutdown_attempt_id == expected_attempt_id
          {
              adm.daemon_state = Ready
              adm.shutdown_phase = Active
              adm.shutdown_in_progress = false
              adm.active_shutdown_mode = None
              return true
          }
          return false
  ```
- **필요한 mutex 범위**: `admission` 단일 락 내부에서 검사+전이를 원자적으로 수행.
- **mode 변경 시점**: 4중 조건 일치 시에만 `None`으로 초기화.
- **event enqueue 시점 / send 실패 처리**: 해당 없음.
- **rollback 조건**: 위 4중 조건 전부 일치.
- **후속 event 처리 책임**: `false` 반환 시 호출자는 `transport.resume_ready()`를 호출하지 않고, 채널에 적재된 후속 `Drain` 이벤트로 책임을 위임.

### 10.2 `DaemonControlRef::request_shutdown(ShutdownMode::Drain { timeout_secs })` (`mod.rs:592-645`)
- **현재 동작**: `Draining`이면 mode 확인 및 enqueue 없이 `Ok(RequestAccepted)` 반환(`L622-625`); `Ready`이면 락 해제 후 `control_tx.send` 호출(`L627-644`).
- **결함 발생 조건**: `Draining + RefuseIfBusy` 중 Drain 도착 시 요청 유실(`AUD-01`); `control_rx` 종료 후 호출 시 phantom `Draining` 잔존.
- **권장 변경**:
  ```text
  validate timeout_secs in 1..=MAX_DRAIN_TIMEOUT_SECS
  lock admission:
      match adm.daemon_state:
          Stopped | FailedClosed => Err(DAEMON_UNAVAILABLE)
          Starting | Recovering => Err(ILLEGAL_DAEMON_STATE_TRANSITION)
          Draining =>
              if adm.shutdown_in_progress:
                  match adm.active_shutdown_mode:
                      Some(Drain { .. }) => return Ok(RequestAccepted) // coalesce, no send
                      Some(RefuseIfBusy) =>
                          control_tx.send(Shutdown(Drain { timeout_secs }))? // BEFORE mutate
                          adm.active_shutdown_mode = Some(Drain { timeout_secs })
                          adm.shutdown_phase = RequestAccepted
                          adm.shutdown_attempt_id = adm.shutdown_attempt_id.wrapping_add(1)
                          return Ok(RequestAccepted)
                      None => return Err(ILLEGAL_DAEMON_STATE_TRANSITION)
              else:
                  return Err(ILLEGAL_DAEMON_STATE_TRANSITION)
          Ready =>
              control_tx.send(Shutdown(Drain { timeout_secs }))? // BEFORE mutate
              adm.daemon_state = Draining
              adm.shutdown_in_progress = true
              adm.active_shutdown_mode = Some(Drain { timeout_secs })
              adm.shutdown_phase = RequestAccepted
              adm.shutdown_attempt_id = adm.shutdown_attempt_id.wrapping_add(1)
              return Ok(RequestAccepted)
  ```
- **필요한 mutex 범위**: 상태 검사 + `control_tx.send` + 상태 전이/승격을 단일 `admission` 락 안에서 완료.
- **mode 변경 시점**: `control_tx.send`가 `Ok(())`를 반환한 직후, 락 해제 전.
- **event enqueue 시점**: `Ready -> Draining` 및 `RefuseIfBusy -> Drain` 승격 시 락 내부에서 즉시 enqueue; `Draining + Drain` 병합 시에는 enqueue 생략.
- **rollback 조건 / send 실패 처리**: `send`가 실패하면 `adm`을 변경하지 않고 `Err(DAEMON_CONTROL_CHANNEL_CLOSED)` 반환(롤백 불필요, phantom 상태 없음).
- **후속 event 처리 책임**: 승격/신규 Drain 이벤트는 메인 루프의 `process_control_event(Drain)`이 소비; 기존 `RefuseIfBusy` 처리 경로는 `attempt_id` 불일치로 롤백을 건너뛰고 종료.

### 10.3 `DaemonControlRef::request_shutdown(ShutdownMode::RefuseIfBusy)` (`mod.rs:475-591`)
- **현재 동작**: `L523` DB pre-check 후 `L534-581`에서 `Ready -> Draining(RefuseIfBusy)` 설정, 락 해제(`L581`) 후 `L585`에서 `control_tx.send` 호출.
- **결함 발생 조건**: `L581`~`L585` 선점 시 stale `RefuseIfBusy` 지연 전송 가능; `send` 실패 시 phantom `Draining` 잔존.
- **권장 변경**: `L565-589`에서 `control_tx.send(Shutdown(RefuseIfBusy))`를 `admission` 락 내부의 상태 변경 직전으로 이동하고, 성공 시에만 `Draining + Some(RefuseIfBusy)` 전이 및 `adm.shutdown_attempt_id = adm.shutdown_attempt_id.wrapping_add(1)` 수행. `Draining` 분기(`L497-507`, `L545-555`)는 기존 계약 유지(`Some(RefuseIfBusy)` 병합, 그 외 `Err(ENGINE_DRAINING)`).
- **필요한 mutex 범위**: 최종 in-memory 검증 + `control_tx.send` + 상태 전이를 단일 `admission` 락에서 수행 (`check_quiescent_db_locks()`는 기존대로 락 외부 `L523`).
- **mode 변경 / event enqueue / send 실패 처리**: send-before-mutate로 phantom `Draining` 및 선점 창 제거.
- **후속 event 처리 책임**: 메인 루프의 `process_control_event(RefuseIfBusy)`가 소비.

### 10.4 `OwnedDaemonSession::check_idle_shutdown()` (`mod.rs:1112-1174`)
- **현재 동작**: `L1138-1150`에서 `Draining + Some(RefuseIfBusy)` 설정 → `L1154` `check_quiescent()` → 실패 시 `L1169` 무조건 `control.set_state(DaemonState::Ready)` + `L1170` `transport.resume_ready()`.
- **결함 발생 조건**: `L1154` 실행 중 `request_shutdown(Drain)`이 도착해 승격되었을 때 `L1169`가 `Ready`로 롤백하며 Drain을 덮어씀(경합 A).
- **권장 변경**:
  1. `L1138-1150`에서 `adm.shutdown_attempt_id = adm.shutdown_attempt_id.wrapping_add(1); let attempt_id = adm.shutdown_attempt_id;` 캡처.
  2. `L1155-1167` (`Ok(Ok(()))`): 기존대로 `finish_stop_after_quiescence` 수행(quiescent 보장 하에 정상 종료).
  3. `L1168-1172` (`Ok(Err(_)) | Err(_)`):
     ```text
     if control.rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy) {
         self.transport.resume_ready();
     }
     Ok(None)
     ```
- **필요한 mutex 범위**: 진입 시 `attempt_id` 할당과 실패 시 `rollback_shutdown_if_attempt`만 짧게 획득; `check_quiescent()`는 락 외부.
- **rollback 조건**: `attempt_id`와 `Some(RefuseIfBusy)`가 그대로일 때만 롤백 및 `resume_ready()`.
- **후속 event 처리 책임**: 롤백이 `false`면 `Draining` 상태를 유지한 채 `Ok(None)` 반환 → `run_until_stopped_inner` 다음 반복에서 채널의 `Shutdown(Drain)`을 즉시 처리.

### 10.5 `OwnedDaemonSession::process_control_event(RefuseIfBusy)` (`mod.rs:1217-1276`)
- **현재 동작**: `L1220-1258`에서 `Ready` 진입 또는 `Draining + RefuseIfBusy` 확인 후 `L1260` `check_quiescent()` 실행, 실패 시 `L1263`/`L1272`에서 무조건 `control.set_state(DaemonState::Ready)`.
- **결함 발생 조건**: `L1260` 실행 중 `request_shutdown(Drain)`이 승격시킨 뒤 `L1263`/`L1272`가 `Ready`로 덮어씀(경합 B).
- **권장 변경**:
  1. `L1220-1258`에서 `Ready` 진입 시 `adm.shutdown_attempt_id = adm.shutdown_attempt_id.wrapping_add(1); attempt_id = adm.shutdown_attempt_id;` 설정; `Draining + RefuseIfBusy` 진입 시 `attempt_id = adm.shutdown_attempt_id;` 캡처; 그 외 `Draining`은 기존대로 `Err(ENGINE_DRAINING)` 반환(롤백 없음).
  2. `L1262-1274` 실패/오류 분기:
     ```text
     Ok(Err(reason)) => {
         if control.rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy) {
             Err(ENGINE_BUSY_ACTIVE_WORK)
         } else {
             Err(ENGINE_DRAINING) // superseded by promoted Drain; no rollback
         }
     }
     Err(err) => {
         let _ = control.rollback_shutdown_if_attempt(attempt_id, ShutdownMode::RefuseIfBusy);
         Err(err)
     }
     ```
- **후속 event 처리 책임**: 승격된 경우 `Ready`로 되돌리지 않고 비종단 `Err` 반환 → `run_until_stopped_inner` (`L1439-1444`)가 즉시 채널의 `Shutdown(Drain)` 소비.

### 10.6 `OwnedDaemonSession::process_control_event(Drain { timeout_secs })` (`mod.rs:1277-1375`)
- **현재 동작**: `L1296-1298`에서 `Draining`이면 `adm.active_shutdown_mode = Some(Drain { timeout_secs })`로 무조건 덮어씀; `L1333, 1364`에서 `set_state(DaemonState::Ready)`.
- **결함 발생 조건**: 명시적 `Drain { 10 }` 접수 후 `ExternalStopSignal`의 `Drain { 30 }`이 먼저 처리될 때 timeout이 30s로 덮어써짐.
- **권장 변경**:
  1. `L1288-1308`에서 `Ready`이면 `attempt_id += 1`, `effective_timeout_secs = timeout_secs`.
  2. `Draining`이면:
     - `Some(ShutdownMode::Drain { timeout_secs: existing })` → `effective_timeout_secs = existing`, `attempt_id = adm.shutdown_attempt_id` (선행 접수 Drain timeout 보존).
     - `Some(ShutdownMode::RefuseIfBusy)` (예: `ExternalStopSignal` 직접 진입) → `adm.active_shutdown_mode = Some(Drain { timeout_secs })`, `adm.shutdown_attempt_id += 1`, `attempt_id = adm.shutdown_attempt_id`, `effective_timeout_secs = timeout_secs`.
     - `None` → `Err(ILLEGAL_DAEMON_STATE_TRANSITION)`.
  3. `L1311-1314`: `effective_timeout_secs`로 `deadline` 계산.
  4. `L1333, 1364`: `if control.rollback_shutdown_if_attempt(attempt_id, ShutdownMode::Drain { timeout_secs: effective_timeout_secs }) { self.transport.resume_ready(); }`로 일관된 attempt-guarded 롤백 적용.

---

## 11. Event Enqueue 실패 및 Deadline 정책

### 11.1 Event Enqueue 실패 분석
- **구조적 발생 가능성**: **가능함.** `OwnedDaemonSession::drop()` (`mod.rs:1517-1527`)은 `cleanup_canonical`을 실행하고 `control_rx`를 drop하지만 `control.set_state(Stopped)`를 호출하지 않으므로, 외부에 복제 보관된 `DaemonControlRef`는 `DaemonState::Ready`를 관찰한 상태에서 `control_tx.send(...)` 호출 시 `Err(SendError)`를 실제로 만날 수 있다.
- **수정 후 동작**: `admission` 락 내 send-before-mutate 적용으로 `SendError` 시 `adm`이 변경되지 않으며, 호출자는 `Err(AppError::Conflict { kind: "DAEMON_CONTROL_CHANNEL_CLOSED", .. })`를 받는다. `Ok(RequestAccepted)` 오반환과 phantom `Draining` 상태 모두 원천 차단된다.

### 11.2 Deadline 정책 요약
1. **신규 Drain 및 `RefuseIfBusy -> Drain` 승격**: `process_control_event(Drain)`가 Drain 루프를 시작하는 시점에 `clock.now_utc() + effective_timeout_secs`로 deadline 설정.
2. **활성 Drain 중 추가 Drain 요청**: `request_shutdown(Drain)` 병합 및 Drain 루프 내 `Shutdown(_)` 병합 모두 기존 deadline을 **변경하지 않음**(연장·단축 금지).
3. **명시적 `request_shutdown(Drain { T })` 선접수 후 `ExternalStopSignal`(30s) 경합**: 이미 접수된 `Some(Drain { T })`의 `T`를 보존하여 deadline이 임의로 30s로 늘어나지 않도록 함.

---

## 12. TEST-01~TEST-05 회귀 테스트 설계

모든 회귀 테스트는 **`thread::sleep`을 0회 사용**하며, `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`의 기존 `MockStorage` (`L173-191, 451-453`)에 테스트 전용 `list_execution_locks` 훅(호출 순번별 `Barrier` / 반환값 주입)을 추가하고, 기존 `VirtualClock` + `RecordingTransport`를 활용해 100% 결정론적으로 구현한다. 프로덕션 코드에 테스트 전용 훅을 추가하지 않는다.

### TEST-01 — Idle Auto-Shutdown vs Drain (`daemon_lifecycle_and_shutdown.rs`)
- **결정론적 동기화**: `MockStorage::list_execution_locks` 1회차 호출에 `enter_barrier(2)` → `proceed_barrier(2)` 장착.
- **절차**:
  1. `DaemonMode::Auto` (`idle_timeout_secs = 900`)로 `OwnedDaemonSession` 부팅, 활성 non-singleton 락 1건 삽입, `VirtualClock::advance_secs(901)`.
  2. 스레드 1(또는 메인)에서 `sess.run_until_stopped(None)` 실행 → `check_idle_shutdown()`이 `Draining + RefuseIfBusy` 진입 후 `list_execution_locks` 1회차에서 `enter_barrier` 도달.
  3. 스레드 2가 `enter_barrier` 통과 후 `control.state() == DaemonState::Draining` 및 `try_admit_work()`의 `ENGINE_DRAINING` 거절을 단언.
  4. 스레드 2가 `control.request_shutdown(Drain { timeout_secs: 30 })` 호출 → `Ok(RequestAccepted)` 단언 → `proceed_barrier` 해제.
  5. `list_execution_locks` 1회차가 활성 락(Busy 서브케이스) 또는 `Err(AppError::Storage)`(Error 서브케이스) 반환.
  6. `list_execution_locks` 2회차(Drain 루프 진입 증명)에 두 번째 `Barrier`를 걸어 Drain이 실제로 실행되었음을 관측한 뒤 스레드 2가 활성 락 제거.
  7. **단언**: `run_until_stopped` 반환값 == `DaemonState::Stopped`, `last_shutdown_outcome() == Some(StoppedCleanly)`, `cleanup_errors().is_empty()`, `RecordingTransport` 이벤트에 `"resume_ready"` 0회.

### TEST-02 — RefuseIfBusy vs Drain (`daemon_lifecycle_and_shutdown.rs`)
- **서브케이스 2A (`check_quiescent` 실행 중 도착)**:
  1. `MockStorage::list_execution_locks` 1회차(`request_shutdown(RefuseIfBusy)` pre-check `L523`)는 quiescent 반환, 2회차(`process_control_event(RefuseIfBusy)` `L1260`)에 `enter_barrier` / `proceed_barrier` 장착 후 활성 락(또는 DB 에러) 반환.
  2. `control.request_shutdown(RefuseIfBusy)` → `Ok(RequestAccepted)`.
  3. `sess.run_until_stopped(None)` 실행 → 2회차 barrier에서 정지 → 스레드 2가 `control.request_shutdown(Drain { timeout_secs: 30 })` (`Ok(RequestAccepted)`) 호출 후 `proceed_barrier` 해제.
  4. 3회차(`process_control_event(Drain)`) barrier에서 Drain 진입 확인 후 스레드 2가 락 제거.
  5. **단언**: `DaemonState::Stopped`, `StoppedCleanly`, `cleanup_errors().is_empty()`, `"resume_ready"` 미호출.
- **서브케이스 2B (큐 대기 중 도착)**:
  1. `request_shutdown(RefuseIfBusy)` 직후 `request_shutdown(Drain { 30 })` 호출(큐 `[RefuseIfBusy, Drain]`), 활성 락 삽입.
  2. `run_until_stopped(None)` 실행 시 `RefuseIfBusy`가 롤백 없이 건너뛰어지고 `Drain` 진입(barrier 확인) → 락 해제 후 `Stopped` / `StoppedCleanly` 단언.

### TEST-03 — Duplicate Drain Coalescing & Deadline Policy (`daemon_lifecycle_and_shutdown.rs`)
- **절차**:
  1. 활성 non-singleton 락 삽입 후 `request_shutdown(Drain { timeout_secs: 10 })` 호출, Drain 루프 진입을 `list_execution_locks` barrier로 확인.
  2. Drain 진행 중 `request_shutdown(Drain { timeout_secs: 60 })`을 3회 반복 호출 → 모두 `Ok(RequestAccepted)`.
  3. `VirtualClock::advance_secs(11)` → 60초로 연장되지 않고 10초 deadline 만료로 `Ready` 복귀(`resume_ready` 관측) 단언.
  4. 락 제거 후 재차 `Drain { 10 }` 요청 → `Stopped`, `transport.cleanups == 1` (중복 cleanup 없음).
  5. 추가 서브케이스: `request_shutdown(Drain { timeout_secs: 10 })` 선접수 + `ExternalStopSignal::notify()` 동시 설정 후 `run_until_stopped_with_signal` 실행 시 `+11s`에 만료되어 기존 10초 deadline이 30초로 덮어써지지 않음을 검증.

### TEST-04 — Event Enqueue Failure (`daemon_lifecycle_and_shutdown.rs`)
- **절차**:
  1. `OwnedDaemonSession` 부팅 후 `let control = sess.control_handle().unwrap();` 확보.
  2. `drop(sess);` 호출하여 `control_rx`를 결정론적으로 닫음(`control.state() == DaemonState::Ready` 확인).
  3. `control.request_shutdown(Drain { timeout_secs: 10 })` 호출 → `Err(AppError::Conflict { kind: "DAEMON_CONTROL_CHANNEL_CLOSED", .. })` 단언 + `control.state() == DaemonState::Ready` (phantom `Draining` 없음) 단언.
  4. 동일하게 `control.request_shutdown(RefuseIfBusy)` 호출 → `Err(DAEMON_CONTROL_CHANNEL_CLOSED)` 및 `control.state() == DaemonState::Ready` 단언.

### TEST-05 — Stale Rollback Protection (`daemon_lifecycle_and_shutdown.rs` + `daemon/mod.rs` `#[cfg(test)]`)
- **통합 검증 (`daemon_lifecycle_and_shutdown.rs`)**: TEST-01/TEST-02 barrier를 통해 `RefuseIfBusy` 지연 실패가 승격된 `Drain`의 `Draining` 상태와 실행을 훼손하지 않음을 검증.
- **화이트박스 단위 검증 (`crates/gantry-app/src/daemon/mod.rs` 내부 `#[cfg(test)] mod tests`)**: `rollback_shutdown_if_attempt(stale_id, RefuseIfBusy)`를 (a) Drain 승격 후(`attempt_id` 증가), (b) 신규 `RefuseIfBusy` attempt 시작 후(`attempt_id` 증가, ABA 시나리오), (c) `Stopped`, (d) `FailedClosed` 상태에서 각각 호출했을 때 모두 `false`를 반환하고 `daemon_state`·`active_shutdown_mode`·`shutdown_phase`·`shutdown_attempt_id`가 전혀 변하지 않음을 직접 단언.

---

## 13. 제안 수정 파일 및 변경 범위

### 확정 수정 대상: **정확히 2개 파일** (범위 확장 불필요)

1. `crates/gantry-app/src/daemon/mod.rs`
   - `AdmissionState`에 private `shutdown_attempt_id: u64` 추가 (초기값 `0`)
   - private helper `DaemonControlRef::rollback_shutdown_if_attempt` 추가
   - `request_shutdown(Drain)`, `request_shutdown(RefuseIfBusy)`, `check_idle_shutdown()`, `process_control_event(RefuseIfBusy)`, `process_control_event(Drain)` 최소 수정
   - `#[cfg(test)] mod tests`에 `TEST-05` 화이트박스 stale rollback / ABA 단위 테스트 추가
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
   - `MockStorage`에 테스트 전용 `list_execution_locks` 훅 추가
   - `TEST-01` ~ `TEST-05` 결정론적 회귀 테스트 추가

### 추가 파일 불필요 근거
- `crates/gantry-app/src/daemon/ports.rs`, `apps/daemon/src/main.rs`, `crates/gantry-app/src/service.rs`, `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`는 공개 API 변경이 없으므로 수정할 필요가 없다.

### AUD-02 / AUD-03 / AUD-04 영향 분석 (자동 포함 금지 원칙 준수)
- **`AUD-02` (`MEDIUM`)**: AUD-01 수정에 직접 의존하지 않음 → 이번 AUD-01 구현 범위에 **포함하지 않음**(별도 승인 시 처리).
- **`AUD-03` (`LOW`)**: AUD-01 수정에 직접 의존하지 않음 → **포함하지 않음**.
- **`AUD-04` (`LOW`)**: AUD-04의 3가지 세부 항목 중 (a) `control_tx.send` 실패 시 phantom `Draining` 방지와 (b) `process_control_event(Drain)`의 기존 `Drain { existing }` timeout 보존은 각각 `INV-04` 및 `INV-06`의 직접 요구사항으로서 AUD-01 설계에 자연스럽게 해소된다. 반면 `check_idle_shutdown()`의 `connected_clients()` 락 내 재검증은 AUD-01과 무관하므로 이번 범위에 강제 포함하지 않고 B-2.2/B-2.3 진입 전 보강 대상으로 유지한다.

---

## 14. 미해결 위험 및 B-2.2/B-2.3 영향

1. **`OwnedDaemonSession::drop()` 시 `control.state()` 미갱신**:
   - 현재 `Drop` (`mod.rs:1517-1527`)은 `cleanup_canonical`을 수행하지만 `control.set_state(Stopped)`를 호출하지 않는다. AUD-01의 send-before-mutate 수정으로 `drop(sess)` 이후 `request_shutdown` 호출 시 안전하게 `DAEMON_CONTROL_CHANNEL_CLOSED` 에러를 반환하고 phantom `Draining`을 방지하므로 안전성은 확보된다. 단, `control.state()` 관측 정합성은 추후 B-2.2/B-2.3에서 세션 종료 라이프사이클 정리 시 검토할 수 있다.
2. **`check_idle_shutdown()`의 `connected_clients` TOCTOU (`AUD-04` 잔여)**:
   - B-2.1(`NoopTransportHook`)에서는 클라이언트 수 0으로 영향 없으나, B-2.2/B-2.3 Named Pipe 리스너에서 `record_client_connected()`가 활성화되기 전에 `admission` 락 내부 재검증 추가가 권장된다.
3. **B-2.2/B-2.3 IPC 호환성**:
   - 본 Candidate B 설계는 다중 Named Pipe 워커 스레드가 동시에 `request_shutdown(RefuseIfBusy)` / `request_shutdown(Drain)`을 호출하고 메인 스레드가 `--mode auto` idle 체크 및 `ExternalStopSignal`을 병행 처리하는 Phase B-2.2/B-2.3 실운영 환경에 그대로 호환된다.

---

## 15. 최종 판정

### 최종 판정: **`READY_FOR_IMPLEMENTATION`**

- **판정 근거**:
  1. 현재 Working Tree 6개 파일(`git diff HEAD`)에서 `AUD-01`의 3가지 근본 원인(mode 미확인 병합, 무조건적 롤백, 락 외부 send)과 경합 A/B 전 인터리빙을 모두 검증하였다.
  2. 선정안 **Candidate B**(Mode Promotion + Private Monotonic `shutdown_attempt_id` + In-Lock Send-Before-Mutate + Attempt-Guarded Rollback)가 `INV-01`~`INV-07`을 모두 충족하며 외부 API 변경·deadlock 위험 없이 정확히 2개 파일 범위로 구현 가능함을 확정하였다.
  3. `TEST-01`~`TEST-05`의 zero-sleep 결정론적 회귀 테스트 계약을 기존 `MockStorage` + `Barrier` + `VirtualClock` 구조만으로 구체화하였다.
- **중요 고지**: `READY_FOR_IMPLEMENTATION`은 **설계 완료 판정**일 뿐 구현 승인을 의미하지 않는다. 본 설계 검토 단계에서는 어떠한 코드·테스트 수정, Cargo 실행, Git 쓰기도 수행하지 않았으며, 별도의 구현 작업 지시 및 승인 전까지 구현을 시작하지 않는다.
