# Mission 04 Residual Safety Hardening — Addendum 02

- 작업 유형: 기존 Mission 04 후속 안전성 보완
- 작업 모드: IMPLEMENTATION + TESTING (Git 쓰기 제외)
- 기준 커밋: `28ad9581d0594086651643ba0567c4eb0a7ebede`
- 기준 브랜치: `master`
- 저장소: `C:\projects_ai\gantry`
- 목적: Mission 04 최종 감사에서 확인된 잔여 안전성 이슈 3건을 최소 변경으로 보완

## 1. 작업 원칙 및 범위

이번 작업은 Mission 04의 후속 보완이다. Mission 05 Daemon/IPC 설계나 구현은 포함하지 않는다.

반드시 지킬 사항:

1. 시작 시 `git status --short --untracked-files=all`과 `git log -1 --oneline`을 확인한다. 기준 HEAD가 `28ad958`가 아니거나 예상하지 못한 기존 변경이 있으면 수정하지 말고 중단·보고한다.
2. Mission 04의 기존 코드·테스트·문서 구조를 먼저 읽고 실제 호출 흐름을 확인한 뒤 수정한다. 보고서의 줄 번호를 현재 소스에 그대로 가정하지 않는다.
3. 기존 Mission 04 동작을 보존하고 아래 세 항목에 필요한 최소 범위만 변경한다.
4. Migration v1~v4는 변경하지 않는다. 새 Migration, 신규 테이블, 스키마 변경이 반드시 필요하다고 판단되면 임의 구현하지 말고 근거와 대안을 보고하고 중단한다.
5. Mission 00~03 기록·아키텍처·ADR 및 Mission 03의 `M03-HARDEN-01` 보호 규칙을 변경하지 않는다.
6. 테스트 전용 기능·Fault Injection은 프로덕션 CLI/Desktop 빌드에 노출하지 않는다.
7. `git add`, `git commit`, `git push`, `git reset`, amend, force push를 수행하지 않는다.
8. 구현 후 READ-ONLY Git 감사가 가능하도록 변경 파일, 테스트, 남은 제한사항을 보고한다.

## 2. RS-01 — Retry Budget 이중 차감 방지

### 감사에서 확인된 문제

`finalize_and_evaluate_attempt`가 RetryableFailure를 처리할 때 이미 Task를 `Retrying`으로 전이하고 `mission.retries_used`를 증가시킨다. 이후 Mission이 일시 정지된 상태에서 `request_task_retry`를 호출하면, 현재 구현은 같은 재시도에 대해 `retries_used`를 한 번 더 증가시킬 수 있다. 이 경우 마지막 재시도 예산이 남아 있어도 정상적인 재개·재시도 요청이 거부될 수 있다.

### 요구사항

1. 재시도 예산은 사용자/API가 재시도 명령을 몇 번 호출했는지가 아니라 **새로운 재시도 실행을 승인한 횟수**를 기준으로 정확히 한 번만 소비한다.
2. Task가 이미 `TaskStatus::Retrying`이면 해당 RetryableFailure 처리에서 재시도 예산이 이미 차감되었는지 현재 상태·저장 계약을 통해 확인하고, 같은 재시도를 위해 `retries_used`를 다시 증가시키지 않는다.
3. 이 경우 `request_task_retry`는 이미 승인된 Retry의 진행을 재개하는 의미로 처리한다. 새로운 TaskAttempt/GraphRun은 기존 실행 흐름에 따라 필요한 시점에 정확히 한 번만 생성되어야 한다.
4. Task가 아직 `Retrying`이 아니며 새 명시적 재시도 승인이 필요한 기존 경로는 기존 SafeToRetry, retry_budget, max_attempts, idempotency 검사를 그대로 유지하고 예산을 정확히 한 번 차감한다.
5. 중복 요청, 재전송, 이미 활성 Attempt가 존재하는 경우 예산이 추가 차감되거나 두 번째 실행이 생성되지 않도록 한다.
6. `RequiresIntervention`, `NotRetryable`, `BudgetExceeded`, 종단 상태를 우회할 수 없어야 한다.

### 필수 테스트

- **경계 예산 테스트:** RetryableFailure에서 이미 `retries_used`가 증가해 Task가 `Retrying`이 된 직후 Mission을 Pause한다. 남은 예산이 정확히 0 또는 마지막 1회인 경계에서 `request_task_retry`를 호출했을 때 동일 재시도에 대한 이중 차감 없이 기존 정책대로 진행되는지 검증한다.
- **회계 불변 테스트:** 요청 전후 `retries_used` 변화가 같은 Retry에 대해 0인지, 새로운 Retry 승인이 필요한 경로에서는 정확히 +1인지 검증한다.
- **실행 단일성 테스트:** 동일 요청 재전송 시 TaskAttempt/GraphRun이 중복 생성되지 않는지 검증한다.
- **안전 게이트 회귀:** `RequiresIntervention` 및 `NotRetryable` 상태에서는 요청이 계속 거부되는지 검증한다.

테스트는 테스트 함수 내부에서 DB 행을 수동 조작해 정상 실행 흐름을 흉내 내지 말고, 실제 RetryableFailure → Retrying → Pause → request_task_retry 애플리케이션 경로를 사용한다.

## 3. RS-02 — Mission 취소 시 Orphan GraphRun 전파

### 감사에서 확인된 문제

`cancel_mission_impl`이 활성 `task_attempts`만 순회하면, TaskAttempt가 없는 Orphan GraphRun은 취소 대상에서 누락될 수 있다. 이 경우 Mission 취소 이후에도 해당 GraphRun이 비종료 상태로 실행을 계속할 수 있다.

### 요구사항

1. Mission 취소 시 Mission에 속한 모든 Task를 확인하고, 각 Task의 Orphan GraphRun(관련 TaskAttempt가 없는 GraphRun)을 취소 대상에 포함한다.
2. 이미 종료된 Orphan GraphRun에는 불필요한 취소 명령을 반복하지 않는다.
3. 비종료 Orphan GraphRun에는 기존 Graph Runtime의 취소 API를 사용한다. Loop 계층에서 Graph 노드 실행·취소 로직을 재구현하지 않는다.
4. 취소 응답만으로 성공을 가정하지 않는다. 기존 Graph Runtime의 상태 조회/취소 결과를 통해 실제 종료 상태를 확인한다. 취소가 거부되거나 결과가 불명확하면 Mission을 정상 `Cancelled`로 확정하지 않고 기존 Fail-Closed/NeedsIntervention 계약으로 처리한다.
5. Orphan의 GraphRun, Journal, Checkpoint, Tool 실행 증거를 삭제·수정·분리하거나 가짜 TaskAttempt를 만들어 연결하지 않는다. 취소는 실행 제어이지 이미 발생한 외부 부작용의 롤백을 의미하지 않는다.
6. 일반 TaskAttempt 기반 실행의 기존 취소 동작은 보존한다. Orphan 취소 실패 때문에 일부 실행만 취소된 상황을 성공으로 표시하지 않는다.
7. 반복 취소 요청은 멱등하게 동작해야 한다. 이미 취소되었거나 다른 종료 상태인 GraphRun을 다시 실행하거나 불필요하게 변경하지 않는다.
8. Orphan이 남아 있는 상태에서 Mission이 취소된 이후 Recovery/Detail 조회가 어떤 상태와 진단 정보를 반환하는지 기존 상태 모델에 맞게 정합성을 확인한다. Orphan 사실을 숨기거나 Mission의 종단 상태를 임의로 되돌리지 않는다.

### 필수 테스트

- **비종료 Orphan 취소:** TaskAttempt 없이 Task에 연결된 비종료 GraphRun을 만들고 Mission 취소를 호출한다. Orphan GraphRun에도 취소가 전달되고, 실행이 종료 상태가 된 뒤에만 Mission 취소가 완료되는지 검증한다.
- **취소 실패/불확실성:** Graph Runtime 취소가 실패하거나 종료를 확인할 수 없는 경우 Mission이 성공적으로 `Cancelled` 처리되지 않고 안전한 오류/개입 상태를 반환하는지 검증한다.
- **종료 Orphan:** 이미 종료된 Orphan에 취소를 중복 요청하지 않고 기존 증거를 보존하는지 검증한다.
- **증거 보존 및 단일성:** Orphan 취소 전후 TaskAttempt를 임의 생성하지 않고, GraphRun/Journal/Checkpoint/Tool invocation 증거가 보존되는지 검증한다.
- **반복 취소:** 동일 Mission에 취소를 반복 요청해도 새로운 GraphRun/Attempt 또는 부작용이 발생하지 않는지 검증한다.

구현 전에 `cancel_graph_run_impl`의 실제 종료 보장, GraphRun 상태 모델, 취소 시점의 동시성/레이스 조건을 확인한다. 안전한 취소 완료를 판정할 기존 API 계약이 없다면 성공을 추정하는 코드를 작성하지 말고 BLOCKED 사유를 보고한다.

## 4. RS-03 — Requested Mission의 Orphan Recovery 검사 순서

### 감사에서 확인된 문제

`inspect_mission_recovery_impl`에서 `Requested` 상태에 대한 조기 반환이 Orphan GraphRun 검사보다 앞서면, 정상 Loop 경로에서는 발생하지 않더라도 외부 API 등을 통해 `task_id`가 연결된 GraphRun이 먼저 생성된 예외 상황을 놓칠 수 있다.

### 요구사항

1. Recovery 검사에서 Mission 상태에 따른 `Requested` 조기 반환보다 먼저 Orphan GraphRun 검사를 수행한다.
2. Mission의 Task에 연결된 Orphan GraphRun이 있으면 `Requested` 상태라도 정상 시작 가능 또는 SafeToResume로 분류하지 않고 기존 `NeedsIntervention` 계약을 적용한다.
3. Orphan이 없는 일반 `Requested` Mission의 기존 반환 결과와 정상 시작 흐름은 변경하지 않는다.
4. Orphan 검사 결과의 Mission/Task/run 식별 정보와 Journal/Checkpoint/Tool 증거 보존 규칙은 F04-01과 동일하게 유지한다.
5. Recovery 분기 순서 변경으로 `Completed`, `Failed`, `Cancelled` 등 종단 상태가 부당하게 재개 가능 상태로 변하지 않도록 한다.

### 필수 테스트

- **Requested + Orphan:** Mission/Task가 `Requested`인 상태에서 기존 공개 Graph API를 이용해 `task_id`가 연결된 GraphRun을 생성하되 TaskAttempt는 생성하지 않는다. `inspect_mission_recovery`가 `NeedsIntervention` 및 Orphan 식별 정보를 반환하는지 검증한다.
- **Requested + No Orphan:** Orphan이 없는 일반 `Requested` Mission은 기존과 같은 결과를 반환하는지 검증한다.
- **종단 상태 회귀:** Mission 종단 상태가 Recovery 순서 변경으로 재개/재실행 가능 상태가 되지 않는지 검증한다.

테스트는 실제 공개 API 및 서비스 경로를 사용한다. Orphan 여부를 확인하기 위해 테스트에서 TaskAttempt를 수동 삽입하지 않는다.

## 5. 공통 회귀·품질 게이트

수정 후 다음 검증을 모두 수행한다.

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build -p gantry-cli
cargo build -p gantry-desktop
npm --prefix apps/desktop/ui test
npm --prefix apps/desktop/ui run build
```

추가 확인:

- Mission 04 관련 테스트가 각 RS 항목을 실제 애플리케이션 흐름으로 검증한다.
- Mission 03의 `M03-HARDEN-01` 비멱등 Tool 재시도 차단이 유지된다.
- `test-fault-injection` 등 테스트 전용 feature가 CLI/Desktop 프로덕션 의존성 그래프에 노출되지 않는다.
- Migration v1~v4 파일과 SHA-256이 변경되지 않는다.
- Mission 00~03 기록, `docs/architecture`, `docs/adr`, Graph compiler/runtime의 보호 대상 파일이 변경되지 않는다.
- 테스트용 임시 DB, WAL/SHM, 임시 폴더가 정리된다.
- `git diff --check`에 공백/충돌 마커 오류가 없다(CRLF 변환 안내는 별도 기록).

## 6. 문서 및 결과물

필요한 범위에서 다음 문서를 추가·갱신한다.

- 신규 결과 보고서: `docs/history/MISSION-04/residual-safety-hardening-report.md`
- `docs/PROJECT_STATE.md`
- `docs/history/mission-index.md`

기존 `docs/history/MISSION-04/final-report.md`는 완료 시점의 역사적 보고서이므로 불필요하게 다시 쓰지 않는다. Addendum 02 결과는 별도 후속 보고서로 기록한다.

보고서에는 다음을 포함한다.

1. RS-01~RS-03 각 구현 내용과 변경 파일/줄
2. 각 필수 테스트의 이름, 시나리오, 결과
3. 전체 테스트·빌드·정적 검사 결과
4. 테스트 전용 Feature 격리 결과
5. 보호 범위 및 Migration v1~v4 불변 확인
6. Modified / Added / Deleted 전체 파일 수와 목록
7. 잔여 제한사항 및 선택 개선 사항
8. Git 상태와 기준 HEAD

## 7. 완료 판정

세 항목을 모두 만족해야 PASS다.

- RS-01: 재시도 예산이 같은 Retry에 대해 이중 차감되지 않고, 새 Retry 승인에서는 정확히 한 번 차감된다.
- RS-02: Mission 취소가 비종료 Orphan GraphRun까지 전파되며, 실제 종료를 확인하지 못하면 Mission을 성공 취소로 표시하지 않는다.
- RS-03: Requested Mission도 Orphan 검사를 우회하지 않으며 정상 Requested 경로는 보존된다.

하나라도 안전하게 구현하거나 검증할 수 없으면 임의로 약화하지 말고 FINDING/BLOCKED로 보고한다.

완료 후 반드시 중단한다. Git add/commit/push는 별도 명시적 승인 전까지 수행하지 않는다.
