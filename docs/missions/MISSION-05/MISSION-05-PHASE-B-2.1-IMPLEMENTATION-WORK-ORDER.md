# Mission 05 — Phase B-2.1 Implementation Work Order
## Boot / Readiness / Seed / Shutdown Hardening

- **작업 유형:** 승인된 구현 작업
- **작업 단계:** Mission 05 / Phase B-2 / Slice B-2.1
- **기준 브랜치:** `master`
- **기준 HEAD:** `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`
- **저장소:** `C:\projects_ai\gantry`
- **수정 허용:** 아래 명시된 정확히 5개 파일
- **Git 정책:** 구현 및 검증만 수행. Stage / Commit / Push / Fetch / Pull 금지

---

## 1. 작업 목적

Phase B-2.1의 목적은 Daemon 부팅, 준비 완료, 내장 카탈로그 Seed, 종료 경로를 실제 운영 경계에 맞게 일관되게 만드는 것이다.

기존 Phase B-1에서 구현한 Singleton, fencing, heartbeat, canonical cleanup 구조를 보존하면서 다음 항목을 해결한다.

| 추적 ID | 대상 | 완료 조건 |
|---|---|---|
| NB-01 | Built-in Catalog Seed ordering | Seed가 readiness 및 IPC serving보다 먼저 완료된다. Seed 실패 시 Ready 상태로 노출되지 않으며 canonical boot-failure cleanup을 수행한다. |
| NB-02 | Console Shutdown Flag integration | 콘솔 종료 신호가 canonical shutdown request 경로에 연결된다. 신호 처리부는 최소한의 non-blocking notification만 수행한다. |
| NB-03 | Drain external_stop_flag timeout consumption | Drain timeout/retry 이후 오래된 종료 요청이 잔류해 다음 시도를 잘못 종료시키지 않는다. timeout 정리 중 새로 발생한 별도 종료 요청은 보존한다. |
| OBS-05 | `shutdown_for_tests()` production path | 테스트 전용 종료 helper를 production shutdown 경로에서 호출하지 않는다. 가능한 범위에서 테스트 전용 경로로 격리한다. |

이번 작업은 Phase B-2 전체 구현이 아니다.

다음 항목은 후속 Slice에서 다룬다.

- Windows Named Pipe 구현 및 OS Peer Identity
- Handshake / Authentication / Session Protocol
- CLI / Desktop IPC Client 전환
- Event Push / Replay / Resync
- Storage Fence 정책 및 ClockPort
- B-3 Graph execution lock alignment

---

## 2. 승인된 수정 범위 — 정확히 5개 파일

다음 파일만 수정할 수 있다.

1. `crates/gantry-app/src/daemon/ports.rs`
2. `crates/gantry-app/src/daemon/mod.rs`
3. `crates/gantry-app/src/service.rs`
4. `apps/daemon/src/main.rs`
5. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

### 2.1 파일별 수정 허용 범위

#### A. `crates/gantry-app/src/daemon/ports.rs`

- B-2.1의 boot/readiness/shutdown 동작을 표현하는 기존 port 및 계약을 확인한다.
- 이번 Slice 목적에 직접 필요한 최소한의 trait/type 계약만 보완한다.
- 기존 외부 공개 API 및 다른 Slice의 책임을 불필요하게 확장하지 않는다.
- 다음 상태의 의미가 혼동되지 않도록 계약을 명확히 한다.
  - Shutdown Request Accepted
  - Drain Completed
  - Stopped Cleanly

#### B. `crates/gantry-app/src/daemon/mod.rs`

- Daemon lifecycle 전이와 canonical cleanup 구현을 보완한다.
- Built-in Catalog Seed를 readiness 및 serving 경계 이전에 완료한다.
- Seed 실패 및 boot 실패가 canonical boot-failure cleanup을 통과하도록 한다.
- 콘솔 및 외부 종료 요청을 canonical shutdown 경로로 합류시킨다.
- Drain timeout, retry, 반복 요청, external stop flag 소비의 의미를 명확하게 처리한다.
- Production 경로에서 `shutdown_for_tests()`를 사용하지 않는다.
- 기존 Singleton ownership, fencing, heartbeat, lock release 순서 및 Fail-Closed 동작을 보존한다.

#### C. `crates/gantry-app/src/service.rs`

**수정 허용 범위는 아래 3개 항목으로 엄격히 제한한다.**

1. `execution_mode` field
2. `with_execution_mode()` builder
3. `get_platform_info()`에서 설정된 execution mode를 반환하는 동작

위 3개 항목을 제외한 `service.rs`의 다른 코드는 수정하지 않는다.

특히 다음은 변경 금지다.

- `deny_approval`
- Graph 실행 또는 Graph lock 로직
- Mission / Task lock 동작
- Event persistence 및 event sequence
- 그 밖의 Service method, 정책, 실행 동작

#### D. `apps/daemon/src/main.rs`

- 콘솔 종료 신호를 Daemon의 canonical shutdown 요청 경로에 연결한다.
- 신호 처리부에서는 최소한의 신호 전달만 수행한다.
- 실제 Drain, cleanup, lock release 등 blocking 작업은 canonical lifecycle 경로에서 수행한다.
- Seed 및 readiness 순서가 `gantry-app` lifecycle 계약과 일치하도록 연결한다.
- Production 경로에서 테스트 전용 shutdown helper를 호출하지 않는다.

#### E. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`

- B-2.1의 회귀 테스트를 추가하거나 수정한다.
- 기존 테스트의 의미를 약화하거나 기대값을 단순히 낮추지 않는다.
- 가능한 한 실제 lifecycle 경로와 public boundary를 통해 검증한다.
- 테스트 편의를 위한 production API 우회 또는 production 동작의 테스트 전용 분기를 새로 만들지 않는다.

---

## 3. 엄격한 변경 금지 사항

다음 행위는 이번 작업에서 금지한다.

- 위 5개 파일 이외의 파일 생성, 수정, 삭제, 이동
- 신규 파일 추가
- DB schema 변경 또는 Migration 추가
- 외부 crate / dependency 추가 또는 버전 변경
- Cargo manifest / lockfile 변경
- Named Pipe 구현 또는 보안 정책 변경
- Handshake / Auth / Session Protocol 구현
- CLI / Desktop IPC Client 전환
- Event Hub, Replay, Resync 구현
- Storage Fence 정책 변경 또는 ClockPort 작업
- `renew_execution_lock` / `release_execution_lock`의 fencing 의미 변경
- Singleton identity, ownership, heartbeat 또는 lock order 변경
- 승인 범위 밖의 리팩터링 또는 unrelated cleanup
- Git stage, commit, push, fetch, pull
- Branch 변경 또는 reset
- 기존 실패 테스트를 삭제, 무시, skip 처리하거나 검증 수준을 낮추는 행위

작업 중 승인 범위 밖 파일 변경이 불가피해 보이면 임의로 수정하지 않는다.

필요한 이유와 최소 변경 제안을 보고한 뒤 작업을 중단한다.

---

## 4. 필수 구현 계약

### 4.1 Boot / Seed / Readiness ordering

정상 부팅 순서는 최소한 다음 불변식을 만족해야 한다.

1. Daemon lifecycle 및 필수 의존성이 초기화된다.
2. Singleton ownership 및 기존 fencing/heartbeat 안전 조건이 확인된다.
3. Built-in Catalog Seed가 완료된다.
4. Readiness가 공개된다.
5. IPC serving 또는 외부 요청 수락이 시작된다.

**Readiness는 Seed 완료 이전에 공개되면 안 된다.**

Seed가 실패하면 Daemon은 Ready 상태로 전이하거나 요청을 수락해서는 안 된다.

Seed 실패는 단순 로그 후 계속 진행하거나 성공 상태로 변환하면 안 된다. 실패는 canonical boot-failure cleanup 경로로 전달되어야 한다.

Cleanup 중 오류가 발생하면 이를 숨기거나 성공으로 취급하지 않는다. 원래 boot failure와 cleanup failure 모두 관찰 가능하게 보존한다.

기존 Seed의 멱등성을 유지한다. 이번 Slice에서 Seed 데이터 모델이나 Catalog 내용을 변경하지 않는다.

### 4.2 Shutdown result의 의미 분리

다음 결과를 서로 동일한 의미로 취급하지 않는다.

| 결과 | 의미 | 성공으로 오해하면 안 되는 것 |
|---|---|---|
| Request accepted | 종료 요청을 접수했거나 기존 요청과 병합했다. | Drain 완료 또는 프로세스 종료 |
| Drain completed | 진행 중인 작업이 안전하게 영속화 가능한 경계에 도달했다. | Canonical cleanup 완료 또는 프로세스 종료 |
| Stopped cleanly | Canonical cleanup이 성공했고 lifecycle이 stopped 상태에 도달했다. | 단순 요청 접수 또는 Drain 완료만으로 충족 |

`StoppedCleanly`는 canonical cleanup이 성공하기 전에 반환되면 안 된다.

Cleanup 실패, fencing 상실 또는 치명적인 storage 상태를 성공으로 변환해서는 안 된다.

Drain 완료는 프로세스 종료 자체가 아니라 안전한 작업 경계에 도달했다는 뜻이다. 이후 canonical cleanup 및 ownership/fencing 검증이 별도로 성공해야 clean stop으로 간주할 수 있다.

### 4.3 Admission gate 및 Drain 동시성

- 새로운 작업의 admission 차단과 Drain 전이는 원자적이거나 동등한 동기화 보장을 가져야 한다.
- Drain이 시작된 뒤 신규 작업이 admission gate를 통과해서는 안 된다.
- Shutdown handler가 자신과 동일한 실행 경로에서 처리되어야 하는 Drain 완료를 동기적으로 기다리는 구조를 만들지 않는다.
- Shutdown request가 반복되면 기존 진행 중 요청과 병합하거나 명시적으로 거부하는 등 결정적인 동작을 해야 한다.
- 반복 요청 때문에 cleanup이 중복 실행되거나 lock이 중복 release되지 않아야 한다.
- Timeout 후 retry가 허용되는 경우 lifecycle 상태, admission gate, stop request 상태가 명확해야 한다.

### 4.4 Drain timeout 및 `external_stop_flag`

Drain timeout은 종료 완료가 아니다.

다음 조건을 만족해야 한다.

- Timeout이 발생하면 해당 시도에서 Drain 성공 또는 `StoppedCleanly`를 반환하지 않는다.
- Timeout 처리 후 해당 시도의 오래된 `external_stop_flag`가 무기한 남아 다음 시도를 즉시 종료시키지 않도록 한다.
- Timeout 정리 중 새로 발생한 별도의 외부 종료 요청을 지워서는 안 된다.
- 무조건적인 `store(false)` 방식으로 모든 종료 요청을 제거하지 않는다.
- 요청 세대, token, consume 의미 또는 동등한 동기화 전략을 사용하여 이번 시도에서 소비할 요청과 그 이후 새로 들어온 요청을 구별한다.
- 기존 외부 종료 요청의 의미와 memory ordering을 확인한다.
- 이번 변경으로 data race 또는 lost wakeup이 생기지 않도록 한다.
- Timeout 후 재시도 시 새 요청과 잔류 요청이 명확히 구분되어야 한다.

특히 timeout cleanup 과정에서 이전 요청을 정리한다는 이유로 새 요청까지 유실시키는 구현을 허용하지 않는다.

### 4.5 Console shutdown signal

- 콘솔 종료 신호는 canonical shutdown request 경로에 합류해야 한다.
- Signal handler는 flag 또는 channel 등 최소한의 non-blocking notification만 수행한다.
- Signal handler에서 Drain, DB I/O, lock release, 복잡한 async runtime 작업 또는 blocking join을 수행하지 않는다.
- 반복 신호의 동작은 결정적이어야 한다.
- 이미 Drain 중인 경우 추가 신호가 안전 경계를 우회하거나 강제 종료를 유발해서는 안 된다.
- 운영체제 및 기존 runtime의 signal API 제약을 확인하여 안전한 전달 경로를 선택한다.
- 사용자 정의 force-stop 경로를 추가하지 않는다.

### 4.6 Heartbeat loss / Fatal fencing during Drain

Drain 중 Singleton ownership 또는 heartbeat가 상실되거나 FatalStorageFencing 등 치명적 상태가 발생하면 다음 조건을 만족해야 한다.

- Drain success로 처리하지 않는다.
- `StoppedCleanly`로 처리하지 않는다.
- 안전하지 않은 신규 작업을 허용하지 않는다.
- 기존 Fail-Closed 및 ownership/fencing 검증을 유지한다.
- Canonical failure/cleanup 경로에서 실패 원인이 보존되어야 한다.
- 이미 안전하게 영속화된 작업 경계와 아직 완료되지 않은 작업을 구분한다.

### 4.7 Canonical cleanup

- 정상 종료, Seed 실패, boot 실패, Drain 후 종료는 동일한 canonical cleanup 정책을 사용한다.
- Cleanup은 중복 호출에 대해 안전하거나, 중복 실행을 명시적으로 차단해야 한다.
- Cleanup 순서는 기존 B-1의 Singleton ownership 및 fencing 계약을 보존해야 한다.
- Cleanup이 실패했는데도 lifecycle을 cleanly stopped로 표시하지 않는다.
- Cleanup 실패 후 재진입 또는 재시도 시 이미 해제된 자원을 다시 해제하거나 다른 owner의 lock을 해제하지 않도록 한다.
- 테스트 전용 helper는 production control flow에서 사용하지 않는다.

---

## 5. 필수 테스트 계약

기존 테스트 스타일과 fixture를 우선 사용한다.

테스트는 가능한 한 결정적이어야 하며 sleep 기반 타이밍 추측에 의존하지 않는다.

### 5.1 Boot / Seed / Readiness

다음 상황을 검증한다.

1. Seed 성공 전에는 readiness가 공개되지 않는다.
2. Seed 성공 후에만 Ready/serving 상태가 된다.
3. Seed 실패 시 Ready가 되지 않고 요청을 수락하지 않는다.
4. Seed 실패 시 canonical boot-failure cleanup이 수행된다.
5. Cleanup 실패를 clean shutdown 성공으로 오인하지 않는다.

### 5.2 Shutdown result contract

다음 상황을 검증한다.

1. Request accepted가 Drain completed를 뜻하지 않는다.
2. Drain completed가 `StoppedCleanly`를 뜻하지 않는다.
3. Cleanup 성공 전에는 `StoppedCleanly`가 반환되지 않는다.
4. Cleanup 실패 시 clean stop 결과가 반환되지 않는다.
5. 반복 shutdown 요청이 결정적으로 병합 또는 거부된다.

### 5.3 Admission / Drain concurrency

다음 상황을 검증한다.

1. Drain admission gate가 닫힌 이후 신규 작업이 받아들여지지 않는다.
2. Admission과 Drain 시작이 경합해도 안전한 순서가 보장된다.
3. Shutdown handler가 자신이 기다려야 할 blocking 작업을 동기적으로 기다리지 않는다.
4. Drain 중복 실행 및 cleanup 중복 실행이 방지된다.

### 5.4 Timeout / Retry / External stop flag

다음 상황을 검증한다.

1. Drain timeout은 성공으로 보고되지 않는다.
2. Timeout 후 오래된 external stop 요청이 다음 시도를 잘못 종료시키지 않는다.
3. Timeout 정리와 동시에 새로 들어온 외부 종료 요청은 유실되지 않는다.
4. Retry 시 이전 시도의 stale request와 신규 request가 구분된다.
5. 반복 timeout/retry에서도 admission 및 lifecycle 상태가 모순되지 않는다.

### 5.5 Console signal integration

가능한 테스트 경계에서 다음을 검증한다.

1. 종료 신호가 canonical shutdown request 경로로 전달된다.
2. 신호 전달부가 blocking Drain/cleanup을 직접 수행하지 않는다.
3. 반복 신호가 결정적으로 처리된다.
4. Drain 중 추가 신호가 강제 종료나 안전 경계 우회를 일으키지 않는다.

운영체제별 실제 콘솔 신호 통합 테스트가 현재 환경에서 불가능하면 테스트 가능한 adapter/dispatch boundary를 검증하고 미실행 항목과 이유를 보고한다.

NOT RUN을 PASS로 표시하지 않는다.

### 5.6 Heartbeat / Fencing failure during Drain

다음 상황을 검증한다.

1. Drain 중 heartbeat 상실은 Drain 성공으로 처리되지 않는다.
2. Drain 중 fencing 실패는 clean stop 성공으로 변환되지 않는다.
3. 실패 시 Fail-Closed 상태가 유지된다.
4. Cleanup은 ownership/fencing 확인을 우회하지 않는다.

### 5.7 Test-only helper

- Production 경로에서 `shutdown_for_tests()`가 호출되지 않는다는 점을 코드 구조 및 테스트로 확인한다.
- 테스트 전용 helper가 필요하다면 production API surface에 불필요하게 노출되지 않게 한다.
- 테스트 helper가 실제 production lifecycle의 핵심 조건을 우회하지 않게 한다.

테스트 수를 채우기 위해 의미 없는 중복 테스트를 만들지 않는다. 기존 테스트가 계약을 이미 검증하는 경우 해당 테스트를 근거로 제시할 수 있다.

---

## 6. 구현 절차

### Step 1 — Read-only baseline 확인

1. 현재 저장소 경로가 `C:\projects_ai\gantry`인지 확인한다.
2. Branch가 `master`인지 확인한다.
3. HEAD가 정확히 `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0`인지 확인한다.
4. 시작 시 working tree가 clean인지 확인한다.
5. 위 5개 허용 파일의 현재 구현과 관련 테스트를 읽고 호출 흐름을 정리한다.
6. 기준 HEAD 또는 working tree가 예상과 다르면 구현하지 말고 차이를 보고한다.

### Step 2 — 승인 범위 내 구현

- Section 2의 다섯 파일만 수정한다.
- Section 4의 불변식을 우선 보장한다.
- 기존 B-1 Singleton/fencing/heartbeat/canonical cleanup 안전성을 보존한다.
- Section 5의 테스트 계약을 충족하도록 테스트를 작성하거나 보완한다.

### Step 3 — 검증

저장소 및 환경에서 지원되는 다음 명령을 실행한다.

```powershell
cargo fmt --all -- --check
cargo test -p gantry-app --test daemon_lifecycle_and_shutdown --offline
cargo test --workspace --offline
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo build -p gantry-daemon -p gantry-cli -p gantry-desktop --offline
git diff --check
```

- Focused test target 이름이 다르면 실제 target 이름을 확인하고 보고한다.
- 명령 실행이 환경상 불가능하면 정확한 명령과 오류를 기록한다.
- 테스트 실패를 숨기거나 skip하지 않는다.
- 실패 원인이 이번 변경과 무관하다고 판단되더라도 근거와 재현 결과를 함께 보고한다.

### Step 4 — 변경 범위 검증

다음 사항을 명시적으로 확인한다.

- 수정 파일 목록이 승인된 5개 파일의 부분집합인지
- 신규 파일이 없는지
- Cargo manifest/lockfile 변경이 없는지
- DB migration/schema 변경이 없는지
- `service.rs`에서 허용된 3개 항목 외 변경이 없는지
- `git diff --check` 결과
- `git status --short`
- staged 변경이 없는지
- commit이 생성되지 않았는지
- remote push가 수행되지 않았는지

허용 목록 밖 변경이 발견되면 임의로 포함하지 않는다. 사용자 승인 없이 다른 파일을 수정해 문제를 덮지 않는다.

---

## 7. 최종 완료 보고서 형식

작업이 끝나면 다음 형식으로 보고한다.

### Mission 05 — Phase B-2.1 Implementation Report

1. **작업 개요**
   - Branch / 시작 HEAD / 종료 HEAD
   - 시작 및 종료 working tree 상태
   - 구현 범위

2. **구현 결과**
   - NB-01, NB-02, NB-03, OBS-05 각각의 해결 내용
   - Boot / Seed / Readiness 순서
   - Shutdown request / Drain / StoppedCleanly 의미
   - Timeout / Retry / external stop flag 처리
   - Heartbeat/fencing 실패 처리
   - Canonical cleanup 및 test-only helper 처리

3. **변경 파일**
   - 실제 수정된 파일과 파일별 변경 요약
   - 허용 목록 외 파일 변경이 없음을 확인한 결과

4. **테스트 결과**
   - 명령별 PASS / FAIL / NOT RUN
   - 테스트 수 및 실패 상세
   - OS별 signal 테스트의 실행 여부와 환경 한계

5. **안전성 확인**
   - Singleton ownership / fencing / heartbeat 보존
   - Admission gate 및 Drain concurrency
   - Cleanup 성공 전 clean stop 방지
   - Stale external stop 및 신규 요청 유실 방지

6. **Git 상태**
   - Staged 변경 여부
   - Commit 생성 여부
   - Push 수행 여부
   - 최종 `git status --short`

7. **잔여 위험 및 후속 항목**
   - 해결되지 않은 항목
   - 환경상 검증할 수 없었던 항목
   - B-2.2 이후 Slice에 넘길 사항

8. **최종 판정**
   - `PASS`
   - `PASS_WITH_NON_BLOCKING_RISKS`
   - `BLOCKED`

근거 없이 PASS를 선언하지 않는다. NOT RUN 항목은 명시적으로 구분한다.

---

## 8. 작업 종료 조건 및 승인 경계

이번 작업은 **구현 및 검증 보고서 작성까지** 수행한다.

- Git Stage 금지
- Commit 금지
- Push 금지
- 추가 파일 생성 금지
- 별도 Slice 작업 금지
- 독립 감사 전 구현 범위 확장 금지

구현이 완료되면 변경 사항과 테스트 결과를 보고하고 중단한다.

Commit/Push는 독립 감사 결과를 확인한 뒤 별도 지시에 따른다.

**이 지시서는 Mission 05 Phase B-2.1에 대해 이미 승인된 구현 범위를 실행하기 위한 것이다. 추가 승인 질문 없이 진행한다. 단, 기준 HEAD 불일치 또는 승인 범위 밖 변경이 필요한 경우에는 Fail-Closed로 중단하고 보고한다.**