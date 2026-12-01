# Mission 05 — Phase B-2.1 AUD-01 READ-ONLY Design Review Work Order

## 1. 작업 개요

- Mission: 05
- Phase: B-2
- Slice: B-2.1
- 작업 대상: AUD-01 (HIGH) — Shutdown Request Loss Race
- 작업 유형: Independent READ-ONLY Design Review
- 작업 모드: STRICT READ-ONLY / DESIGN ONLY
- Repository: `C:\projects_ai\gantry`
- 예상 Branch: `master`
- 예상 HEAD: `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`

이번 작업은 Phase B-2.1 독립 구현 감사에서 발견된 AUD-01 동시성 결함의 수정 설계를 확정하는 것이다.

**이번 단계에서는 어떠한 코드도 수정하지 않는다.**

실제 현재 소스와 Git diff를 확인하여 안전한 수정 방향, 함수별 변경 사항, 동시성 불변식 및 결정론적 회귀 테스트 계약을 설계한다.

최종 보고서는 구현 작업의 기초 문서로 사용한다.

---

## 2. 감사 근거 및 참조 문서

다음 문서를 확인한다.

1. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-IMPLEMENTATION-WORK-ORDER.md`
2. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT-WORK-ORDER.md`
3. `docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`

세 번째 문서의 Finding AUD-01을 이번 작업의 직접적인 감사 근거로 사용한다.

단, 기존 감사 보고서의 라인 번호와 코드 설명을 사실로 전제하지 않는다. 현재 소스에서 다시 확인한다.

---

## 3. 기준 상태 및 Preflight

저장소:

`C:\projects_ai\gantry`

예상 기준:

- Branch: `master`
- HEAD: `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- B-2.1 구현: Working Tree 미커밋 변경
- Staged 변경: 없음

다음 명령을 READ-ONLY로 실행한다.

```powershell
git status --short --untracked-files=all
git branch --show-current
git rev-parse HEAD
git diff --name-status HEAD
git diff --cached --name-status
git diff --check
```

반드시 `git diff HEAD`를 사용하여 현재 구현 변경을 확인한다.

Base HEAD와 현재 HEAD가 다르다면 실제 상태를 기록한다.

기존 구현 변경이 승인된 6개 파일에 한정되어 있는지 확인한다.

1. `crates/gantry-app/src/daemon/ports.rs`
2. `crates/gantry-app/src/daemon/mod.rs`
3. `crates/gantry-app/src/service.rs`
4. `apps/daemon/src/main.rs`
5. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
6. `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`

이번 설계 검토에서 위 구현 파일을 수정하지 않는다.

기존 Untracked 문서도 수정·삭제·이동하지 않는다.

이번에 사용자가 직접 생성한 본 작업 지시서와 향후 최종 설계 보고서만 신규 설계 문서로 취급한다.

---

## 4. AUD-01 문제 정의

독립 감사에서 다음 동시성 결함이 보고되었다.

`request_shutdown(Drain)`이 이미 `DaemonState::Draining`인 상태를 만나면 현재 `active_shutdown_mode`를 확인하지 않고 `Ok(ShutdownOutcome::RequestAccepted)`를 반환한다.

이 경로에서는 Drain 이벤트를 새로 큐잉하지 않는다.

문제는 `Draining` 상태가 실제 Drain뿐 아니라 `RefuseIfBusy` 또는 Idle Auto-Shutdown의 임시 상태일 수도 있다는 점이다.

이때 RefuseIfBusy/Idle 검사가 실패하여 기존 코드가 Ready로 롤백하면, 이미 RequestAccepted로 응답했던 Drain 요청이 실제 처리되지 않고 유실될 수 있다.

핵심 문제는 다음과 같다.

- 요청 접수 응답과 실제 처리 책임이 일치하지 않는다.
- 현재 Shutdown mode를 확인하지 않은 무조건적인 Coalescing이 존재한다.
- 이전 RefuseIfBusy/Idle 처리 경로가 나중에 승격된 Drain 상태를 덮어쓸 수 있다.

이번 설계 검토는 이 세 가지 문제를 모두 해소해야 한다.

---

## 5. 실제 소스 분석 대상

다음 함수 및 상태를 실제 현재 소스에서 추적한다.

파일:

`crates/gantry-app/src/daemon/mod.rs`

대상:

- `request_shutdown(ShutdownMode::Drain { timeout_secs })`
- `request_shutdown(ShutdownMode::RefuseIfBusy)`
- `check_idle_shutdown()`
- `process_control_event(RefuseIfBusy)`
- `process_control_event(Drain)`
- `check_quiescent()`
- `finish_stop_after_quiescence()`
- `control.set_state(DaemonState::Ready)`
- `active_shutdown_mode`
- `shutdown_in_progress`
- `shutdown_phase`
- `control_tx.send(...)`
- Shutdown event receiver 및 event loop
- `run_until_stopped_inner()`
- Admission lock 및 관련 상태 변경 함수

현재 코드에서 다음을 확인한다.

1. `DaemonState::Draining` 진입 시점
2. `active_shutdown_mode` 설정 시점
3. admission mutex 해제 시점
4. DB quiescence 검사 실행 위치
5. Shutdown event enqueue 시점
6. event consumer 실행 시점
7. 실패에 따른 Ready rollback 시점
8. rollback 후 `shutdown_in_progress` 및 `active_shutdown_mode` 변경 내용

각 단계에서 어떤 스레드가 실행하는지, 어떤 lock을 보유하는지, channel에 어떤 이벤트가 대기하는지 표로 정리한다.

---

## 6. 경합 A — Idle Auto-Shutdown과 Drain 요청

다음 시나리오를 소스 코드 기준으로 검증한다.

1. `check_idle_shutdown()`이 admission mutex를 획득한다.
2. `daemon_state = Draining`으로 전환한다.
3. `active_shutdown_mode = Some(RefuseIfBusy)`로 설정한다.
4. mutex를 해제한다.
5. `check_quiescent()`를 실행한다.
6. 다른 스레드가 `request_shutdown(Drain)`을 호출한다.
7. Drain 호출이 `RequestAccepted`를 반환한다.
8. 기존 Idle 검사에서 DB lock 또는 일시적 오류가 확인된다.
9. Idle 경로가 Ready로 rollback한다.
10. 이미 접수된 Drain 요청이 실제로 처리되는지 확인한다.

다음 사항을 분석한다.

- Drain 요청 시 실제 event가 enqueue되는가?
- `active_shutdown_mode`가 Drain으로 승격되는가?
- Idle rollback이 승격된 상태를 덮어쓸 수 있는가?
- rollback 전후 mutex의 범위는 어디까지인가?
- rollback과 Drain enqueue 순서가 역전될 수 있는가?

최종적으로 요청 유실을 방지할 수 있는 상태 전이 설계를 제안한다.

---

## 7. 경합 B — RefuseIfBusy와 Drain 요청

다음 시나리오를 분석한다.

1. Thread A가 `request_shutdown(RefuseIfBusy)`를 호출한다.
2. Draining / RefuseIfBusy 상태가 설정된다.
3. RefuseIfBusy event가 큐에 들어간다.
4. Thread B가 `request_shutdown(Drain)`을 호출한다.
5. Thread B가 `RequestAccepted`를 받는다.
6. 기존 RefuseIfBusy event가 DB quiescence 검사를 수행한다.
7. DB quiescence 검사가 실패한다.
8. 기존 처리 경로가 Ready로 rollback한다.
9. Thread B의 Drain 요청이 실제로 보존되는지 확인한다.

특히 다음을 검토한다.

- RefuseIfBusy event가 이미 큐에 있는 경우
- event consumer가 이미 처리를 시작한 경우
- Drain 요청이 RefuseIfBusy 검사 전 도착한 경우
- Drain 요청이 RefuseIfBusy 검사 중 도착한 경우
- Drain 요청이 rollback 직전에 도착한 경우
- Drain 요청이 rollback 직후 도착한 경우

이벤트의 enqueue 여부와 실제 처리 책임을 명확하게 구분한다.

---

## 8. 반드시 만족해야 하는 설계 불변식

### INV-01 — Accepted Request Preservation

`request_shutdown(Drain)`이 `Ok(RequestAccepted)`를 반환했다면 실제 Drain 처리가 보장되어야 한다.

다음 중 하나를 반드시 만족해야 한다.

- Drain event가 정상적으로 enqueue되어 처리된다.
- 이미 진행 중인 Drain 처리 경로가 요청을 명시적으로 흡수한다.
- 승격된 Drain 상태를 기존 event consumer가 반드시 관찰하고 처리한다.

단순히 `DaemonState::Draining`이라는 이유만으로 event enqueue 없이 성공 응답을 반환하면 안 된다.

### INV-02 — Mode-aware Coalescing

현재 Shutdown mode와 요청 mode를 구분해야 한다.

| 현재 상태 | 새 요청 | 기대 동작 |
|---|---|---|
| Ready / 종료 요청 없음 | Drain | Drain 전환 및 처리 책임 확보 |
| Draining + Drain | Drain | 기존 Drain과 병합 |
| Draining + RefuseIfBusy | Drain | Drain으로 안전하게 승격 |
| Draining + mode 없음 | Drain | 오류 또는 명시적 안전 전이 |
| Stopped | Drain | 최종 종료 상태에 맞는 결정적 응답 |
| FailedClosed | Drain | Fail-Closed 의미 보존 |

실제 enum 정의와 API 계약을 기준으로 상태표를 확정한다.

### INV-03 — Conditional Rollback

RefuseIfBusy 및 Idle Auto-Shutdown rollback은 자신이 시작한 RefuseIfBusy 상태만 되돌릴 수 있어야 한다.

rollback 직전에 동기화 경계에서 다음을 확인한다.

- 현재 상태가 여전히 Draining인가?
- 현재 active_shutdown_mode가 여전히 RefuseIfBusy인가?
- Drain으로 승격되지 않았는가?
- 더 새로운 Shutdown attempt가 시작되지 않았는가?

이 조건이 충족되지 않으면 오래된 rollback이 상태를 변경해서는 안 된다.

### INV-04 — Event Delivery Consistency

상태를 Drain으로 승격한 뒤 event enqueue에 실패할 가능성을 분석한다.

확인 사항:

- channel sender/receiver 타입
- channel의 bounded/unbounded 여부
- `send()`의 blocking 여부
- receiver 종료 가능성
- admission mutex 보유 중 send가 가능한지
- send 실패 시 상태 rollback 가능성
- phantom Draining 상태 가능성
- `RequestAccepted`를 반환할 수 있는 정확한 시점

상태 변경과 event enqueue가 하나의 원자적 작업이 아니라면 안전성을 보장하는 구체적 순서 또는 별도 처리 책임 구조를 설계한다.

### INV-05 — No Stale Rollback

과거 RefuseIfBusy/Idle 처리 경로가 다음 상태를 덮어쓰면 안 된다.

- Drain으로 승격된 상태
- 이미 실행 중인 Drain
- 새로운 Shutdown attempt
- Stopped
- FailedClosed

Attempt ID 또는 Generation 도입이 필요한지 검토한다.

필요성이 입증되지 않으면 불필요한 상태 필드를 추가하지 않는다.

### INV-06 — Deadline Policy

다음 정책을 정의한다.

- RefuseIfBusy에서 Drain으로 승격되는 시점과 timeout 시작 시점
- 이미 Drain인 상태에서 반복 Drain 요청이 들어올 때 deadline 처리
- timeout 값이 다른 Drain 요청의 우선순위
- ExternalStopSignal의 Drain과 명시적 Drain의 충돌 처리

기존 B-2.1 계약을 근거로 제안하며 기존 의미를 변경해야 한다면 별도 결정사항으로 분리한다.

### INV-07 — Phase B-1 Safety Preservation

기존 안전성 계약을 유지한다.

- Singleton ownership
- Fencing token
- HeartbeatLost / FatalStorageFencing Fail-Closed
- Canonical cleanup
- Cleanup 멱등성
- Admission Gate
- RequestAccepted / DrainCompleted / StoppedCleanly 의미
- Cleanup 성공 전 StoppedCleanly 금지

---

## 9. 해결 설계 후보 비교

다음 세 가지 후보를 검토한다.

### Candidate A — Mode Promotion + Guarded Rollback

- Draining + RefuseIfBusy 중 Drain 요청 도착 시 Drain mode로 승격
- Drain event를 enqueue하거나 기존 처리 경로에 처리 책임을 전달
- RefuseIfBusy 및 Idle rollback은 현재 mode가 여전히 RefuseIfBusy일 때만 수행

검토 사항:

- 승격과 enqueue 순서
- enqueue 실패
- 이미 실행 중인 RefuseIfBusy 처리
- rollback 동기화
- 중복 Drain 병합

### Candidate B — Shutdown Attempt Identity

- Shutdown attempt에 고유 식별자 또는 generation 부여
- RefuseIfBusy/Idle 처리 경로가 자신의 attempt에 대해서만 rollback 수행
- 이전 attempt의 rollback이 이후 Drain 승격을 덮어쓰지 못하게 한다.

검토 사항:

- 추가 상태 복잡성
- API 변경 영향
- lock 범위
- 기존 상태 관리와의 정합성

### Candidate C — Serialized Shutdown Transition

- Shutdown mode 변경과 rollback을 단일 serialized transition 경로에서 관리
- event consumer와 상태 소유자의 책임을 명확하게 분리
- 중복 이벤트 및 상태 충돌을 줄인다.

검토 사항:

- 구조 변경 규모
- 기존 channel 구조와의 정합성
- deadlock 위험
- B-2.2/B-2.3 확장성

세 후보를 다음 기준으로 비교한다.

| 비교 기준 | 검토 내용 |
|---|---|
| Request loss | 요청 유실 방지 |
| Stale rollback | 오래된 rollback 방지 |
| Event delivery | 처리 책임 보장 |
| Deadlock | mutex/channel 교착 위험 |
| Deadline | Drain timeout 의미 보존 |
| API impact | 외부 API 변경 필요성 |
| Change scope | 수정 파일 및 코드 범위 |
| Testability | 결정론적 테스트 가능성 |
| Future compatibility | B-2.2/B-2.3 IPC 호환성 |

가장 단순한 방안이 아니라 모든 불변식을 충족하는 최소 위험 방안을 권고한다.

---

## 10. 함수별 최소 수정 설계

다음 함수별로 실제 현재 소스 기준 설계를 제시한다.

1. `request_shutdown(Drain)`
2. `request_shutdown(RefuseIfBusy)`
3. `check_idle_shutdown()`
4. `process_control_event(RefuseIfBusy)`
5. `process_control_event(Drain)`
6. 필요한 경우 상태 전이 helper

각 함수마다 다음을 작성한다.

- 현재 동작
- 결함 발생 조건
- 권장 변경
- 필요한 mutex 범위
- mode 변경 시점
- event enqueue 시점
- rollback 조건
- send 실패 처리
- 후속 event 처리 책임

실제 구현 코드를 작성하지 않는다.

의사코드가 필요하면 설계 설명용으로만 작성한다.

---

## 11. 필수 회귀 테스트 설계

다음 테스트를 결정론적으로 구현할 수 있는지 설계한다.

### TEST-01 — Idle Auto-Shutdown vs Drain

1. Idle 경로가 RefuseIfBusy / Draining 상태에 도달하도록 한다.
2. DB quiescence 검사를 test barrier로 정지시킨다.
3. 다른 스레드에서 Drain 요청을 보낸다.
4. DB 검사를 Busy 또는 Error로 종료시킨다.
5. 이전 Idle rollback이 Drain 승격을 덮어쓰지 않는지 확인한다.
6. Drain이 실제 실행되는지 확인한다.

### TEST-02 — RefuseIfBusy vs Drain

1. RefuseIfBusy가 Draining 상태를 선점한다.
2. quiescence 검사 직전 barrier로 정지시킨다.
3. 다른 스레드에서 Drain 요청을 보낸다.
4. 기존 RefuseIfBusy 검사를 실패시킨다.
5. rollback이 Drain 상태를 변경하지 않는지 확인한다.
6. Drain event 또는 명시적 처리 경로가 실행되는지 확인한다.

### TEST-03 — Duplicate Drain Coalescing

- Drain 진행 중 반복 Drain 요청을 전달한다.
- 불필요한 중복 event 및 cleanup이 발생하지 않는지 확인한다.
- deadline 정책이 유지되는지 확인한다.

### TEST-04 — Event Enqueue Failure

channel 구조상 enqueue 실패가 가능하면 해당 경우를 테스트한다.

- enqueue 실패 시 RequestAccepted가 잘못 반환되지 않는가?
- 상태가 phantom Draining으로 남지 않는가?
- 안전한 rollback 또는 Fail-Closed가 가능한가?

실패가 구조적으로 불가능하다면 코드 근거를 제시한다.

### TEST-05 — Stale Rollback Protection

- RefuseIfBusy 처리 중 Drain 승격을 발생시킨다.
- 이전 RefuseIfBusy 처리 경로가 늦게 rollback을 시도한다.
- Drain mode 및 신규 attempt가 보존되는지 확인한다.

모든 테스트는 sleep 기반 타이밍 추정에 의존하지 않는다.

기존 테스트 harness의 Barrier, Channel, Latch 또는 명시적 상태 관찰 기능을 우선 검토한다.

이번 설계 검토 단계에서는 테스트를 작성하거나 실행하지 않는다.

---

## 12. 수정 범위 제안

AUD-01 구현 후보 파일은 우선 정확히 2개로 제한한다.

1. `crates/gantry-app/src/daemon/mod.rs`
2. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

실제 분석 결과 추가 파일이 반드시 필요한 경우 다음을 보고한다.

- 추가 파일 경로
- 기존 2개 파일만으로 해결할 수 없는 이유
- 최소 수정 내용
- 추가 파일을 포함해야 하는 안전성 근거

사용자 승인 없이 범위를 확장하지 않는다.

AUD-02, AUD-03, AUD-04는 이번 AUD-01 작업에 자동으로 포함하지 않는다.

단, AUD-01 해결에 직접 영향을 주는 경우 별도 영향 분석을 제시한다.

---

## 13. 최종 보고서

최종 산출물 경로:

`docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-AUD-01-READ-ONLY-DESIGN-REVIEW.md`

보고서에는 다음 항목을 포함한다.

1. 감사 개요 및 시작 Git 상태
2. AUD-01 원인 재검증
3. 경합 A — Idle Auto-Shutdown vs Drain
4. 경합 B — RefuseIfBusy vs Drain
5. Mutex 및 channel ownership 분석
6. 현재 상태 전이 및 rollback 분석
7. INV-01~INV-07 충족 방안
8. Candidate A/B/C 비교표
9. 최종 권장 설계
10. 함수별 최소 수정 제안
11. Event enqueue 실패 및 deadline 정책
12. TEST-01~TEST-05 회귀 테스트 설계
13. 제안 수정 파일 및 변경 범위
14. 미해결 위험 및 B-2.2/B-2.3 영향
15. 최종 판정

모든 핵심 주장에 현재 소스 경로와 라인 번호를 제시한다.

### 최종 판정

- `READY_FOR_IMPLEMENTATION`: 수정 설계와 안전성 불변식 및 테스트 계약이 모두 구체화됨
- `READY_WITH_CONDITIONS`: 핵심 설계는 타당하나 구현 전 추가 조건 필요
- `BLOCKED`: 안전한 수정 방안을 확정하지 못함

`READY_FOR_IMPLEMENTATION`은 설계 완료 판정일 뿐 구현 승인을 의미하지 않는다.

---

## 14. 실행 제한

STRICT READ-ONLY / DESIGN ONLY

허용:

- 파일 읽기 및 검색
- `git status`
- `git diff`
- `git show`
- `git log`
- READ-ONLY 코드 및 동시성 분석
- 지정된 최종 설계 보고서 1개 작성

금지:

- 소스 코드 수정
- 테스트 코드 수정
- 테스트 실행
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
- 자동 복구 및 자동 포맷

작업 완료 후 Git 상태를 재확인한다.

기존 B-2.1 구현 변경이 그대로 보존되었는지 확인한다.

**이번 작업은 AUD-01의 설계 검토만 수행한다. 구현은 절대 시작하지 않는다.**