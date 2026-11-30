# Mission 05 — Phase B-1 BLK-01 / BLK-02 Remediation Implementation

## 1. 승인 및 작업 목적

사용자는 `Mission 05 — Phase B-1 Blocker Remediation Design Audit`의 `READY_FOR_IMPLEMENTATION` 설계를 승인했다.

이번 작업은 직전 Final Implementation Audit에서 확인된 두 Blocker만 최소 변경으로 수정하고, 해당 회귀 테스트를 추가한 뒤 검증하는 구현 작업이다.

- **BLK-01:** `renew_execution_lock()`의 일반 Execution Lock 갱신 경로에 Singleton Fencing을 적용한다.
- **BLK-02:** `release_execution_lock()`을 통한 Singleton Lock 행 삭제를 차단한다.

구현은 승인된 설계를 따르되, 실제 소스와 기존 테스트 fixture/API를 확인하여 테스트 시나리오를 정확하게 구성한다. 설계 보고서의 예시 코드를 기계적으로 붙여 넣어서는 안 된다.

## 2. 기준 상태 및 기존 변경 보존

- Repository: `C:\projects_ai\gantry`
- Branch: `master`
- 기준 HEAD: `c2c099483855fa25d8683b541a94ac86e025a834`
- 현재 HEAD는 위 기준과 일치해야 한다.
- 현재 Working Tree에는 이전 Mission 05 Phase B-1 구현 변경이 아직 Commit되지 않은 상태다.

작업 시작 시 다음을 읽기 전용으로 확인하고 보고서에 기록한다.

1. `git rev-parse HEAD`
2. `git branch --show-current`
3. `git status --short --untracked-files=all`

**중요:** 이번 작업은 기존 Phase B-1 변경 위에 두 파일만 추가 수정하는 작업이다. 기존 변경을 취소하거나 되돌리지 않는다. 기존 Modified 11개, 신규 구현 파일 13개, 거버넌스 문서 3개의 상태를 그대로 보존한다.

## 3. 구현 모드 및 허용 행위

`APPROVED IMPLEMENTATION + REGRESSION TESTING`

이번 승인으로 허용되는 행위:

- 아래 2개 Allowlist 파일의 코드 수정
- 아래 테스트 파일에 회귀 테스트 추가
- 관련 코드와 호출처를 읽어 구현 세부사항 확인
- 해당 테스트, 포맷 검사, Clippy, Workspace 테스트, 지정 바이너리 빌드 실행
- 읽기 전용 Git diff/status 검토

이번 승인으로 허용되지 않는 행위:

- Allowlist 외 파일의 생성·수정·삭제·이동·이름 변경
- Cargo.toml, Cargo.lock, DB schema, migrations, 공개 Trait/API 시그니처 변경
- `singleton.rs`, `sqlite.rs`, `ports.rs` 또는 CLI/Desktop/daemon Composition Root 수정
- NB-01~NB-03, OBS-01~OBS-03을 이번 수정에 포함하는 작업
- Git add/commit/push/reset/checkout/restore/clean/stash
- 기존 작업 파일의 되돌리기 또는 정리
- 별도 승인 없는 Phase B-2 작업

테스트 실행으로 생성되는 임시 DB/SQLite WAL 파일 등은 테스트 fixture의 임시 디렉터리 범위 안에서만 생성·정리한다. Repository에 테스트 산출물을 남기지 않는다.

## 4. 정확한 수정 Allowlist — 2개 파일

### MODIFY 1

`crates/gantry-storage/src/repository.rs`

허용 변경 위치:

1. `release_execution_lock`
2. `renew_execution_lock`

다른 함수, API 시그니처, 공통 트랜잭션 helper, 저장소 동작은 변경하지 않는다.

### MODIFY 2

`crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`

허용 변경:

- BLK-01 및 BLK-02 회귀 테스트 추가
- 기존 helper/fixture를 재사용하기 위한 최소한의 테스트 코드만 추가

테스트 편의를 이유로 production 코드나 타 테스트 파일을 수정하지 않는다. 테스트 파일 내 기존 검증을 삭제하거나 약화하지 않는다.

## 5. BLK-01 구현 — 일반 Lock 갱신에 Singleton Fencing 적용

### 5.1 대상 코드

`SqliteStorage::renew_execution_lock(...)`

기존 구현은 모든 `resource_key`에 대해 직접 `TransactionBehavior::Immediate` 트랜잭션을 열어 일반 Execution Lock 갱신 시 Singleton fence 검증을 우회할 수 있다.

### 5.2 승인된 수정 설계

연결을 연 다음, resource key에 따라 트랜잭션 경로를 분기한다.

- `resource_key == SINGLETON_LOCK_KEY`
  - 기존 직접 `TransactionBehavior::Immediate` 경로를 유지한다.
  - 기존 Singleton Heartbeat의 오류 계약과 동작을 변경하지 않는다.
- 그 외 모든 resource key
  - `self.begin_fenced_immediate_tx(&mut conn, "begin_renew_execution_lock")?`를 사용한다.
  - 이후 SELECT / owner-token-expiry 검증 / UPDATE / commit 로직은 기존 계약을 유지한다.

개념적 구조:

```rust
let mut conn = self.open_connection()?;
let tx = if resource_key == SINGLETON_LOCK_KEY {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| map_sql_err("begin_renew_execution_lock", e))?
} else {
    self.begin_fenced_immediate_tx(&mut conn, "begin_renew_execution_lock")?
};
```

실제 반영 전 해당 파일의 import, 반환 타입, lifetime/borrow, error mapping을 확인한다. 위 코드는 설계 형태를 설명하는 예시이며, 프로젝트의 실제 코드 스타일과 타입에 맞춰 적용한다.

### 5.3 반드시 유지할 불변성

1. `renew_execution_lock(SINGLETON_LOCK_KEY, ...)`의 직접 트랜잭션 경로는 유지한다.
2. `HeartbeatHandle`의 호출 시그니처와 전달 인자는 변경하지 않는다.
3. 일반 Lock 갱신은 Singleton fence 검증과 동일한 IMMEDIATE 트랜잭션 안에서 실행되어야 한다.
4. Fence가 없고 DB에 활성 Singleton이 존재하는 경우 비펜싱 일반 갱신은 `ENGINE_DAEMON_ACTIVE`로 거부되어야 한다.
5. Fence owner/token 불일치 또는 stale fence는 `STALE_SINGLETON_FENCING` 등 기존 helper 계약에 따라 거부되어야 한다.
6. 거부된 작업은 대상 Lock 행을 변경하지 않아야 한다.
7. 일반 Lock의 기존 owner, token, expiry 검증 및 `RenewedLockInfo` 반환 계약을 유지한다.
8. DB에 Singleton 행이 없거나 `released:` 상태인 단독 CLI/테스트 모드의 기존 Phase B-1 호환 정책을 이번 작업에서 임의로 변경하지 않는다.

### 5.4 BLK-01 회귀 테스트

다음 시나리오를 모두 검증한다. 기존 테스트 파일의 helper/API/fixture를 먼저 읽고, 실제 생성·인계 경로를 사용한다. 존재하지 않는 helper나 접근 불가능한 API를 가정하지 않는다.

**BLK01-T1 — 활성 Singleton + Fence 미부착 writer 거부**

- 유효한 활성 Singleton(owner/token, 만료 전)을 실제 storage 경로로 준비한다.
- Fence가 부착되지 않은 별도 `SqliteStorage` 연결을 준비한다.
- 일반 Execution Lock(`run:*` 등)을 갱신한다.
- 기대: `ENGINE_DAEMON_ACTIVE`로 거부된다.
- 갱신 대상 행의 `owner_id`, `fencing_token`, `heartbeat_at`, `expires_at`가 호출 전후 동일해야 한다.
- 중요: 이 테스트는 DB에 Singleton 행이 없거나 `released:` 상태인 환경에서 수행하면 안 된다.

**BLK01-T2 — Stale / Mismatched Fence 거부**

최소한 다음 중 실제 fixture로 재현 가능한 경로를 모두 포함한다.

- 잘못된 owner/token의 fence를 가진 storage가 일반 Lock을 갱신하는 경우
- 이전 daemon의 fencing token이 새 owner/token 인계 후 stale 상태가 된 경우

기대:
- 일반 Lock 갱신이 `STALE_SINGLETON_FENCING` 등 `begin_fenced_immediate_tx`의 실제 계약 오류로 거부된다.
- 일반 Lock 행의 owner/token/heartbeat/expiry가 변경되지 않는다.

새 owner의 정상 인계는 기존 Dead-owner proof / coordinator fixture를 통해 구성한다. 내부 private API를 우회하거나 테스트 전용 production API를 새로 만들지 않는다.

**BLK01-T3 — 정상 Fence의 일반 Lock 갱신**

- DB Singleton 행과 storage에 부착된 fence의 owner/token이 일치하고 만료 전인 상태를 준비한다.
- 일반 Lock의 owner/token도 일치하고 해당 일반 Lock이 만료되지 않은 상태로 준비한다.
- 일반 Lock 갱신을 수행한다.
- 기대: 갱신 성공, `heartbeat_at` 및 `expires_at` 갱신, 일반 Lock의 `fencing_token` 유지.

**BLK01-T4 — Singleton Heartbeat 직접 경로 호환성**

- 기존 방식으로 `SINGLETON_LOCK_KEY`의 heartbeat 갱신을 검증한다.
- 기존 테스트가 보장하던 Fence 미부착 storage 직접 호출 계약을 보존한다.
- 기대: 기존 Singleton heartbeat 오류/성공 계약이 변경되지 않고 Singleton fencing token이 유지된다.

**BLK01-T5 — HeartbeatHandle 호출 계약**

- 가능하면 기존 `HeartbeatHandle` 테스트 fixture와 Mock/실제 storage 구성을 재사용한다.
- `HeartbeatHandle`이 실제 전달하는 `SINGLETON_LOCK_KEY`, owner, fencing token, TTL, clock timestamp 계약이 변경되지 않았는지 확인한다.
- 성공 갱신과 오류 시 HeartbeatLost 통지 등 기존 lifecycle 계약을 보존한다.
- 동시성·스레드 테스트는 기존 테스트의 종료/join 패턴을 따라 누수 없이 작성한다.
- 이 시나리오를 별도 테스트로 추가하는 것이 기존 테스트와 중복되거나 불안정하다면, 기존 테스트가 해당 계약을 이미 직접 검증하는지 근거를 보고하고 중복 테스트를 만들지 않는다. 단, HeartbeatHandle 계약 검증 자체를 생략해서는 안 된다.

### 5.5 시간 결정성

`begin_fenced_immediate_tx`는 `ClockPort`가 아닌 시스템 `UtcTimestamp::now()`를 사용해 Singleton 만료를 검사한다.

따라서 활성 Singleton fixture는 테스트 실행 시점 기준으로 충분히 미래의 expiry를 가져야 한다. 설계 감사에서 제시된 방식대로 현재 시각을 기준으로 TTL 60초 이상을 설정하거나, 기존 helper의 안전한 미래 시각 생성 방식을 재사용한다.

고정된 과거 시각을 사용해 테스트가 간헐적으로 실패하지 않도록 한다.

## 6. BLK-02 구현 — Singleton Lock 삭제 차단

### 6.1 대상 코드

`SqliteStorage::release_execution_lock(resource_key, owner_id)`

현재 구현은 일반 `DELETE FROM execution_locks`를 수행하며, `SINGLETON_LOCK_KEY` 보호 가드가 누락된 것으로 확인되었다.

### 6.2 승인된 최소 수정 설계

함수의 트랜잭션 진입 전에 다음 보호를 수행한다.

- `resource_key == SINGLETON_LOCK_KEY`이면
  - `AppError::Conflict`
  - `kind: "SINGLETON_LOCK_PROTECTED"`
  - Singleton 해제 전용 API인 `release_singleton_lock_in_place` 사용을 안내하는 메시지
  - 즉시 반환
- 그 외 resource key는 기존 `in_immediate_transaction` + DELETE 동작을 그대로 유지한다.

`acquire_execution_lock`의 보호 가드와 일치하는 오류 계약을 사용하되, 메시지는 release 전용 API를 안내하도록 한다.

불필요한 helper 추출/리팩터링은 하지 않는다.

### 6.3 반드시 유지할 불변성

1. 어떠한 owner_id를 전달하더라도 일반 `release_execution_lock`은 `SINGLETON_LOCK_KEY`를 삭제할 수 없다.
2. 활성 Singleton 행도 일반 release API로 삭제할 수 없어야 한다.
3. `released:` owner 상태의 Singleton 행도 일반 release API로 삭제할 수 없어야 한다.
4. 일반 해제 API의 Singleton 차단은 transaction 시작 전에 발생해야 한다.
5. `release_singleton_lock_in_place`만 기존 owner/token CAS 규칙에 따라 Singleton을 제자리 해제한다.
6. 제자리 해제는 행을 삭제하지 않고 fencing token을 보존한다.
7. 일반 Execution Lock(resource key가 Singleton key가 아닌 경우)의 정상 해제는 기존대로 작동한다.

### 6.4 BLK-02 회귀 테스트

**BLK02-T1 — 활성 Singleton 행 삭제 차단**

- 활성 Singleton 행을 준비한다.
- 활성 Fence를 가진 storage에서 `release_execution_lock(SINGLETON_LOCK_KEY, active_owner)`를 호출한다.
- 가능하면 Fence 미부착 storage에서도 동일한 Singleton key 보호가 적용되는지 확인한다.
- 기대: `SINGLETON_LOCK_PROTECTED`.
- Singleton 행이 계속 존재하고 owner/token이 변경되지 않는다.

**BLK02-T2 — Released Singleton 행 삭제 차단**

- `release_singleton_lock_in_place`를 통해 Singleton을 정상 제자리 해제한다.
- `owner_id`가 `released:` prefix를 가진 상태인지 확인한다.
- Fence 미부착 storage에서 `release_execution_lock(SINGLETON_LOCK_KEY, released_owner)`를 호출한다.
- 기대: `SINGLETON_LOCK_PROTECTED`.
- 행은 계속 존재하고 released owner 및 fencing token이 그대로 보존된다.

**BLK02-T3 — Fencing token 단조 증가 보존**

- T2와 같은 방식으로 released Singleton 행에 대한 일반 DELETE 시도가 차단된 상태를 확인한다.
- 이후 기존 정식 coordinator/claim 경로로 새 owner가 Singleton을 인계/획득한다.
- 기대: 행이 삭제되어 token이 1로 초기화되지 않고 이전 token보다 큰 token이 발급된다.
- 실제 coordinator 인계에 필요한 기존 proof/fixture를 재사용하고 내부 보안 경계를 우회하지 않는다.

**BLK02-T4 — 정식 Singleton 제자리 해제 CAS 호환성**

- 잘못된 owner 또는 fencing token으로 `release_singleton_lock_in_place`를 호출한다.
- 기대: 기존 `STALE_FENCING_TOKEN` 등 실제 계약 오류, DB 행은 변경되지 않는다.
- 정확한 owner/token으로 호출한다.
- 기대: 성공, 행은 남고 owner가 `released:` 형태로 바뀌며 fencing token이 유지된다.

**BLK02-T5 — 일반 Execution Lock 해제 호환성**

- 일반 Execution Lock을 정상 획득/준비한다.
- `release_execution_lock(non_singleton_key, owner_id)`를 호출한다.
- 기대: 성공하고 해당 일반 Lock 행만 삭제된다.
- Singleton 행이 함께 존재하는 경우 Singleton 행과 token은 영향을 받지 않아야 한다.

## 7. 구현 및 검증 순서

아래 순서로 진행하고 단계별 결과를 기록한다.

### Step 1 — 사전 확인

- HEAD/branch/status 확인
- 두 Allowlist 파일과 관련 기존 테스트/helper/call site를 읽는다.
- 기존 uncommitted 변경사항 및 주변 diff를 보존한다.

### Step 2 — BLK-01 수정

- `renew_execution_lock`에 Singleton key 분기를 추가한다.
- 일반 key는 fenced transaction helper를 사용한다.
- 기존 Singleton key 동작과 SQL owner/token/expiry 검증은 유지한다.

### Step 3 — BLK-02 수정

- `release_execution_lock` 초기에 Singleton key guard를 추가한다.
- 일반 key 삭제 경로는 기존대로 유지한다.

### Step 4 — 회귀 테스트 추가

- 위 BLK01-T1~T5, BLK02-T1~T5의 계약을 모두 검증한다.
- 이미 존재하는 테스트가 특정 항목을 직접 검증한다면 중복은 피할 수 있으나, 기존 테스트 경로/근거와 신규 테스트가 커버하는 항목을 보고서에서 대응시킨다.
- assertion은 오류 kind뿐 아니라 DB 행의 보존/변경 여부를 검증한다.
- 테스트에서 실제 production 경로를 사용하고, Mock만으로 Storage 구현의 fencing 동작을 대신하지 않는다.
- 불안정한 sleep 기반 경쟁 조건 테스트를 새로 만들지 말고 기존 동기화 helper를 재사용한다.

### Step 5 — 대상 테스트 실행

```powershell
cargo test -p gantry-storage --test mission_05_b1_singleton_storage --offline
```

실패하면 원인을 분석하여 Allowlist 내 두 파일만 수정한다. 관련 없는 기존 실패를 임의로 고치지 않는다.

### Step 6 — 포맷 및 정적 분석

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
```

포맷 오류가 발견되면 승인된 두 파일만 포맷 변경한다. 포맷 명령으로 다른 파일이 바뀌면 해당 변경을 보존/정리하기 전에 사용자에게 보고하고 임의로 수정 범위를 확장하지 않는다.

### Step 7 — 전체 테스트 및 바이너리 빌드

```powershell
cargo test --workspace --offline
cargo build -p gantry-daemon -p gantry-cli -p gantry-desktop --offline
```

검증 명령이 환경/캐시/권한 문제로 실행되지 않으면 우회하거나 성공으로 기록하지 말고 정확한 명령, 종료 코드, 출력 요약과 함께 `NOT RUN` 또는 `BLOCKED`로 보고한다.

### Step 8 — 최종 범위 확인

```powershell
git diff --check
git status --short --untracked-files=all
git diff -- crates/gantry-storage/src/repository.rs
git diff -- crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs
```

반드시 확인:

- 이번 구현으로 새롭게 수정된 파일은 정확히 Allowlist 2개뿐이다.
- 기존 Phase B-1 Modified 11개 / Created 13개 및 거버넌스 문서 3개가 보존된다.
- 삭제/이름 변경이 없다.
- 기존 파일의 변경을 되돌린 흔적이 없다.
- 신규 외부 crate, Cargo manifest/lock 변경이 없다.
- docs, migrations, sqlite.rs, ports.rs, singleton.rs 등 보호 파일 변경이 없다.

## 8. 최종 보고서 형식

대화에 다음 항목을 포함한 구현 완료 보고서를 제출한다. Repository에 보고서 파일을 만들지 않는다.

1. 작업 개요 및 기준 HEAD/branch
2. 작업 전 Working Tree 상태
3. BLK-01 구현 변경 상세(파일 경로/함수/핵심 분기)
4. BLK-02 구현 변경 상세(파일 경로/함수/오류 코드)
5. 회귀 테스트 매핑 표
   - BLK01-T1~T5
   - BLK02-T1~T5
   - 각 항목: 신규/기존, 테스트 함수명, 검증 내용, 결과
6. 실행한 검증 명령과 실제 결과/종료 코드
7. 기존 전체 테스트 수 및 신규 추가 테스트 수(실제 출력에서 확인한 값만 기록)
8. Git diff/stat 및 정확한 변경 파일 목록
9. Allowlist·보호 범위 확인
10. 남은 위험 또는 NOT RUN
11. 최종 판정

최종 판정은 다음 중 하나로 한다.

- `IMPLEMENTATION PASS`: 두 Blocker 수정과 관련 검증이 모두 통과했고, 변경 범위가 정확히 2개 파일이다.
- `IMPLEMENTATION PASS WITH RISKS`: Blocker 수정은 통과했으나 명시적인 비차단 위험/환경 제약이 남아 있다.
- `BLOCKED`: Blocker가 해결되지 않았거나 핵심 검증이 실패했다.
- `INSUFFICIENT EVIDENCE`: 실제 실행 결과/코드 근거가 부족하다.

실행하지 않은 검증을 PASS로 기록하지 않는다.

## 9. Commit / Push 금지 및 종료 조건

이번 승인에는 Commit/Push 권한이 포함되지 않는다.

반드시 지킬 것:

- `git add` 수행 금지
- `git commit` 수행 금지
- `git push` 수행 금지
- staging area를 변경하지 않는다.
- HEAD는 `c2c099483855fa25d8683b541a94ac86e025a834` 그대로 유지한다.

작업 종료 시 다음을 명시한다.

- 이번 작업에서 수정한 파일: 정확히 2개인지
- 이전 uncommitted 변경 보존 여부
- 테스트/정적 분석/빌드 각각의 실제 결과
- HEAD 변경 여부: 없음
- Commit/Push 수행 여부: 없음
- 최종 감사 및 Commit 승인 필요 여부: 필요

**구현과 테스트가 성공해도 Commit/Push하지 않는다. 결과를 보고한 뒤 별도 최종 감사와 사용자의 명시적 승인을 기다린다.**
