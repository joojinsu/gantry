# Mission 05 — Phase B-2.1 Independent Implementation Audit Work Order

## 1. 작업 목적

Mission 05 Phase B-2.1 구현 완료 보고서에 대한 독립 구현 감사를 수행한다.

이번 감사는 구현자의 자체 검증 결과를 그대로 수용하는 것이 아니다.

실제 수정된 소스 코드, Working Tree Diff, 기존 B-1 설계 계약, 테스트 코드 및 실행 경로를 독립적으로 검증하여 구현 결과가 승인된 설계와 안전성 요구사항을 충족하는지 판정한다.

### 감사 대상

- Mission: 05
- Phase: B-2
- Slice: B-2.1
- 작업: Boot / Readiness / Seed / Shutdown Hardening
- 감사 방식: STRICT READ-ONLY
- 구현 수정: 금지
- Commit / Push: 금지

## 2. 기준 상태

구현 완료 보고서 기준 상태:

| 항목 | 기준 |
|---|---|
| Repository | `C:\projects_ai\gantry` |
| Branch | `master` |
| Base HEAD | `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` |
| Current HEAD | `0789f1dd1af4d9f2542dcdc3869c04f10fd59cd0` |
| Tracked modified files | 6개 |
| Staged files | 0개 |
| Untracked documents | 2개 |

중요: 구현은 Commit되지 않았다.

따라서 이번 감사의 실제 대상은 `HEAD`에 포함된 변경이 아니라 현재 Working Tree에 존재하는 미커밋 변경이다.

**반드시 `git diff HEAD`를 감사해야 한다.**

`git diff BASE..HEAD`만 확인하고 변경사항이 없다고 판단하는 오류를 범하지 않는다.

감사 시작 시 다음을 실행하여 기준 상태를 기록한다.

```powershell
git status --short --untracked-files=all
git branch --show-current
git rev-parse HEAD
git diff --stat HEAD
git diff --name-status HEAD
git diff --cached --name-status
git diff --check
```

기준 HEAD가 변경되었거나 보고서와 Git 상태가 다르면 차이를 기록하고 감사 범위를 재설정한다.

## 3. 감사 대상 — 정확히 6개 파일

다음 6개 파일의 Working Tree Diff 및 현재 소스를 감사한다.

1. `crates/gantry-app/src/daemon/ports.rs`
2. `crates/gantry-app/src/daemon/mod.rs`
3. `crates/gantry-app/src/service.rs`
4. `apps/daemon/src/main.rs`
5. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
6. `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`

파일별로 다음을 확인한다.

- 실제 변경 내용
- 보고서의 변경 요약과 일치 여부
- 승인된 설계 계약 충족 여부
- 기존 Phase B-1 기능과의 호환성
- 오류 경로 및 동시성 안전성
- 테스트의 검증 강도

### 수정 범위 검증

`service.rs`는 아래 3개 항목만 변경할 수 있다.

- `execution_mode` field
- `with_execution_mode()` builder
- `get_platform_info()` 반환 동작

`mission_05_b1_startup_recovery.rs`는 G03 테스트 블록의 변경만 허용된다.

승인 범위 밖의 변경이 발견되면 심각도와 영향을 기록한다.

## 4. NB-01 — Boot / Seed / Readiness 감사

실제 호출 경로를 추적한다.

확인 대상:

- `OwnedDaemonSession::boot_with_hooks()`
- StartupRecoveryCoordinator
- `seed_runtime`
- `bind_endpoint`
- `start_serving`
- Ready lifecycle transition
- canonical boot-failure cleanup

필수 불변식:

1. Startup Recovery가 완료되어야 한다.
2. Built-in Catalog Seed가 완료되기 전에는 Ready가 공개되면 안 된다.
3. Seed 완료 이전에는 transport serving이 시작되면 안 된다.
4. Seed 실패 시 정상 Ready 경로로 이동하면 안 된다.
5. Seed 실패 시 canonical cleanup이 실행되어야 한다.
6. Cleanup 오류와 원래 Seed 오류가 함께 보존되어야 한다.

다음 경합도 검토한다.

- Seed 실행 중 Shutdown 요청
- Seed 실패와 외부 종료 신호 동시 발생
- Seed 성공 직후 readiness 전이
- readiness와 serving 사이의 경합
- Boot 실패 시 Singleton 및 transport 정리 순서

테스트에서 확인된 사실과 소스 코드에서 증명된 사실을 구분한다.

## 5. NB-02 — Console Shutdown Signal 감사

`apps/daemon/src/main.rs`의 Console Control Handler를 확인한다.

검토 대상 이벤트:

- CTRL_C_EVENT
- CTRL_BREAK_EVENT
- CTRL_CLOSE_EVENT
- CTRL_LOGOFF_EVENT
- CTRL_SHUTDOWN_EVENT

확인 사항:

1. `ctrl_handler`는 non-blocking notification만 수행하는가?
2. DB I/O, Mutex 대기, Drain, cleanup을 직접 실행하지 않는가?
3. `ExternalStopSignal`의 atomic notification이 적절한가?
4. EARLY_SHUTDOWN과 정상 run loop가 같은 signal source를 사용하는가?
5. 반복 신호가 중복 cleanup을 발생시키지 않는가?
6. Drain 중 추가 신호가 강제 종료나 안전 경계 우회를 일으키지 않는가?
7. Windows API 및 callback의 반환 계약이 적절한가?

보고서에서 CTRL_BREAK_EVENT 실프로세스 테스트는 PASS로 제시되었다.

다음 네 항목은 NOT RUN으로 보고되었다.

- CTRL_C_EVENT
- CTRL_CLOSE_EVENT
- CTRL_LOGOFF_EVENT
- CTRL_SHUTDOWN_EVENT

각 미실행 사유가 실제 환경 제약에 해당하는지 평가한다.

미실행을 PASS로 변경하지 않는다.

## 6. NB-03 — ExternalStopSignal Generation 동시성 감사

가장 우선순위가 높은 감사 영역이다.

대상:

- `ExternalStopSignal`
- `notify()`
- generation counter
- `observed_gen`
- `attempt_gen`
- `consumed_gen`
- `run_until_stopped_inner()`
- `run_until_stopped_with_signal()`
- legacy AtomicBool 처리 경로

다음 경계 시나리오를 모두 분석한다.

1. Drain 시작 전 signal
2. `attempt_gen` snapshot 직후 signal
3. Drain 진행 중 signal
4. Timeout 직전 signal
5. Timeout 처리 중 signal
6. Timeout 이후 Ready 복귀 및 retry
7. EARLY_SHUTDOWN과 정상 run loop 간 signal 소비
8. legacy AtomicBool과 generation signal의 동시 사용
9. 같은 signal이 여러 번 관찰되는 경우
10. signal notification과 shutdown request의 실행 순서 역전

특히 다음 코드 계약을 수학적 또는 상태 전이 관점에서 증명한다.

`consumed_gen = attempt_gen`

다음 사항을 판단한다.

- 이전 시도에서 발생한 stale request만 소비하는가?
- snapshot 이후 발생한 신규 request가 보존되는가?
- 신규 request가 유실되는 실행 순서는 없는가?
- Lost wakeup 가능성이 없는가?
- Retry 시 오래된 request가 무한 Drain을 일으키지 않는가?
- `SeqCst`, `Acquire`, `Release` 등 memory ordering이 요구사항과 일치하는가?

레거시 `swap(false, SeqCst)` 경로와 generation signal 경로의 조합도 별도로 분석한다.

단위 테스트 통과만으로 동시성 안전성을 증명했다고 판단하지 않는다.

## 7. Shutdown Lifecycle 감사

다음 세 가지 결과의 구분을 검증한다.

| 상태 | 의미 |
|---|---|
| RequestAccepted | Shutdown 요청 접수 |
| DrainCompleted | 안전한 작업 완료 경계 도달 |
| StoppedCleanly | Canonical cleanup 성공 및 최종 종료 |

실제 구현에서 다음을 검증한다.

1. `request_shutdown()`이 요청 접수 시점에 `StoppedCleanly`를 반환하지 않는가?
2. RequestAccepted와 실제 cleanup 실행이 분리되어 있는가?
3. DrainCompleted 이후 cleanup이 수행되는가?
4. Cleanup 성공 이전에 StoppedCleanly가 설정되지 않는가?
5. Cleanup 오류가 발생하면 FailedClosed로 전이되는가?
6. Cleanup 실패 시 `last_shutdown_outcome`이 잘못된 성공값을 보유하지 않는가?
7. 중복 Shutdown 요청이 cleanup을 중복 실행하지 않는가?
8. 이미 Draining 상태에서 추가 요청이 deadline을 부당하게 연장하지 않는가?

특히 다음 코드 경로를 추적한다.

- `request_shutdown()`
- `process_control_event()`
- `finish_stop_after_quiescence()`
- `cleanup_canonical()`
- `last_shutdown_outcome`
- `shutdown_phase()`

상태 변경 시점과 오류 전파 순서를 표로 기록한다.

## 8. Admission Gate / Drain Concurrency 감사

대상:

- `Mutex<AdmissionState>`
- `WorkAdmissionGuard`
- `try_admit_work()`
- Admission counter
- Active workers
- `ShutdownMode::RefuseIfBusy`
- Drain lifecycle transition

검토할 동시성 시나리오:

1. 신규 작업 admission 직전 Drain 시작
2. Admission lock 획득과 Shutdown 요청 경합
3. DB lock 검사 직후 다른 요청이 Drain을 시작하는 경우
4. WorkAdmissionGuard drop과 Drain 완료 동시 발생
5. 여러 스레드의 동시 Shutdown 요청
6. Drain 중 신규 작업 admission 시도
7. HeartbeatLost와 Drain 완료의 동시 발생
8. Cleanup 진행과 반복 Shutdown 요청

다음 불변식을 확인한다.

- Admission과 Drain 시작 사이에 신규 작업 유입이 없어야 한다.
- Drain 시작 이후 신규 작업은 거부되어야 한다.
- 기존 작업은 안전한 완료 경계까지 추적되어야 한다.
- RefuseIfBusy는 active work를 잘못 누락하지 않아야 한다.
- Mutex lock order가 일관되어야 한다.
- Deadlock 및 lost notification이 없어야 한다.

각 불변식에 대해 실제 동기화 경로를 근거로 설명한다.

## 9. Heartbeat / Fencing / Canonical Cleanup 감사

기존 Phase B-1 안전성 불변식이 유지되는지 확인한다.

### Heartbeat 및 Fencing

- HeartbeatLost 처리
- FatalStorageFencing 처리
- VerifiedOwned 검증
- DB Singleton lock release
- OS Singleton lock release
- Fencing token 보호
- Ownership 상실 시 Fail-Closed 동작

특히 VerifiedOwned 확인 없이 다른 Daemon의 DB Singleton row를 release할 수 있는 경로가 없어야 한다.

### Canonical Cleanup

다음 종료 경로를 각각 검토한다.

- 정상 종료
- Seed 실패
- Boot 실패
- Drain 완료
- HeartbeatLost
- FatalStorageFencing
- Cleanup 일부 실패

검토 사항:

- `cleanup_executed` 설정 시점
- 중복 cleanup 방지 방식
- cleanup 동기화
- OS lock과 DB lock의 release 순서
- 일부 cleanup 실패 후 후속 정리 가능 여부
- 오류 누적 및 원인 보존
- `StoppedCleanly` 기록 시점

Cleanup 오류가 존재하는데 StoppedCleanly로 전환되는 경로가 없는지 확인한다.

## 10. OBS-05 — shutdown_for_tests() 감사

전체 Production source를 검색한다.

검색 범위:

- `crates/`
- `apps/`

확인 대상:

`shutdown_for_tests`

다음 사항을 구분한다.

- 실제 production 호출
- production module에서의 API 공개
- 테스트 코드의 잔존 호출
- 문서 또는 주석에만 존재하는 참조

Production 종료 경로에서 테스트 전용 helper가 호출되지 않아야 한다.

## 11. G03 테스트 감사

대상:

`crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`

G03 블록의 변경만 확인한다.

필수 검증:

1. 기존 `StoppedCleanly` 즉시 반환 단언이 `RequestAccepted`로 정정되었는가?
2. `run_until_stopped(None)`가 실제 lifecycle 종료를 기다리는가?
3. 최종 `DaemonState::Stopped`를 확인하는가?
4. `cleanup_errors().is_empty()`가 canonical cleanup 오류를 충분히 검증하는가?
5. WaitingApproval 및 Paused의 DB 영속성 검증이 보존되었는가?
6. 테스트 수정으로 기존 B-1 기능을 약화하지 않았는가?

기존 테스트의 검증 수준을 비교하여 변경 전후 차이를 기록한다.

## 12. 테스트 결과 독립 검증

가능한 환경에서 다음 명령을 실행한다.

```powershell
cargo fmt --all -- --check

cargo test -p gantry-app --test daemon_lifecycle_and_shutdown --offline

cargo test -p gantry-storage --test mission_05_b1_startup_recovery --offline

cargo test --workspace --offline

cargo clippy --workspace --all-targets --offline -- -D warnings

cargo build -p gantry-daemon -p gantry-cli -p gantry-desktop --offline

git diff --check
```

실행 결과를 다음 기준으로 분류한다.

- PASS
- FAIL
- NOT RUN

구현 보고서는 다음 수치를 제시하고 있다.

- Gantry App 집중 테스트: 8 passed
- Storage startup recovery: 2 passed
- Workspace unit/integration: 91 passed
- Workspace doctests: 8 passed
- Workspace 합계: 99 passed
- subprocess helper: 1 passed로 별도 표기

이 수치의 실제 집계 관계를 확인한다.

subprocess helper가 별도의 독립 테스트 실행인지, 부모 테스트에서 생성된 프로세스의 보조 실행인지 명확히 구분한다.

보고서의 테스트 수와 실제 실행 결과가 다르면 차이를 기록한다.

### 테스트 안전성

- 테스트 전 Working Tree 상태 기록
- 테스트 실행 후 Working Tree 상태 재확인
- Cargo 명령이 승인된 소스 파일을 변경하지 않았는지 확인
- 테스트 중 생성된 파일 및 빌드 아티팩트의 위치 확인

테스트 실행 과정에서 소스 변경이 발생하면 원인을 기록하고 추가 작업을 중단한다.

## 13. 변경 범위 감사

실제 `git diff HEAD`를 기준으로 다음 사항을 확인한다.

- 정확히 승인된 6개 파일만 수정되었는가?
- 신규 소스 파일이 생성되지 않았는가?
- Cargo.toml 변경이 없는가?
- Cargo.lock 변경이 없는가?
- DB Migration 및 schema 변경이 없는가?
- Dependency 변경이 없는가?
- service.rs 제한 범위를 준수했는가?
- G03 테스트의 수정 범위를 준수했는가?
- 기존 Untracked 문서 2개가 그대로 보존되었는가?
- Staged 변경이 없는가?
- Commit / Push가 발생하지 않았는가?

승인 범위 밖 변경이 발견되면 별도 발견 사항으로 기록한다.

## 14. 감사 판정

다음 중 하나를 판정한다.

### PASS

- 핵심 구현 계약 충족
- 안전성 불변식 독립적으로 확인
- Blocker 및 High 없음
- 필수 검증 충분

### PASS_WITH_NON_BLOCKING_RISKS

- 핵심 계약 충족
- Blocker 및 High 없음
- 제한적인 잔여 위험 존재
- 미실행 OS 검증 등 제한사항 명확히 문서화

### BLOCKED

- 핵심 계약 위반
- 동시성 또는 fencing 안전성 문제
- 승인 범위 위반
- 필수 검증 불충분
- StoppedCleanly의 잘못된 성공 전이
- Signal 유실 또는 stale request 재처리 문제

검증되지 않은 사항을 PASS로 간주하지 않는다.

## 15. 발견 사항 기록 형식

각 발견 사항을 다음 형식으로 기록한다.

- Finding ID
- Severity
- 관련 파일
- 라인 번호
- 재현 조건
- 실제 동작
- 기대 동작
- 근거
- 영향
- 최소 수정 제안
- 후속 Slice 영향

Severity:

- BLOCKER
- HIGH
- MEDIUM
- LOW
- OBSERVATION

문제를 발견해도 직접 수정하지 않는다.

## 16. 최종 감사 보고서

최종 보고서 경로:

`docs/missions/MISSION-05/MISSION-05-PHASE-B-2.1-INDEPENDENT-IMPLEMENTATION-AUDIT.md`

이 파일은 이번 감사의 유일한 신규 산출물이다.

기존 코드, 테스트, 작업 지시서 및 다른 문서는 수정하지 않는다.

보고서에는 다음 항목을 포함한다.

1. 감사 개요
2. 기준 HEAD 및 감사 시작 Git 상태
3. Working Tree Diff 검토 결과
4. 6개 파일별 감사 결과
5. NB-01 Seed / Readiness 결과
6. NB-02 Console Signal 결과
7. NB-03 ExternalStopSignal 결과
8. Shutdown Lifecycle 결과
9. Admission Gate / Concurrency 결과
10. Heartbeat / Fencing / Canonical Cleanup 결과
11. OBS-05 결과
12. G03 테스트 계약 결과
13. 테스트 및 빌드 독립 검증 결과
14. 발견 사항 목록
15. 승인 범위 준수 여부
16. 잔여 위험 및 후속 Slice
17. 최종 판정

모든 핵심 판단에 소스 파일 경로와 라인 번호를 포함한다.

## 17. 최종 작업 제약

이번 감사는 코드에 대한 STRICT READ-ONLY 작업이다.

허용되는 파일 작업은 최종 감사 보고서 1개를 새로 생성하는 것뿐이다.

금지:

- 기존 소스 코드 수정
- 테스트 코드 수정
- 기존 문서 수정 또는 삭제
- 신규 소스 파일 생성
- Git Stage
- Commit
- Push
- Fetch
- Pull
- Reset
- Branch 변경
- 자동 포맷 또는 자동 복구
- 승인되지 않은 변경사항 정리

감사 완료 후에는 최종 보고서와 Git 상태를 확인하고 작업을 종료한다.

**이번 단계는 구현 승인이 아니라 독립 감사 단계다. 감사 결과에 따라 B-2.1 Commit/Push 여부를 별도로 결정한다.**