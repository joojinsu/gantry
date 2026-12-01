# Mission 05 — Phase B-2.1 AUD-01 Design Review Addendum

## 1. 작업 목적

기존 AUD-01 READ-ONLY Design Review에서 선정한 Candidate B의 설계를 보완한다.

기존 설계:
- Mode Promotion
- Private Monotonic `shutdown_attempt_id`
- In-Lock Send-Before-Mutate
- Attempt-Guarded Rollback

이번 Addendum은 다음 세 가지 미해결 설계 사항을 검증하고 확정하는 작업이다.

1. Attempt ID overflow 및 단조 증가 계약
2. Drain 승격 이후 이전 RefuseIfBusy 처리 경로의 오류 처리
3. TEST-02B의 실제 사전 검사 및 event processing 순서를 반영한 결정론적 테스트 설계

**STRICT READ-ONLY / DESIGN ONLY**

실제 소스와 테스트 코드는 수정하지 않는다.

## 2. 기준 문서 및 저장소

Repository:
`C:\projects_ai\gantry`

Branch:
`master`

예상 HEAD:
`0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`

기준 문서:

`docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW.md`

독립 감사 보고서:

`docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`

AUD-01 원본 구현 후보:

1. `crates/gantry-app/src/daemon/mod.rs`
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

실제 HEAD 및 Working Tree 상태를 READ-ONLY로 확인한다.

```powershell
git status --short --untracked-files=all
git branch --show-current
git rev-parse HEAD
git diff --name-status HEAD
git diff --cached --name-status
```

반드시 `git diff HEAD`를 기준으로 미커밋 구현을 분석한다.

## 3. ADD-01 — shutdown_attempt_id의 단조 증가 및 Overflow 안전성

기존 설계에서는 `shutdown_attempt_id: u64`를 도입하고 다음 중 하나를 사용하는 것으로 제안했다.

- `checked_add(1)`
- `wrapping_add(1)`

이 두 방식은 의미가 다르다.

`wrapping_add()`는 최댓값 이후 0으로 돌아가므로 엄격한 단조 증가 및 ABA 방지 계약을 충족하지 못한다.

따라서 `checked_add()` 기반의 fail-closed 정책을 검토한다.

### 필수 검토 사항

1. 모든 attempt ID 증가 지점을 전수 조사한다.
2. Ready → Draining 시작 시 증가 계약을 확인한다.
3. RefuseIfBusy → Drain 승격 시 증가 계약을 확인한다.
4. Idle Auto-Shutdown 시작 시 증가 계약을 확인한다.
5. Drain 직접 진입 및 ExternalStopSignal 진입의 증가 계약을 확인한다.
6. rollback은 attempt ID를 증가시키지 않는 것이 적절한지 검증한다.
7. 기존 attempt ID와 새로운 attempt ID가 절대로 혼동되지 않도록 한다.

### 필수 불변식

- `shutdown_attempt_id`는 감소하거나 순환하지 않는다.
- 모든 새로운 Shutdown attempt는 고유한 ID를 가져야 한다.
- 이전 attempt의 rollback이 새로운 attempt에 영향을 주면 안 된다.
- `u64::MAX`에서 새 attempt를 시작할 수 없다.
- overflow 시 상태 변경 및 이벤트 enqueue가 없어야 한다.
- overflow 때문에 `RequestAccepted`가 반환되면 안 된다.

### 원자성 검토

다음 순서를 분석한다.

1. Admission mutex 획득
2. 현재 상태 및 Shutdown mode 검증
3. `checked_add(1)` 수행
4. 이벤트 enqueue 가능 여부 확인
5. 이벤트 전송
6. 새로운 attempt ID와 Shutdown 상태 반영
7. mutex 해제
8. RequestAccepted 반환

주의:

실제 Send-Before-Mutate 설계와 `checked_add()` 계산의 순서를 정확히 확정해야 한다.

권장 계약은 다음과 같다.

- `next_attempt_id` 계산은 상태 변경 전 수행한다.
- overflow이면 이벤트 전송 및 상태 변경을 수행하지 않는다.
- 이벤트 전송이 실패해도 상태 변경이 없어야 한다.
- 이벤트 전송이 성공한 경우 계산된 ID로 상태를 전환한다.
- 성공 응답은 이벤트 전달과 상태 전환이 끝난 후 반환한다.

단, 이벤트 enqueue 이후 상태 전환 전에 panic 또는 프로세스 종료가 발생할 수 있는 경계도 설명한다. Rust panic 및 프로세스 종료의 실제 안전성 계약을 확인하고 과도한 원자성을 주장하지 않는다.

### Overflow 테스트 설계

다음 검증을 설계한다.

- `shutdown_attempt_id = u64::MAX - 1`에서 새로운 attempt를 시작한다.
- 새 ID가 `u64::MAX`가 되는 것이 허용되는지 확인한다.
- 다음 attempt에서 overflow가 발생하는지 확인한다.
- overflow 시 state, active_shutdown_mode, shutdown_phase, event queue가 변경되지 않는지 확인한다.
- `RequestAccepted`가 반환되지 않는지 확인한다.

내부 상태를 테스트하기 위해 기존 접근 경계로 충분한지 확인한다.

불가피한 경우에만 `#[cfg(test)]` 내부 단위 테스트를 제안하고 production API를 추가하지 않는다.

## 4. ADD-02 — Drain 승격 이후 RefuseIfBusy 오류 처리

기존 설계에서는 RefuseIfBusy 처리 중 Drain으로 승격되면 이전 attempt의 rollback을 거부하도록 제안했다.

그러나 다음 오류 경계가 아직 충분히 정의되지 않았다.

- `check_quiescent()`가 Busy 결과를 반환
- `check_quiescent()`가 Storage error를 반환
- 그 사이 다른 스레드가 RefuseIfBusy를 Drain으로 승격
- 기존 RefuseIfBusy 처리 경로가 오류를 반환하거나 event loop를 종료시킬 가능성

이번 검토는 실제 `run_until_stopped_inner()` 및 `process_control_event()`의 오류 처리 계약을 근거로 수행한다.

### 실제 소스 추적

다음을 직접 확인한다.

- `process_control_event(RefuseIfBusy)`
- `process_control_event(Drain)`
- `run_until_stopped_inner()`
- event receiver 처리 루프
- 비종단 오류 판정 경로
- FatalStorageFencing 및 HeartbeatLost 경로
- `control.check_quiescent()`
- 기존 오류 및 진단 정보 보존 수단

기존 Addendum 설계의 의사코드를 그대로 정답으로 간주하지 않는다.

### 반드시 구분할 오류 상황

| 상황 | 기존 attempt 상태 | 기대 처리 |
|---|---|---|
| RefuseIfBusy Busy, 승격 없음 | RefuseIfBusy | 기존 rollback 및 기존 오류 계약 |
| RefuseIfBusy Storage error, 승격 없음 | RefuseIfBusy | 기존 오류 처리 계약 유지 |
| RefuseIfBusy Busy, Drain 승격 완료 | Drain | 이전 rollback 거부 후 Drain 처리 계속 |
| RefuseIfBusy Storage error, Drain 승격 완료 | Drain | 이전 attempt의 stale rollback 금지 및 Drain 처리 책임 보장 |
| FatalStorageFencing | 모든 상태 | 기존 Fail-Closed 유지 |
| HeartbeatLost | 모든 상태 | 기존 Fail-Closed 유지 |

### 핵심 질문

1. Rollback이 false를 반환했다는 사실만으로 Drain 승격을 확정할 수 있는가?
2. false 반환이 단순한 attempt mismatch인지, Stopped/FailedClosed 진입인지 어떻게 구분하는가?
3. 승격된 Drain event가 이미 queue에 들어 있다면 이전 RefuseIfBusy 오류는 어떤 방식으로 소비 완료 처리되는가?
4. `run_until_stopped_inner()`에서 어떤 오류가 non-terminal이며 어떤 오류가 terminal인가?
5. 이전 Storage error가 사라지지 않도록 어떤 기존 진단 경로를 사용해야 하는가?
6. 오류 보존을 위해 신규 API나 production 상태 필드가 필요한가?
7. 신규 필드가 필요 없다면 최소한 어떤 로그 또는 기존 결과 구조를 사용할 수 있는가?

### 필수 불변식

- Drain 승격이 완료된 뒤 오래된 RefuseIfBusy attempt가 Ready rollback을 수행하면 안 된다.
- 이전 RefuseIfBusy의 비치명적 실패가 승격된 Drain event 처리를 막으면 안 된다.
- 실제 Storage error를 아무 근거 없이 성공 또는 무시된 오류로 바꾸면 안 된다.
- HeartbeatLost 및 FatalStorageFencing은 Drain 승격 여부와 관계없이 Fail-Closed로 처리한다.
- Drain event의 처리 책임이 종료 요청 접수자와 event loop 사이에서 유실되면 안 된다.

### 최종 설계 결과

다음 상황별 반환 및 loop 동작을 표로 제시한다.

- Rollback 성공
- Rollback 실패 + Drain 승격
- Rollback 실패 + Stopped
- Rollback 실패 + FailedClosed
- Busy 결과
- Storage error
- FatalStorageFencing

각 상황에서 다음을 구분한다.

- 함수 반환값
- event loop의 다음 동작
- Drain event 소비 여부
- 원래 오류 보존 여부
- DaemonState
- ShutdownPhase
- cleanup 실행 여부

## 5. ADD-03 — TEST-02B의 정확한 재현 순서

기존 AUD-01 설계에서 TEST-02B는 다음 의도로 제안되었다.

- RefuseIfBusy event가 queue에 있는 상태에서 Drain 요청 도착
- 이전 RefuseIfBusy 처리가 승격된 Drain을 방해하지 않는지 검증

그러나 실제 `request_shutdown(RefuseIfBusy)`에는 DB lock 사전 검사가 존재한다.

따라서 활성 DB lock을 처음부터 삽입하면 RefuseIfBusy 요청 자체가 사전 단계에서 거부되어 목표 경합을 재현하지 못할 수 있다.

이번 검토에서 실제 MockStorage와 함수 호출 순서를 확인하여 테스트를 다시 설계한다.

### 필수 테스트 시나리오

#### TEST-02B-1 — RefuseIfBusy 사전 검사 통과 후 Drain 승격

MockStorage 호출 순서:

1. RefuseIfBusy 사전 DB 검사: Quiescent
2. RefuseIfBusy event 처리 DB 검사: Busy 또는 Error
3. Drain 처리 DB 검사: 테스트가 제어하는 결과

절차:

1. MockStorage의 첫 번째 DB 검사 결과를 Quiescent로 설정한다.
2. `request_shutdown(RefuseIfBusy)`가 성공하도록 한다.
3. Drain event가 아닌 RefuseIfBusy event가 큐에 들어간 상태를 확보한다.
4. 메인 event loop가 RefuseIfBusy 처리 검사를 시작하기 직전에 barrier에 도달하도록 한다.
5. 다른 스레드에서 `request_shutdown(Drain)`을 호출한다.
6. 승격 및 Drain event enqueue를 확인한다.
7. RefuseIfBusy 검사에서 Busy 또는 Error를 반환한다.
8. 오래된 RefuseIfBusy rollback이 Drain 상태를 덮어쓰지 않는지 확인한다.
9. 다음 event loop iteration에서 Drain event가 처리되는지 확인한다.
10. 최종 상태 및 cleanup 결과를 검증한다.

Busy와 Storage error는 별도 서브케이스로 검토한다.

#### TEST-02B-2 — Drain 승격 전 RefuseIfBusy 처리 시작

1. RefuseIfBusy가 event consumer에 의해 처리되기 시작한다.
2. `check_quiescent()` 진입 경계에서 barrier에 도달한다.
3. 다른 스레드가 Drain 요청을 수행한다.
4. Drain promotion과 event enqueue를 확인한다.
5. 기존 RefuseIfBusy 검사를 Busy 또는 Error로 종료시킨다.
6. 기존 attempt rollback이 거부되는지 확인한다.
7. 실제 Drain event가 수행되는지 확인한다.

#### TEST-02B-3 — Drain 승격 직전 및 직후 rollback 경합

mutex 획득 순서를 결정론적으로 제어한다.

- RefuseIfBusy rollback이 먼저 lock을 획득하는 경우
- Drain promotion이 먼저 lock을 획득하는 경우

각 결과에서 다음을 검증한다.

- Drain 요청이 접수된 경우 Drain이 실행되어야 한다.
- rollback이 먼저 성공했다면 Drain은 Ready에서 새로운 attempt로 시작해야 한다.
- promotion이 먼저 성공했다면 이전 rollback은 아무 상태도 변경하면 안 된다.

### 테스트 구현 제약

- `thread::sleep()` 금지
- 시간 추정 기반 동기화 금지
- Barrier / Channel / Latch / 명시적 상태 신호 우선
- 기존 MockStorage를 우선 사용
- production 코드에 테스트 전용 hook을 추가하지 않는다.
- 호출 순서별 결과 주입이 기존 MockStorage 구조와 양립하는지 확인한다.

테스트 fixture 변경의 최소 범위를 명시한다.

## 6. 기존 Candidate B 설계 재확인

기존 Candidate B:

- Private `shutdown_attempt_id`
- `checked_add()` 기반 attempt 증가
- Mode Promotion
- In-Lock Send-Before-Mutate
- Attempt-Guarded Rollback

다음 기존 설계도 다시 검증한다.

1. `control_tx.send()`를 admission mutex 안에서 수행하는 것이 실제 `std::sync::mpsc::Sender` 구조와 호환되는가?
2. receiver가 메인 스레드 전용인 구조에서 교착 가능성이 없는가?
3. 이벤트 enqueue 성공 후 mode/state 반영 전에 consumer가 이벤트를 처리할 수 있는가?
4. admission mutex가 consumer 진입을 올바르게 직렬화하는가?
5. SendError가 발생했을 때 상태와 attempt ID가 그대로 유지되는가?
6. RefuseIfBusy의 사전 DB lock 검사를 mutex 밖에 유지해도 최종 전이가 안전한가?
7. 기존 Drain timeout 및 ExternalStopSignal 병합 계약이 유지되는가?

설계상 불충분한 부분을 발견하면 이전 Candidate B를 그대로 승인하지 말고 수정 제안을 제시한다.

## 7. 최종 수정 파일 범위

기본 구현 후보는 정확히 2개 파일이다.

1. `crates/gantry-app/src/daemon/mod.rs`
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

이번 설계 Addendum 단계에서는 파일을 수정하지 않는다.

추가 파일이나 공개 API 변경이 필요하다면 그 사유와 최소 범위를 별도로 제안한다.

AUD-02, AUD-03, AUD-04는 이번 작업에 자동 포함하지 않는다.

## 8. 최종 보고서

보고서 제목:

`Mission 05 — Phase B-2.1 AUD-01 Design Review Addendum Report`

저장 경로:

`docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-DESIGN-REVIEW-ADDENDUM.md`

필수 포함 항목:

1. 감사 개요 및 Git preflight
2. 기존 Candidate B 설계 검토 결과
3. ADD-01 Attempt ID overflow 설계
4. ADD-02 Drain 승격 이후 오류 처리 설계
5. ADD-03 TEST-02B 재현 순서 보완
6. RefuseIfBusy/Drain event queue 처리 계약
7. 함수별 수정 제안
8. TEST-01~TEST-05 보완 결과
9. 정확한 구현 파일 범위
10. 기존 설계에서 수정된 결정사항
11. 잔여 위험
12. 최종 판정

### 최종 판정

- `READY_FOR_IMPLEMENTATION`
- `READY_WITH_CONDITIONS`
- `BLOCKED`

세 가지 보완 사항 중 하나라도 안전하게 확정하지 못하면 READY_FOR_IMPLEMENTATION을 선언하지 않는다.

READY_FOR_IMPLEMENTATION은 설계 완료일 뿐 구현 승인은 아니다.

## 9. 실행 제한

STRICT READ-ONLY / DESIGN ONLY

허용:
- 파일 읽기 및 검색
- git status / diff / show / log
- 소스 호출 흐름 및 동시성 분석
- 지정된 Addendum 보고서 1개 생성

금지:
- 소스 수정
- 테스트 수정
- 신규 production 코드 작성
- Cargo test
- Cargo fmt
- Cargo clippy
- Cargo build
- Git Stage / Commit / Push / Fetch / Pull / Reset
- 기존 문서 수정 또는 삭제
- Branch 변경

작업 완료 후 Git 상태를 다시 확인한다.

기존 B-2.1 6개 구현 파일의 변경이 그대로 보존되어야 한다.

**이번 작업은 세 가지 설계 보완만 수행한다. 구현은 시작하지 않는다.**