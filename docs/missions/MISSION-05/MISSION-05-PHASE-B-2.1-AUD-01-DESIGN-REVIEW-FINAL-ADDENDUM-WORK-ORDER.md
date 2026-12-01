# Mission 05 — Phase B-2.1 AUD-01 Final Design Review Addendum Work Order

## 1. 작업 목적

기존 AUD-01 설계 검토 및 Addendum에서 확정한 Candidate B를 최종 보완한다.

기존 선택안:

- Private monotonic `shutdown_attempt_id`
- `checked_add(1)` 기반 overflow Fail-Closed
- Mode Promotion
- In-Lock Send-Before-Mutate
- Attempt-Guarded Rollback
- Private `RollbackOutcome`
- 결정론적 회귀 테스트

이번 최종 보완은 다음 세 가지 문제를 해결하는 것이다.

1. **ADD-FINAL-01 — Runtime Storage Error Preservation:** 비종단 Storage 오류가 `run_until_stopped_inner()`에서 조용히 소실되는 문제
2. **ADD-FINAL-02 — ExternalStopSignal at Attempt ID Exhaustion:** `shutdown_attempt_id` overflow 상황에서 OS 종료 신호가 반복 처리되거나 유실될 수 있는 문제
3. **ADD-FINAL-03 — Private Method Test Boundary:** private `process_control_event()`를 외부 Integration Test에서 직접 호출하려는 테스트 설계 문제

이번 작업은 STRICT READ-ONLY / DESIGN ONLY다.

코드 및 테스트 구현은 하지 않는다. 실제 소스, 기존 Addendum, 독립 감사 보고서를 근거로 세 문제의 설계를 확정한다.

---

## 2. 기준 문서 및 저장소

Repository:

`C:\projects_ai\gantry`

예상 Branch:

`master`

예상 HEAD:

`0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`

필수 참조 문서:

1. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`
2. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW.md`
3. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-ADDENDUM.md`
4. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-ADDENDUM-WORK-ORDER.md`

실제 Git 상태를 READ-ONLY로 확인한다.

```powershell
git status --short --untracked-files=all
git branch --show-current
git rev-parse HEAD
git diff --name-status HEAD
git diff --cached --name-status
git diff --check
```

반드시 `git diff HEAD`를 기준으로 미커밋 구현을 분석한다.

기존 B-2.1 구현 변경은 승인된 6개 파일이다.

1. `crates/gantry-app/src/daemon/ports.rs`
2. `crates/gantry-app/src/daemon/mod.rs`
3. `crates/gantry-app/src/service.rs`
4. `apps/daemon/src/main.rs`
5. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
6. `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`

이 파일들을 수정하지 않는다.

---

## 3. ADD-FINAL-01 — Runtime Storage Error Preservation

### 3.1 문제 정의

기존 Addendum은 다음을 제안했다.

- `process_control_event(RefuseIfBusy)` 또는 `check_idle_shutdown()`에서 발생한 원본 Storage error를 그대로 반환한다.
- Rollback이 실패해 Drain으로 승격된 경우에도 Storage error를 보존한다.
- `cleanup_errors`에는 비치명적인 Storage error를 추가하지 않는다.

그러나 실제 `run_until_stopped_inner()`의 오류 처리 경계를 보면 `process_control_event()`가 반환한 오류가 현재 DaemonState가 Ready 또는 Draining이라는 이유로 소비되고, 운영 환경에서 별도 진단 없이 사라질 수 있다.

또한 `check_idle_shutdown()`에서 발생한 오류를 다음과 같이 처리하는 구조가 있는지 확인한다.

```rust
if let Ok(Some(final_state)) = self.check_idle_shutdown() {
    return final_state;
}
```

이 구조에서는 `Err(storage_error)`가 호출자에게 전달되지 않고 버려질 수 있다.

이번 검토의 목적은 단순히 함수가 `Err`를 반환하는 것에 그치지 않고, **운영 경로에서 오류 원인이 실제로 보존되고 관찰 가능하도록 만드는 설계**를 확정하는 것이다.

### 3.2 실제 코드 확인

다음 경로를 직접 추적한다.

- `OwnedDaemonSession::check_idle_shutdown()`
- `OwnedDaemonSession::process_control_event()`
- `OwnedDaemonSession::run_until_stopped_inner()`
- `OwnedDaemonSession::run_until_stopped()`
- `OwnedDaemonSession::Drop`
- `AppError`의 소유권, Clone 및 Display 구현
- `DaemonControlHandle` 및 `DaemonControlRef`
- `SharedControlState`
- 기존 상태 조회 및 진단 API
- 앱 및 Daemon Composition Root에서 `run_until_stopped()` 반환 후 수행하는 동작

다음 질문에 답한다.

1. `check_idle_shutdown()`의 Storage error가 어떤 경로에서 사라지는가?
2. `process_control_event()`가 반환한 Storage error는 어떤 경로에서 사라지는가?
3. event loop가 비종단 오류와 종단 오류를 구분하는 현재 기준은 무엇인가?
4. 오류를 `cleanup_errors`에 저장하지 않고 운영자가 관찰할 수 있는 기존 수단이 있는가?
5. 기존 로그 또는 진단 포트가 실제로 존재하는가?
6. `gantry-app`에 logging dependency가 없다는 사실만으로 오류 기록 방법이 없다고 단정하지 말고 workspace 전체의 기존 진단 경로를 확인했는가?
7. 오류를 보존하기 위해 최소한의 API 또는 필드 확장이 필요한가?

### 3.3 오류 분류 계약

다음 오류 종류를 구분한다.

| 종류 | 예시 | 요구 동작 |
|---|---|---|
| Expected Busy | 활성 작업, 활성 DB lock | 정상적인 비종단 거부 또는 rollback |
| Transient Storage Error | DB 일시 접근 오류 | 오류 원인 보존 및 명확한 재시도/상태 정책 |
| Ownership Uncertain | Singleton ownership 검증 불확실 | 기존 Fail-Closed 정책 유지 |
| FatalStorageFencing | fencing 위반 | 기존 Fail-Closed 및 canonical failure cleanup |
| HeartbeatLost | heartbeat 상실 | 기존 Fail-Closed 처리 |

Busy 결과와 Storage error를 동일하게 취급하지 않는다.

특히 다음 계약을 지킨다.

- 비치명적인 Storage error를 `cleanup_errors`에 무조건 추가하지 않는다.
- Storage error를 단순히 `let _ = err` 또는 `Err(_) => continue`로 버리지 않는다.
- Drain 승격으로 인해 기존 RefuseIfBusy 처리가 중단되더라도 원래 오류의 진단 가치가 사라지면 안 된다.
- Storage error 때문에 Drain event가 소비되지 않거나 event loop가 무한 반복되면 안 된다.
- FatalStorageFencing 및 HeartbeatLost는 일반 비종단 Storage error 경로에 흡수하면 안 된다.

### 3.4 진단 보존 방식 비교

다음 대안을 실제 아키텍처에 맞게 비교한다.

**Candidate A — Existing Diagnostic Channel Reuse**

기존 event, error reporting, structured diagnostic 또는 application logging 경로가 있다면 재사용한다.

**Candidate B — Private Runtime Diagnostic Accumulator**

OwnedDaemonSession 또는 적절한 shared runtime 경계에 비종단 오류를 보존한다.

다만 다음을 확인한다.

- 세션 종료 전 관찰 가능한가?
- 운영 Composition Root에서 읽을 수 있는가?
- bounded storage 또는 마지막 오류 보존 정책이 있는가?
- 반복 Storage error로 메모리가 무한 증가하지 않는가?
- 원본 오류 메시지 및 operation 정보가 보존되는가?
- mutex 경합이나 Drop 동작을 복잡하게 만들지 않는가?

**Candidate C — Explicit Error Propagation**

기존 `run_until_stopped()` 또는 내부 event loop의 결과 계약을 변경하는 방안을 검토한다.

- 외부 호출자가 오류를 받을 수 있는가?
- 기존 API 및 G03 테스트에 미치는 영향은 무엇인가?
- B-2.2/B-2.3 IPC lifecycle과 호환되는가?
- clean shutdown 결과와 runtime diagnostic을 혼동하지 않는가?

**Candidate D — Fail-Closed on Uncertain Storage Error**

Storage error를 단순 retry하지 않고 해당 Shutdown attempt를 실패시키는 방안을 검토한다.

- 실제 작업 안전성에 필요한가?
- 기존 OQ-M05-02 timeout/uncertainty 계약과 충돌하는가?
- `FailedClosed` 및 canonical cleanup이 안전한가?
- 오류를 보존하면서 false clean stop을 막을 수 있는가?

가장 적은 코드를 추가하는 방안보다 운영 진단 가능성과 상태 안전성을 함께 충족하는 방안을 선택한다.

### 3.5 필수 불변식

- 비종단 Storage error가 아무 진단도 남기지 않고 사라지면 안 된다.
- 동일 오류를 중복 기록해도 무한 누적되지 않아야 한다.
- Cleanup 오류와 Runtime diagnostic 오류를 구분해야 한다.
- Drain 승격에 의해 이전 RefuseIfBusy 처리가 중단되어도 원래 Storage error를 보존해야 한다.
- 오류 보존 때문에 Drain event가 실행되지 않으면 안 된다.
- FatalStorageFencing 및 HeartbeatLost는 기존 Fail-Closed 경로를 유지해야 한다.
- StoppedCleanly는 실제 canonical cleanup 성공 이후에만 설정되어야 한다.

---

## 4. ADD-FINAL-02 — ExternalStopSignal at Attempt ID Exhaustion

### 4.1 문제 정의

기존 설계는 `shutdown_attempt_id`의 증가에 `checked_add(1)`을 사용하고 `u64::MAX` 도달 시 새 Shutdown attempt를 거부한다.

이 정책은 명시적인 API 요청에는 적절하다.

그러나 OS Console Control Handler가 `ExternalStopSignal::notify()`를 호출하는 경우도 같은 attempt ID 증가 경로를 사용한다면 다음 문제가 생길 수 있다.

1. ExternalStopSignal 발생
2. Event loop가 pending signal을 관찰
3. Drain attempt 생성 시도
4. `checked_add(1)` 실패
5. 오류 반환
6. 현재 signal의 소비 여부가 불명확
7. 동일 signal이 계속 pending으로 남아 반복 처리될 가능성

반대로 signal을 먼저 소비하면 실제 shutdown attempt를 만들지 못한 상태에서 OS 종료 요청이 유실될 수 있다.

또한 `ExternalStopSignal` 자체가 `AtomicU64::fetch_add()`로 generation을 관리한다면 signal generation의 overflow도 별도로 검토해야 한다.

### 4.2 실제 코드 추적

다음을 확인한다.

- `ExternalStopSignal`
- `notify()`
- `current_generation()`
- `has_pending()`
- `run_until_stopped_with_signal()`
- `run_until_stopped_inner()`
- `observed_gen`
- `attempt_gen`
- `consumed_gen`
- `shutdown_attempt_id`
- `process_control_event(Drain)`
- Early Shutdown 처리
- Console Control Handler

다음 두 counter는 의미가 다르므로 구분한다.

1. External signal generation
2. Internal shutdown attempt identity

서로 같은 counter이거나 동일한 overflow 정책이라고 가정하지 않는다.

### 4.3 명시적 요청과 OS Signal의 정책 분리

다음 정책을 각각 설계한다.

**Explicit API Shutdown Request**

- attempt ID overflow이면 명시적으로 오류 반환
- 상태 및 이벤트 queue 무변경
- RequestAccepted 반환 금지
- 호출자가 실패를 관찰할 수 있어야 함

**OS Console Shutdown Signal**

- Handler에서 blocking 작업 금지
- Signal notification은 non-blocking 유지
- signal이 pending 상태로 남아 무한 재시도되면 안 됨
- signal이 조용히 소비되어 shutdown 요구가 유실되면 안 됨
- overflow 상황을 event loop가 단 한 번 결정적으로 처리해야 함
- false `StoppedCleanly` 금지
- Singleton ownership/fencing 및 canonical cleanup 계약 보존

### 4.4 설계 대안

다음 대안을 비교한다.

**Candidate A — Latched Pending Signal**

- generation counter와 별도로 shutdown intent를 나타내는 latched flag를 사용하는 방안
- signal은 최소한 한 번 처리될 때까지 pending 상태를 유지
- generation counter가 최대값에 도달해도 새로운 OS shutdown intent를 표현할 수 있는지 확인
- flag clear와 동시 notify 사이의 lost update 가능성 분석

**Candidate B — Saturating Generation + Overflow Latch**

- generation이 u64::MAX에 도달하면 더 이상 wrapping하지 않는 방안
- 초과 signal을 별도 latch로 보존
- `has_pending()`이 generation 및 overflow latch를 함께 고려
- 소비 순서와 Atomic memory ordering을 검증

**Candidate C — Terminal Shutdown Intent**

- attempt ID 고갈을 일반적인 재시도 오류가 아닌 특수 terminal safety condition으로 취급
- event loop가 shutdown intent를 반복 시도하지 않도록 명시적 상태 전이 수행
- 기존 Fail-Closed 및 ownership/fencing 안전성을 보존하는 최종 처리 방식 정의

각 대안에 대해 다음을 검증한다.

- signal loss
- duplicate processing
- busy loop
- Atomic ordering
- notify와 consume 경합
- overflow 이후 retry
- 기존 Early Shutdown 호환성
- Windows Console Handler의 non-blocking 유지
- production API 변경 여부

### 4.5 필수 결정사항

최종 보고서는 다음 상황을 구체적으로 설명해야 한다.

1. `shutdown_attempt_id == u64::MAX - 1`에서 OS signal 발생
2. attempt ID가 u64::MAX가 된 이후 새로운 OS signal 발생
3. 명시적 Drain 요청과 OS signal이 동시에 발생
4. Drain timeout 직후 OS signal 발생
5. signal generation 자체가 u64::MAX에 도달
6. 동일 signal이 여러 차례 발생
7. signal 처리 중 HeartbeatLost 발생

각 상황에서 다음을 기록한다.

- signal pending 상태
- attempt ID
- generation
- event queue
- DaemonState
- ShutdownPhase
- Event loop 다음 동작
- cleanup 여부
- 최종 반환 또는 오류

overflow 상황에서 단순히 signal을 무시하거나 무한 재시도하는 설계는 허용하지 않는다.

---

## 5. ADD-FINAL-03 — Private Method Test Boundary

### 5.1 문제 정의

기존 Addendum의 일부 테스트 설계는 다음 private method를 Integration Test에서 직접 호출하도록 제안했다.

`OwnedDaemonSession::process_control_event(...)`

`crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`는 별도 integration test crate로 컴파일된다.

따라서 method가 실제로 private이라면 Integration Test에서 직접 호출할 수 없다.

이번 검토에서는 실제 visibility를 확인하고 테스트 위치를 정리한다.

### 5.2 테스트 배치 원칙

다음 원칙을 지킨다.

**Unit Test (`crates/gantry-app/src/daemon/mod.rs`)**

다음처럼 private 구현 세부사항을 직접 검증해야 하는 테스트를 배치한다.

- `rollback_shutdown_if_attempt()` 각 RollbackOutcome
- stale attempt ID
- ABA 방지
- `shutdown_attempt_id` overflow
- u64::MAX 경계
- private 상태 전이 helper
- private error classification
- signal overflow latch의 내부 atomic 동작

**Integration Test (`crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`)**

실제 public API와 session lifecycle을 통해 검증한다.

- `request_shutdown()`
- `run_until_stopped()`
- `run_until_stopped_with_signal()`
- `control_handle()`
- 공개된 상태 조회 API
- 실제 canonical cleanup 결과
- Idle Auto-Shutdown 및 RefuseIfBusy와 Drain의 동시성
- event queue가 실제 Drain을 실행하는지 확인

Integration Test에서 private method를 직접 호출하지 않는다.

### 5.3 필수 검토 사항

1. 실제 `process_control_event()` visibility 확인
2. `OwnedDaemonSession` private field 및 method visibility 확인
3. 기존 `#[cfg(test)] mod tests` 존재 여부 및 확장 가능성
4. private method 단위 검증과 integration lifecycle 검증의 경계
5. 테스트 전용 helper가 production API에 노출되지 않는지 확인
6. Unit Test에서 private state를 조작하기 위한 최소 fixture 설계
7. Integration Test에서 오류 진단을 관찰할 수 있는 기존 또는 제안 API 확인

### 5.4 필수 테스트 재배치

기존 TEST-01~TEST-05에서 다음 사항을 분류한다.

- private helper 직접 검증 → Unit Test
- 실제 event loop 경합 검증 → Integration Test
- private `process_control_event()` 직접 호출 → 제거하고 실제 event loop로 대체
- 오류 진단 결과 관찰 → 기존 public API가 있는지 우선 확인

새로운 production API를 오직 테스트 목적으로 만들지 않는다.

기존 public API만으로 검증이 불가능하다면 그 이유와 최소 API 제안을 보고한다.

---

## 6. 세 보완 사항 간 상호작용 분석

각 항목을 따로 검토한 뒤 통합 상태 전이도 작성한다.

특히 다음 경합을 분석한다.

1. Drain 승격 직후 Storage error 발생
2. Drain 승격 직후 Attempt ID overflow
3. ExternalStopSignal 발생과 attempt ID 고갈 동시 발생
4. Signal pending 중 HeartbeatLost 발생
5. Error diagnostic 기록 중 Cleanup 시작
6. Runtime error 발생 후 Drain 재요청
7. Runtime error가 기록된 상태에서 최종 StoppedCleanly 도달
8. Runtime error와 FailedClosed 동시 발생

다음 불변식을 통합해서 확인한다.

- 요청 및 signal intent 보존
- 원본 오류 관찰 가능
- Cleanup 오류와 runtime 오류의 분리
- Terminal 상태 우선순위
- Fail-Closed 및 fencing 유지
- 이벤트 소비 완료의 명확성
- 반복 처리 및 busy loop 방지

---

## 7. 기존 Candidate B의 최종 유지 여부

기존 Candidate B를 무조건 유지하지 말고, 세 보완 사항을 반영한 이후에도 안전한지 검토한다.

필수 검토 대상:

- Private `shutdown_attempt_id`
- `checked_add(1)`
- Mode Promotion
- In-Lock Send-Before-Mutate
- Attempt-Guarded Rollback
- `RollbackOutcome`
- Runtime error preservation
- ExternalStopSignal overflow policy
- Unit / Integration Test boundary

기존 설계에 추가적인 private field가 필요할 수 있다.

그러나 다음을 준수한다.

- public API 변경 최소화
- 신규 dependency 금지
- DB schema 변경 금지
- 테스트만을 위한 production API 확장 금지
- 기존 Phase B-1 Singleton/Fencing 계약 변경 금지

---

## 8. 최종 구현 후보 파일 검토

기존 구현 후보는 정확히 2개 파일이다.

1. `crates/gantry-app/src/daemon/mod.rs`
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

세 보완 사항을 해결하기 위해 추가 파일이 필요한지 확인한다.

특히 Runtime Diagnostic을 실제 운영 Composition Root에 출력해야 하는 경우 `apps/daemon/src/main.rs` 변경이 필요한지 평가한다.

추가 파일이 필요하면 다음을 보고한다.

- 파일 경로
- 필요한 이유
- 기존 2개 파일만으로 해결할 수 없는 이유
- 최소 변경 제안
- 공개 API 변경 여부

사용자 승인 없이 기존 2개 파일 범위를 확장하지 않는다.

AUD-02, AUD-03, AUD-04는 이번 수정 범위에 자동 포함하지 않는다.

---

## 9. 최종 보고서 작성

최종 보고서 경로:

`docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-FINAL-ADDENDUM.md`

보고서 제목:

`Mission 05 — Phase B-2.1 AUD-01 Final Design Review Addendum Report`

필수 포함 내용:

1. 감사 개요 및 Git Preflight
2. 기존 Candidate B 재검토
3. ADD-FINAL-01 Runtime Storage Error Preservation 결과
4. 오류 분류 및 진단 보존 정책
5. ADD-FINAL-02 ExternalStopSignal Attempt ID Exhaustion 결과
6. Signal generation 및 pending latch overflow 정책
7. 명시적 Shutdown 요청과 OS signal 정책 차이
8. ADD-FINAL-03 Unit / Integration Test Boundary 결과
9. TEST-01~TEST-05 최종 테스트 배치
10. 세 보완 사항의 상호작용 분석
11. 최종 Shutdown 상태 전이 및 오류 처리 표
12. 최종 Candidate 및 수정 파일 목록
13. 잔여 위험
14. 최종 판정

### 최종 판정

- `READY_FOR_IMPLEMENTATION`
- `READY_WITH_CONDITIONS`
- `BLOCKED`

다음 조건을 모두 충족해야 READY_FOR_IMPLEMENTATION을 선택할 수 있다.

- Runtime Storage error가 운영 경로에서 조용히 소실되지 않는다.
- ExternalStopSignal이 attempt ID 고갈 상황에서도 유실되거나 무한 재시도되지 않는다.
- Unit / Integration Test 경계가 실제 Rust visibility에 맞게 정리된다.
- 기존 AUD-01 INV-01~INV-07이 계속 충족된다.
- 구현 파일 및 API 변경 범위가 명확하게 확정된다.

READY_FOR_IMPLEMENTATION은 설계 완료 판정일 뿐 구현 승인이 아니다.

---

## 10. 실행 제한

STRICT READ-ONLY / DESIGN ONLY

허용:

- 파일 읽기 및 검색
- `git status`
- `git diff`
- `git show`
- `git log`
- 기존 코드 및 테스트 구조 분석
- 지정된 최종 Addendum 보고서 1개 생성

금지:

- 소스 코드 수정
- 테스트 코드 수정
- 신규 production 코드 작성
- Cargo test
- Cargo fmt
- Cargo clippy
- Cargo build
- 기존 문서 수정 또는 삭제
- Git Stage
- Commit
- Push
- Fetch
- Pull
- Reset
- Branch 변경
- 자동 포맷 및 자동 복구

작업 완료 후 Git 상태를 재확인한다.

기존 B-2.1 6개 구현 파일의 미커밋 변경이 그대로 보존되었는지 확인한다.

**이번 작업은 세 가지 최종 설계 보완만 수행한다. 구현을 시작하지 않는다.**