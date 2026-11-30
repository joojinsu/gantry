# Mission 05 — Phase B-1 Blocker Remediation Design Audit

## 1. 작업 목적

Mission 05 Phase B-1 Final Implementation Audit에서 발견된 두 Blocker(BLK-01, BLK-02)에 대해 구현 전 READ-ONLY 설계 검증을 수행한다.

이번 작업의 목적은 다음과 같다.

1. 두 결함의 실제 코드 경로와 영향 범위를 원본 소스 기준으로 재확인한다.
2. 제안된 최소 수정 방식이 기존 Singleton heartbeat, 일반 Execution Lock, fencing token 불변성과 충돌하지 않는지 검증한다.
3. 기존 테스트 구조 안에서 추가할 회귀 테스트의 정확한 시나리오와 검증 조건을 확정한다.
4. 구현에 필요한 정확한 파일 Allowlist와 변경 설계를 제시한다.

**이번 작업은 설계 감사만 수행한다. 구현하거나 테스트를 실행하지 않는다.**

## 2. 기준 상태

- Repository: `C:\projects_ai\gantry`
- Branch: `master`
- 기준 HEAD: `c2c099483855fa25d8683b541a94ac86e025a834`
- 현재 Working Tree: Mission 05 Phase B-1 구현 변경이 아직 Commit되지 않은 상태
- 직전 최종 감사 판정: `BLOCKED`
- 발견된 Blocker: `BLK-01`, `BLK-02`

중요:
- 현재 Working Tree의 Phase B-1 구현 변경을 기준으로 조사한다.
- 기준 HEAD로 파일을 되돌리거나 변경 사항을 폐기하지 않는다.
- `git reset`, `checkout`, `restore`, `clean` 등으로 현재 상태를 변경하지 않는다.
- 기존 24개 구현 Allowlist 및 현재 파일 상태를 보존한다.

## 3. 엄격한 작업 모드

`STRICT READ-ONLY / DESIGN ONLY`

금지 사항:

- 파일 생성, 수정, 삭제, 이동, 이름 변경
- 코드 패치 또는 자동 포맷팅
- 테스트 실행, 빌드, Cargo 명령, 벤치마크
- SQLite DB 생성·수정, 마이그레이션 실행, WAL/SHM 생성
- Git add, commit, push, reset, checkout, restore, clean, stash
- Lock, WAL, APR, journal, 임시 파일 생성
- 실제 daemon 기동 또는 프로세스/OS Mutex 조작

허용 사항:

- 소스 코드, 테스트 코드, Cargo manifest, 기존 설계 문서의 읽기
- `git status`, `git diff`, `git diff --check`, `git rev-parse`, `git log` 등 읽기 전용 Git 조회
- `rg`, `Select-String`, PowerShell 읽기 전용 파일 검사
- 기존 테스트의 정적 코드 검토
- 수정 설계와 테스트 명세 작성

결과 보고서는 대화에 제출한다. 보고서 파일을 Repository 안에 생성하지 않는다.

## 4. BLK-01 — `renew_execution_lock`의 Singleton Fencing 우회

### 감사 대상

- `crates/gantry-storage/src/repository.rs`
- `crates/gantry-storage/src/sqlite.rs`
- `crates/gantry-storage/src/ports.rs` 또는 실제 `StoragePort` 선언 위치
- `crates/gantry-app/src/daemon/singleton.rs`
- `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`
- `renew_execution_lock`의 모든 호출처

### 기존 감사에서 보고된 문제

`SqliteStorage::renew_execution_lock(resource_key, ...)`가 임의의 resource key를 받는 공개 쓰기 API인데, 현재 보고된 구현은 모든 키에 대해 일반 `TransactionBehavior::Immediate` 트랜잭션을 직접 연다.

이로 인해 `resource_key != SINGLETON_LOCK_KEY`인 일반 Execution Lock 갱신이 Singleton fencing 검사 경로를 우회할 가능성이 있다.

### 필수 확인 사항

1. `renew_execution_lock`의 정확한 시그니처, SQL UPDATE 조건, owner/token/expiry 검증을 확인한다.
2. 현재 전체 호출처를 검색하고 각각의 `resource_key` 값과 목적을 분류한다.
3. `HeartbeatHandle`이 `SINGLETON_LOCK_KEY`를 갱신하는 실제 경로와 일반 Execution Lock 갱신 경로를 구분한다.
4. `begin_fenced_immediate_tx`의 동작을 읽고 다음 사항을 확인한다.
   - 활성 Singleton fence가 없을 때의 결과
   - fence owner 또는 fencing token이 오래되거나 일치하지 않을 때의 결과
   - 정상 활성 fence에서 일반 Lock을 갱신할 수 있는지
   - 실패 시 트랜잭션이 롤백되고 DB 행이 변경되지 않는지
5. `renew_execution_lock(SINGLETON_LOCK_KEY, ...)`가 기존 Heartbeat 동작을 계속 지원해야 하는 이유와 별도 Singleton 트랜잭션의 필요성을 확인한다.
6. `begin_fenced_immediate_tx`로 일반 Lock 갱신을 보호할 때 재진입, 잠금 순서, 트랜잭션 중첩 또는 deadlock 위험이 없는지 검토한다.

### 검토할 최소 수정안

다음 분기 설계가 기존 API와 트랜잭션 타입에 맞는지 검증한다.

- `resource_key == SINGLETON_LOCK_KEY`: Singleton heartbeat 갱신을 위한 기존 직접 `IMMEDIATE` 트랜잭션 경로 유지
- 그 외 모든 `resource_key`: `begin_fenced_immediate_tx(&mut conn, "begin_renew_execution_lock")?` 경유

단, 이 형태를 그대로 승인하지 말고 실제 코드의 helper 시그니처, 반환 타입, borrow 범위, 에러 계약, SQL 실행 순서를 확인해 타당성을 판정한다. 문제가 있으면 더 안전한 최소 대안을 제시한다.

### 반드시 명세할 회귀 테스트

기존 `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`에 추가할 테스트 시나리오를 설계한다.

- **BLK01-T1 — Fence 없음:** 일반 resource key의 `renew_execution_lock`이 fencing 오류로 거부되고 대상 행이 변경되지 않는다.
- **BLK01-T2 — Stale/Mismatched Fence:** 현재 저장된 Singleton owner 또는 fencing token과 호출 측 daemon fence가 불일치하는 경우 일반 Lock 갱신이 거부되고 행이 변경되지 않는다.
- **BLK01-T3 — 정상 Fence:** 유효한 Singleton fence가 있을 때 정상적인 일반 Execution Lock 갱신이 가능하다.
- **BLK01-T4 — Singleton Heartbeat 호환성:** `SINGLETON_LOCK_KEY`의 정상 heartbeat 갱신은 기존 계약대로 성공한다.
- **BLK01-T5 — 호출 계약:** `HeartbeatHandle`이 실제로 사용하는 인자와 반환/오류 처리가 변경되지 않는다.

각 테스트에 대해 필요한 초기 DB 상태, 호출 인자, 예상 오류 코드, 갱신 전후 행 상태를 명시한다. 실제 실행은 하지 않는다.

## 5. BLK-02 — `release_execution_lock`의 Singleton 행 삭제 보호 누락

### 감사 대상

- `crates/gantry-storage/src/repository.rs`
- `crates/gantry-storage/src/sqlite.rs`
- `StoragePort`의 `release_execution_lock` 계약 및 전체 호출처
- `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`
- `release_singleton_lock_in_place` 구현과 호출처

### 기존 감사에서 보고된 문제

`acquire_execution_lock`에는 `resource_key == SINGLETON_LOCK_KEY`를 거부하는 보호 가드가 있지만, 대칭 쓰기 API인 `release_execution_lock`에는 동일한 보호가 없는 것으로 보고되었다.

정상 Singleton 종료 후 owner가 `released:` 형태로 바뀐 상태에서 일반 `release_execution_lock(SINGLETON_LOCK_KEY, ...)`가 행을 삭제할 수 있다면 fencing token의 단조 증가 불변성이 깨질 수 있다.

### 필수 확인 사항

1. `acquire_execution_lock`의 보호 가드와 오류 상수를 정확히 확인한다.
2. `release_execution_lock`의 전체 구현 및 SQL DELETE의 조건을 확인한다.
3. `release_execution_lock`의 모든 호출처와 전달 가능한 resource key를 조사한다.
4. 일반 Execution Lock 해제와 Singleton 해제의 책임 경계를 확인한다.
5. `release_singleton_lock_in_place`가 owner 및 fencing token을 조건으로 Singleton 행을 보존하는지 확인한다.
6. `released:` 상태에서 일반 fencing helper가 어떻게 동작하는지 확인한다.
7. 보호 가드를 함수 초기에 배치할 때 기존 트랜잭션/오류 계약이나 일반 Lock 동작에 부작용이 없는지 검토한다.

### 검토할 최소 수정안

`release_execution_lock` 시작 부분에서 `resource_key == SINGLETON_LOCK_KEY`이면 `SINGLETON_LOCK_PROTECTED` 오류를 반환하여 일반 삭제 경로로 들어가지 못하게 한다.

이 방식이 실제 오류 타입, 오류 코드, 반환 규약과 일치하는지 확인한다. `acquire_execution_lock`과 중복 코드를 공유할 필요가 있는지도 판단하되 불필요한 리팩터링은 제안하지 않는다.

### 반드시 명세할 회귀 테스트

기존 `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`에 추가할 테스트 시나리오를 설계한다.

- **BLK02-T1 — Singleton 행 삭제 차단:** `release_execution_lock(SINGLETON_LOCK_KEY, owner_id)`가 `SINGLETON_LOCK_PROTECTED`로 거부된다.
- **BLK02-T2 — Released Singleton 보호:** owner가 `released:` 상태인 Singleton 행도 일반 release API로 삭제할 수 없다.
- **BLK02-T3 — Token 보존:** 차단된 호출 전후 Singleton 행과 fencing token이 동일하게 유지된다.
- **BLK02-T4 — 정상 Singleton 해제:** 승인된 `release_singleton_lock_in_place` 경로는 기존 owner/token CAS 계약대로 동작한다.
- **BLK02-T5 — 일반 Lock 해제 호환성:** `SINGLETON_LOCK_KEY`가 아닌 정상 Execution Lock은 기존 API로 정상 해제된다.

각 테스트의 초기 상태, 호출 인자, 기대 오류/성공, 행 존재 여부, fencing token 전후 값을 구체적으로 명시한다. 실제 실행은 하지 않는다.

## 6. 범위와 파일 Allowlist

구현 단계의 잠정 최소 Allowlist는 기존 허용 파일에 이미 포함된 다음 2개 파일이다.

1. MODIFY `crates/gantry-storage/src/repository.rs`
2. MODIFY `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`

이번 설계 감사에서는 파일을 수정하지 않는다.

추가 파일이 필수라고 판단되면 임의로 범위를 늘리지 말고 다음을 보고한다.

- 추가 파일 경로
- 해당 파일이 꼭 필요한 이유
- 기존 Allowlist 내부에서 해결할 수 없는 이유
- 추가 변경이 미치는 영향

다음은 별도 승인 없이 변경 설계 범위에 포함하지 않는다.

- `crates/gantry-app/src/daemon/singleton.rs`
- `crates/gantry-storage/src/sqlite.rs`
- `StoragePort` 공개 시그니처
- DB schema/migrations
- 다른 crate의 API 또는 의존성
- Phase B-2 IPC/Named Pipe
- NB-01~NB-03 lifecycle 관찰 사항

단, 조사 과정에서 해당 영역과의 실제 계약 충돌이 발견되면 증거와 함께 보고하고 임의로 확장하지 않는다.

## 7. Non-Blocking 및 Observation 처리 원칙

NB-01~NB-03 및 OBS-01~OBS-03을 이번 필수 수정에 섞지 않는다.

각 항목에 대해:
- B-1 blocker 수정에 반드시 포함해야 하는지
- Phase B-2 전 별도 Mission/Follow-up으로 이연 가능한지
- 이연 시 필요한 안전 조건

만 간단히 판단한다. 별도 승인이 없는 한 구현 범위를 확장하지 않는다.

## 8. 최종 보고서 형식

다음 구조로 결과를 제출한다.

1. 작업 개요 및 기준 HEAD/Working Tree 확인
2. BLK-01 실제 코드 경로 및 근본 원인
3. BLK-01 최소 수정 설계 및 트랜잭션 정합성
4. BLK-01 회귀 테스트 명세
5. BLK-02 실제 코드 경로 및 근본 원인
6. BLK-02 최소 수정 설계 및 불변성 정합성
7. BLK-02 회귀 테스트 명세
8. 호출처 및 공개 API 호환성
9. 최종 수정 Allowlist
10. NB/OBS 이연 권고
11. 위험 및 미확인 사항
12. 최종 판정

최종 판정은 다음 중 하나만 사용한다.

- `READY_FOR_IMPLEMENTATION`: 두 결함의 원인·수정 경로·회귀 테스트가 소스 기준으로 명확하고 충돌이 없다.
- `READY_WITH_CONDITIONS`: 구현은 가능하나 명시된 조건이나 제한이 필요하다.
- `BLOCKED`: 설계 충돌, 불명확한 호출 계약 또는 해결되지 않은 보안 문제가 남아 있다.
- `INSUFFICIENT_EVIDENCE`: 필요한 실제 소스/호출처 근거를 확인할 수 없다.

각 주요 주장에는 실제 파일 경로와 줄 번호를 제시한다. 보고서에 이전 감사의 내용을 단순 반복하지 말고 이번 READ-ONLY 검증에서 확인한 근거를 사용한다.

## 9. 종료 조건

반드시 다음을 명시한다.

- 파일 생성·수정·삭제·이동: 0건
- 테스트/빌드/Cargo 실행: 0건
- Git 쓰기: 0건
- 기준 HEAD 변경: 없음
- Working Tree 변경: 없음
- 구현/Commit/Push 수행: 없음
- 구현 승인은 별도 사용자 승인 필요

**이 설계 감사가 끝나도 구현을 시작하지 않는다. 사용자가 수정 설계를 확인하고 명시적으로 승인한 이후에만 별도 구현 작업을 수행한다.**
