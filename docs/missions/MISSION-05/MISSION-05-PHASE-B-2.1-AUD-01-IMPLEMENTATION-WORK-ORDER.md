# Mission 05 — Phase B-2.1 AUD-01 Implementation Work Order

## 1. 작업 목적 및 승인

사용자는 Mission 05 Phase B-2.1 AUD-01의 최종 설계 보완 결과를 검토하고 다음 범위를 명시적으로 승인했다.

- 핵심 구현: Private `shutdown_attempt_id`, `checked_add(1)`, Mode Promotion, In-Lock Send-Before-Mutate, Attempt-Guarded Rollback, `RollbackOutcome`
- 운영 진단: bounded `RuntimeDiagnostic` 및 읽기 전용 조회 API
- ExternalStopSignal: saturating generation + overflow latch 및 attempt ID 고갈 시 결정적 Fail-Closed 처리
- 테스트 경계: private 내부 동작은 Unit Test, public lifecycle은 Integration Test
- AUD-01 수정과 검증에 필요한 정확히 3개 파일

이번 작업은 승인된 설계를 실제 코드로 구현하고 테스트하는 단계다.

## 2. 저장소 및 기준 상태

- Repository: `C:\projects_ai\gantry`
- Branch: `master`
- Base HEAD: `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- Mission: 05 / Phase B-2 / Slice B-2.1 / AUD-01
- 구현 모드: APPROVED IMPLEMENTATION
- Git 정책: 구현·검증만 수행. Stage / Commit / Push / Fetch / Pull / Reset 금지.

기준 HEAD가 다르면 중단하고 실제 상태를 보고한다. HEAD가 예상값과 같더라도 현재 Working Tree를 깨끗하다고 가정하지 않는다.

B-2.1 기존 구현은 미커밋 변경으로 남아 있다. 반드시 `git diff HEAD`를 확인하여 기존 변경을 보존한다.

사전 점검 명령:

```powershell
git status --short --untracked-files=all
git branch --show-current
git rev-parse HEAD
git diff --name-status HEAD
git diff --cached --name-status
git diff --check
```

기존 B-2.1 tracked 변경은 보고서 기준 정확히 6개 파일이다.

1. `apps/daemon/src/main.rs`
2. `crates/gantry-app/src/daemon/mod.rs`
3. `crates/gantry-app/src/daemon/ports.rs`
4. `crates/gantry-app/src/service.rs`
5. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
6. `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`

## 3. 승인된 AUD-01 변경 파일 — 정확히 3개

AUD-01 구현을 위해 추가 수정할 수 있는 파일은 아래 세 개뿐이다.

1. `crates/gantry-app/src/daemon/mod.rs`
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
3. `apps/daemon/src/main.rs`

주의:
- 앞의 두 파일은 기존 B-2.1 구현 변경이 이미 존재한다. 기존 변경 위에 AUD-01 보완을 적용한다.
- `apps/daemon/src/main.rs`도 기존 B-2.1 변경 위에 운영 진단 출력만 추가한다.
- 기존 여섯 파일 중 위 세 개가 아닌 파일은 이번 구현 과정에서 수정하지 않는다.
- 새 파일 생성 및 기존 문서 수정 금지.
- `Cargo.toml`, `Cargo.lock`, migrations, schema, dependency 변경 금지.
- 공개 API 추가는 아래에서 명시적으로 승인된 읽기 전용 RuntimeDiagnostic 조회에 한정한다.
- `ports.rs`, `service.rs`, storage integration test는 수정하지 않는다.

구현 시작 전에 기존 여섯 파일의 `git diff HEAD`와 실제 파일 상태를 기록한다. 작업 종료 시 나머지 네 개의 기존 파일이 시작 시점과 바이트 단위로 동일한지 확인한다.

## 4. 필수 참조 설계

다음 설계 문서의 최종 결정을 구현한다.

1. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW.md`
2. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-ADDENDUM.md`
3. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-FINAL-ADDENDUM.md`
4. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`

설계 문서 사이에 표현 차이가 있으면 Final Addendum의 결정을 우선하되, 실제 코드 타입/호출 경로와 모순되면 임의로 추정하지 말고 구현을 멈추고 보고한다.

## 5. AUD-01 핵심 구현 — Attempt Identity / Promotion / Rollback

### 5.1 Private attempt identity

`AdmissionState`에 private `shutdown_attempt_id: u64`를 추가한다.

- 초기값은 0.
- 새 Shutdown attempt를 시작하거나 `RefuseIfBusy`에서 Drain으로 승격할 때만 새 ID를 할당한다.
- 증가 연산은 오직 `checked_add(1)`을 사용한다.
- `wrapping_add()` 사용 금지.
- overflow 시 `SHUTDOWN_ATTEMPT_ID_OVERFLOW` 오류를 반환하며 상태, mode, phase, attempt ID, event queue를 변경하지 않는다.
- 중복 요청 병합 및 rollback은 attempt ID를 증가시키지 않는다.
- 마지막 유효 ID `u64::MAX`로 시작된 attempt는 rollback할 수 있어야 한다. rollback에 counter 증가를 요구하지 않는다.

다음 진입 경로의 증가 규칙을 모두 구현한다.

1. `request_shutdown(RefuseIfBusy)`의 Ready 진입
2. `request_shutdown(Drain)`의 Ready 진입
3. `request_shutdown(Drain)`의 Draining + RefuseIfBusy 승격
4. `check_idle_shutdown()`의 Ready → Draining(RefuseIfBusy)
5. `process_control_event(RefuseIfBusy)`가 직접 Ready에서 시작하는 경로
6. `process_control_event(Drain)`의 직접 Ready 진입 또는 ExternalStopSignal에 의한 RefuseIfBusy → Drain 승격

이미 활성화된 동일 mode의 재진입/병합은 기존 attempt ID를 재사용한다.

### 5.2 Send-before-mutate

실제 channel이 `std::sync::mpsc::channel()`의 unbounded MPSC임을 확인한 후, 다음 순서를 적용한다.

1. Admission mutex 획득
2. 현재 state / mode / `shutdown_in_progress` 검증
3. 필요한 경우 `checked_add(1)` 수행
4. `control_tx.send(event)` 수행
5. send 성공 후에만 state, mode, phase, attempt ID 반영
6. mutex 해제
7. `RequestAccepted` 반환

Send 실패 시 admission 상태와 attempt ID는 변경되지 않아야 하며 `DAEMON_CONTROL_CHANNEL_CLOSED`를 반환한다.

실제 channel 타입 또는 receiver ownership이 설계 문서와 다르면 lock 범위를 임의로 적용하지 말고 중단 후 보고한다.

### 5.3 Mode-aware Drain behavior

- Ready + 새 Drain: send 성공 후 새 Drain attempt 시작.
- Draining + active Drain: 기존 Drain에 coalesce. 새 이벤트 및 새 attempt ID 불필요. 기존 deadline 보존.
- Draining + RefuseIfBusy: 새 ID를 계산하고 Drain event를 enqueue한 뒤 Drain으로 승격.
- Draining + `active_shutdown_mode == None` 또는 상태 불일치: 성공으로 병합하지 말고 결정적 오류 반환.
- Stopped / FailedClosed: 기존 unavailable / terminal 계약 유지.

### 5.4 Conditional rollback

Private `RollbackOutcome`을 사용하여 최소한 다음을 구분한다.

- `RolledBackToReady`
- `SupersededByDrain { timeout_secs }`
- `AlreadyTerminal(DaemonState)`
- `AttemptMismatch { ... }`

필요하다면 실제 타입에 맞춰 필드를 조정할 수 있지만, 결과 의미는 합쳐서는 안 된다.

전용 `rollback_shutdown_if_attempt(expected_attempt_id, expected_mode)` helper는 단일 admission mutex 안에서 다음을 검증한다.

- state가 Draining
- `shutdown_in_progress == true`
- active mode가 expected mode와 일치
- attempt ID가 expected ID와 일치

조건이 모두 맞을 때만 Ready rollback을 수행한다.

`transport.resume_ready()`는 `RolledBackToReady`에서만 호출한다. Drain 승격, 종단 상태 또는 attempt mismatch에서 호출하면 안 된다.

Idle 및 RefuseIfBusy 경로의 모든 무조건적인 Ready rollback을 이 helper로 대체한다.

### 5.5 이전 RefuseIfBusy 오류와 승격된 Drain

- Busy 결과와 Storage error를 구분한다.
- 승격 전에 RefuseIfBusy가 실패하면 기존 rollback/오류 계약을 유지한다.
- Drain 승격 후 Busy가 발생하면 stale rollback을 거부하고 Drain 이벤트가 다음 event loop iteration에서 실행되도록 한다.
- Drain 승격 후 Storage error가 발생하면 원본 오류를 RuntimeDiagnostic에 `superseded_by_drain=true`로 기록하고 Drain 처리를 계속한다.
- Storage error를 성공으로 바꾸거나 무시하지 않는다.
- `cleanup_errors`를 비치명적 runtime error accumulator로 사용하지 않는다.
- HeartbeatLost 및 FatalStorageFencing은 이 경로에 흡수하지 않고 즉시 기존 Fail-Closed 처리한다.

`run_until_stopped_inner()`는 event 처리 및 idle check의 오류를 무조건 버리지 않는다. terminal / non-terminal 여부를 기존 state 계약으로 구분하되, 비치명적 Storage 오류의 진단 기록이 먼저 완료되어야 한다.

오류 분류는 실제 `AppError` 타입과 기존 오류 kind를 확인하여 구현한다. 문자열 부분 일치만으로 치명/비치명을 판별하지 않는다.

## 6. RuntimeDiagnostic — 승인된 읽기 전용 운영 API

### 6.1 저장 구조

`crates/gantry-app/src/daemon/mod.rs`에 RuntimeDiagnostic 및 bounded accumulator를 구현한다.

- 최대 보관량: 32건
- 자료구조: `VecDeque` 등 bounded FIFO
- 연속 동일 `(source, error identity, superseded_by_drain)`은 occurrences를 saturating 증가하여 압축
- 32건 초과 시 가장 오래된 항목 제거
- RuntimeDiagnostic 저장 mutex는 admission mutex와 분리된 leaf lock
- runtime diagnostic lock을 잡은 상태에서 storage, transport, admission 또는 외부 callback을 호출하지 않는다.
- 진단 저장은 cleanup_errors와 완전히 분리한다.

### 6.2 진단 필드 및 오류 보안

기존 `AppError`의 실제 Clone/Serialize/Debug/Display 특성을 먼저 확인한다.

`AppError` 전체를 무조건 Serialize하거나 raw message를 stderr/IPC로 출력하지 않는다.

진단 레코드는 가능한 범위에서 다음 구조 정보를 보존한다.

- source
- error kind / operation
- 제한된 진단 메시지 또는 안전한 오류 설명
- occurred_at (기존 ClockPort/clock으로부터 UTC 시각)
- occurrences
- superseded_by_drain

보안 원칙:

1. SQL bind 값, credentials, tokens, secrets, 원문 경로, 사용자 데이터 등 민감정보를 외부 출력하지 않는다.
2. 내부 오류 원인을 보존하되 stderr JSON에는 allowlist 기반의 safe projection만 출력한다.
3. `AppError`를 Serialize할 수 없다는 이유로 Cargo dependency를 추가하지 않는다.
4. 기존 crate dependency가 허용하지 않는 경우 JSON 변환은 `apps/daemon/src/main.rs`에서 기존 사용 가능한 serializer를 이용한다.
5. serializer가 없거나 안전한 출력이 불가능하면 dependency를 추가하지 말고 해당 제한을 보고한다. 다만 이 경우 3개 파일 범위 내에서 가능한 안전한 대체 표현을 우선 검토한다.

### 6.3 오류 기록 시점

최소 다음 오류를 runtime diagnostics에 기록한다.

- check_idle_shutdown의 transient Storage error
- process_control_event(RefuseIfBusy)의 transient Storage error
- process_control_event(Drain)의 transient Storage error
- ExternalStopSignal에 의한 attempt ID exhaustion
- 운영 관찰이 필요한 기타 비종단 오류

Expected Busy / ENGINE_BUSY_ACTIVE_WORK 및 정상적인 ENGINE_DRAINING 거부는 기본적으로 diagnostic noise로 기록하지 않는다.

`superseded_by_drain`은 기록 시점에 확인된 `RollbackOutcome`을 기준으로 정한다. 나중에 현재 state를 조회하여 추측하지 않는다.

명시적 API 요청의 attempt overflow는 호출자에게 원본 오류를 반환한다. 필요 시 진단에도 기록하되 중복 기록 정책을 명확히 한다.

### 6.4 읽기 전용 조회 API

승인된 additive API는 다음이다.

- `OwnedDaemonSession::runtime_diagnostics()`
- `DaemonControlRef::runtime_diagnostics()`

반환값은 읽기 전용 snapshot이어야 한다. 외부 호출자가 내부 VecDeque나 mutex guard를 변경할 수 있으면 안 된다.

기존 공개 API의 의미/시그니처를 변경하지 않는다.

## 7. ExternalStopSignal overflow 안전성

### 7.1 두 counter 분리

다음 둘을 별도 개념으로 유지한다.

- `ExternalStopSignal` generation
- `AdmissionState.shutdown_attempt_id`

서로 같은 counter로 사용하지 않는다.

### 7.2 Signal generation 구현

Win32 console handler에서 호출되는 `notify()`는 계속 다음만 수행한다.

- atomic 연산
- lock 없음
- allocation 없음
- I/O 없음
- logging 없음
- blocking wait 없음

Generation은 wrapping하지 않는다.

최종 설계에 따라 saturating CAS와 `overflow_pending: AtomicBool` latch를 사용한다.

- generation < `u64::MAX`: CAS로 1 증가
- generation == `u64::MAX`: latch를 true로 설정
- `has_pending_since()`는 generation과 overflow latch 모두 확인
- consumer는 latch를 atomic swap으로 소비
- consume와 notify가 경쟁해도 새 notification이 유실되지 않아야 한다.
- 추가 notification이 없으면 무한 busy loop가 없어야 한다.

CAS loop는 lock-free일 수 있지만 wait-free라고 주장하지 않는다. handler의 bounded/non-blocking 특성을 정확히 기술한다.

### 7.3 Attempt ID exhaustion에 대한 OS signal

명시적 API와 OS signal을 구분한다.

명시적 API:
- 새 attempt가 필요한데 ID가 u64::MAX이면 Err(SHUTDOWN_ATTEMPT_ID_OVERFLOW)
- state, mode, phase, queue 변경 없음
- RequestAccepted 금지

OS signal:
- 이미 활성 Drain이 있으면 해당 Drain의 attempt ID와 deadline을 재사용하여 signal intent를 흡수한다.
- 새 attempt가 필요하지만 ID가 u64::MAX이면 signal을 반복 retry하지 않는다.
- 단 한 번 결정적으로 terminal FailedClosed 경로로 전환한다.
- false StoppedCleanly 금지
- overflow 원인을 RuntimeDiagnostic에 기록한다.
- 실제 terminal failure reason과 cleanup failure를 구분한다.

### 7.4 Fencing 및 cleanup 소유권 원칙

Attempt ID exhaustion 자체를 Singleton ownership loss로 간주하지 않는다.

- `DbSingletonOwnership::VerifiedOwned`이면 기존 fencing 검증 및 canonical cleanup 계약에 따라 DB Singleton lock을 안전하게 해제할 수 있는지 확인하고, 기존 정책대로 수행한다.
- `LostOrUncertain`이면 기존 정책대로 DB release를 생략한다.
- OS guard release, transport stop, heartbeat join 순서는 기존 canonical cleanup 순서를 보존한다.
- attempt overflow만을 이유로 `LostOrUncertain`으로 위조하지 않는다.
- cleanup 자체가 실패한 경우에만 cleanup error를 cleanup_errors에 기록한다.
- 최종 상태 및 종료 코드는 FailedClosed / non-zero로 처리한다.

## 8. Unit Test / Integration Test 경계

### 8.1 Unit Tests

파일:
`crates/gantry-app/src/daemon/mod.rs`

기존 `#[cfg(test)] mod tests`가 없으면 해당 파일 안에 추가한다.

Private 직접 접근이 필요한 항목:

- RollbackOutcome 모든 변형
- stale attempt / ABA
- checked_add overflow
- u64::MAX boundary
- ExternalStopSignal saturation / overflow latch
- notify/consume 경쟁
- RuntimeDiagnostic ring buffer 상한 및 dedup
- Expected Busy 미기록
- cleanup_errors와 runtime diagnostics 분리
- attempt ID exhausted OS signal terminal handling

테스트만을 위한 production API를 추가하지 않는다.

### 8.2 Integration Tests

파일:
`crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

신규 AUD-01 테스트에서 private `process_control_event()`를 직접 호출하지 않는다.

다음 public lifecycle을 사용한다.

- `request_shutdown()`
- `run_until_stopped()`
- `run_until_stopped_with_signal()`
- `control_handle()`
- public state / phase / diagnostics / cleanup 조회 API

기존 Integration Test가 이미 `process_control_event()` 공개 메서드에 의존한다면 이번 작업에서 기존 공개 API를 파괴적으로 변경하지 않는다. 신규 테스트만 실제 event loop 경로를 사용한다.

### 8.3 필수 회귀 테스트

다음 시나리오를 결정론적으로 구현한다.

- TEST-01: Idle Auto-Shutdown vs Drain promotion (Busy 및 Storage Error)
- TEST-02B-1: RefuseIfBusy 사전 검사 통과 후 queue 대기 중 Drain promotion
- TEST-02B-2: RefuseIfBusy 처리 중 barrier에서 Drain promotion (Busy 및 Storage Error)
- TEST-02B-3: Promotion-first 및 Rollback-first
- TEST-03: Duplicate Drain coalescing 및 deadline preservation
- TEST-04: control receiver closed / SendError / phantom Draining 방지
- TEST-05: stale rollback / ABA
- UT Attempt overflow: `u64::MAX - 1` → `u64::MAX` 성공, 다음 attempt는 fail-closed
- UT Signal overflow: generation saturation, overflow latch, 동시 notify/consume
- UT RuntimeDiagnostic: max 32, FIFO eviction, occurrences compression
- UT Signal + attempt exhaustion: terminal FailedClosed, 단 1회 처리, busy loop 없음

모든 concurrency test에서 `thread::sleep()` 기반 타이밍 추정 금지. Barrier, channel, latch, VirtualClock 및 실제 상태 확인을 사용한다.

MockStorage 호출 순서는 실제 함수 호출 경로와 일치해야 한다. `request_shutdown(RefuseIfBusy)`의 사전 DB 검사 결과가 Quiescent가 되어야 다음 단계의 RefuseIfBusy event가 큐에 들어간다는 점을 반영한다.

TEST-02B-1과 TEST-02B-2의 storage call count 및 event dequeue 순서를 테스트별로 명시하고 검증한다.

## 9. 운영 stderr JSON — apps/daemon/src/main.rs

`run_until_stopped_with_signal()` 반환 직후, session이 drop되기 전에 snapshot을 읽는다.

다음 조건 중 하나라도 참이면 stderr에 단일 라인 구조화 JSON을 출력한다.

- runtime diagnostics가 비어 있지 않음
- cleanup errors가 비어 있지 않음
- final state가 FailedClosed

출력 목적:

- runtime diagnostic
- terminal failure reason
- cleanup failure

규칙:

- stdout의 `daemon_ready` 메시지 및 readiness 계약 변경 금지
- 기존 exit code 계약 보존: Stopped 성공은 기존 정상 코드, FailedClosed는 기존 실패 코드
- 민감정보를 포함한 raw AppError 또는 cleanup error를 그대로 JSON에 넣지 않는다.
- allowlist 기반 safe JSON projection을 사용한다.
- 기존 `serde_json` 또는 현재 crate의 직접 dependency를 확인한다.
- Cargo manifest/lock 변경 및 dependency 추가 금지
- serialization이 불가능하면 안전한 필드만 수동으로 매핑하되 escaping은 기존 serializer를 우선 사용한다.
- 운영 출력은 종료 시점 snapshot이며 실시간 스트리밍을 주장하지 않는다.

## 10. 변경 금지 사항

승인된 정확히 3개 파일 외에는 생성·수정·삭제·이동하지 않는다.

금지:

- `crates/gantry-app/src/daemon/ports.rs` 수정
- `crates/gantry-app/src/service.rs` 수정
- `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs` 수정
- 기타 기존 6개 구현 파일 중 나머지 3개 파일 수정
- 새 파일 생성
- Cargo.toml / Cargo.lock 변경
- DB schema / migration 변경
- dependency 추가
- 공개 API 추가(승인된 RuntimeDiagnostic 읽기 전용 API 제외)
- 기존 B-1 Singleton / Fencing / Heartbeat 계약 약화
- AUD-02, AUD-03, AUD-04의 독립적인 범위 확대
- Git Stage / Commit / Push / Fetch / Pull / Reset
- branch 변경

승인 범위 밖 수정이 반드시 필요하면 중단하고 사유 및 최소 변경 제안을 보고한다.

## 11. 검증 명령

구현 후 다음을 실행한다.

```powershell
cargo fmt --all -- --check

cargo test -p gantry-app --lib --offline

cargo test -p gantry-app --test daemon_lifecycle_and_shutdown --offline

cargo test -p gantry-storage --test mission_05_b1_startup_recovery --offline

cargo test --workspace --offline

cargo clippy --workspace --all-targets --offline -- -D warnings

cargo build -p gantry-daemon -p gantry-cli -p gantry-desktop --offline

git diff --check
```

실제 test target이 다르면 정확한 target을 확인하고 보고한다.

FAIL을 skip하거나 테스트 강도를 낮추지 않는다. 실행하지 못한 검증은 NOT RUN이다.

## 12. 변경 범위 및 종료 확인

작업 전과 후의 Git 상태를 비교한다.

- HEAD가 기준값과 동일한가?
- Staged 변경이 없는가?
- AUD-01 추가 수정이 정확히 승인된 3개 파일에만 발생했는가?
- 기존 6개 B-2.1 변경 중 나머지 3개 파일은 시작 상태와 바이트 단위로 동일한가?
- 기존 문서가 수정/삭제/이동되지 않았는가?
- 새 파일이 생성되지 않았는가?
- Cargo manifest / lockfile / migrations 변경이 없는가?
- Commit / Push가 없는가?

최종 `git status --short --untracked-files=all`, `git diff --name-status HEAD`, `git diff --cached --name-status`를 보고한다.

## 13. 최종 구현 보고서

이번 승인 범위에서는 별도의 결과 문서 파일을 추가 생성하지 않는다. 아래 형식으로 작업 결과를 최종 응답에 보고한다.

`Mission 05 — Phase B-2.1 AUD-01 Implementation Report`

필수 항목:

1. 시작/최종 HEAD 및 Git 상태
2. 정확히 3개 파일의 변경 요약
3. Attempt ID / overflow 구현 결과
4. Drain promotion / rollback 구현 결과
5. RuntimeDiagnostic 구조 및 운영 API
6. 오류 분류 및 보존 결과
7. ExternalStopSignal saturation / overflow 처리
8. OS signal attempt exhaustion 및 fencing/cleanup 결과
9. Unit / Integration Test 분리 및 실행 결과
10. 테스트별 PASS / FAIL / NOT RUN
11. stderr JSON 보안 allowlist 검증
12. 기존 B-1 안전성 및 B-2.1 기능 보존
13. 승인 범위 준수 여부
14. 잔여 위험 및 후속 항목
15. 최종 판정

판정:

- `PASS`
- `PASS_WITH_NON_BLOCKING_RISKS`
- `BLOCKED`

검증되지 않은 사항을 PASS로 보고하지 않는다.

## 14. 최종 실행 경계

이번 작업은 AUD-01의 승인된 구현 및 검증까지 수행한다.

구현이 완료되면 중단한다.

Commit / Push는 수행하지 않는다.

독립 재감사 전까지 Git 기록을 변경하지 않는다.

**승인된 정확히 3개 파일만 수정하고, 기존 6개 B-2.1 변경과 Phase B-1 안전성 계약을 보존하라.**
