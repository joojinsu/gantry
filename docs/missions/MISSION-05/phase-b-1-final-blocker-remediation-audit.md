# Mission 05 — Phase B-1 Final Blocker Remediation Audit

## 1. 목적과 기준

직전 구현 보고서에서 BLK-01/BLK-02 수정 완료(`IMPLEMENTATION PASS`)가 보고되었다. 이번 작업은 실제 소스, 테스트 코드, Git 상태를 독립적으로 재검증하는 `STRICT READ-ONLY / FINAL REMEDIATION AUDIT`다.

- Repository: `C:\projects_ai\gantry`
- Branch: `master`
- 기준 HEAD: `c2c099483855fa25d8683b541a94ac86e025a834`
- Phase B-1 전체 변경은 미커밋 상태로 보존되어야 한다.
- 이번 보완 대상 파일:
  1. `crates/gantry-storage/src/repository.rs`
  2. `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`

감사 시작 시 `git rev-parse HEAD`, `git branch --show-current`, `git status --short --untracked-files=all`, `git diff --check`, `git diff --stat`을 읽기 전용으로 확인한다.

## 2. 작업 모드 — STRICT READ-ONLY

금지:
- 파일 생성/수정/삭제/이동/이름 변경
- 테스트, 빌드, Cargo, Clippy, rustfmt 실행
- SQLite/마이그레이션/WAL/SHM 생성 또는 변경
- Git add/commit/push/reset/checkout/restore/clean/stash
- staging area 변경, daemon 기동, OS Mutex/LockFile 조작

허용:
- 소스/테스트/문서 읽기
- `git status`, `git diff`, `git diff --check`, `git rev-parse`, `git log` 등 읽기 전용 조회
- `rg`, `Select-String`, PowerShell 읽기 전용 바이트·공백 검사

감사 보고서는 대화에 제출한다. Repository에 파일을 만들지 않는다. 이번 감사에서 테스트/빌드/Cargo 명령을 재실행하지 않는다.

## 3. BLK-01 — renew_execution_lock Fencing 최종 감사

대상:
- `crates/gantry-storage/src/repository.rs`
- `crates/gantry-storage/src/sqlite.rs`
- `crates/gantry-app/src/daemon/singleton.rs`
- `crates/gantry-app/src/ports.rs`
- `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`

구현 보고서가 주장한 변경:
- `resource_key == SINGLETON_LOCK_KEY`: 기존 직접 `TransactionBehavior::Immediate` 경로 유지
- 다른 모든 resource key: `begin_fenced_immediate_tx(&mut conn, "begin_renew_execution_lock")?` 경유
- 기존 owner/token/expiry 검증 및 CAS UPDATE 유지

정적으로 반드시 확인:
1. 조건 분기가 정확하고 일반 key가 fenced helper를 우회할 다른 경로가 없는가?
2. Singleton key 경로는 fenced helper로 바뀌지 않았으며 기존 Heartbeat 계약을 보존하는가?
3. 두 분기가 같은 transaction 타입/lifetime으로 이후 SQL을 공유하는가?
4. Fence 없음 + 활성 Singleton은 `ENGINE_DAEMON_ACTIVE`로 거부되는가?
5. owner/token 불일치 또는 stale fence는 helper의 `STALE_SINGLETON_FENCING` 등 실제 오류 계약으로 거부되는가?
6. 정상 fence에서는 같은 IMMEDIATE 트랜잭션 안에서 일반 Lock CAS/expiry 검사/갱신이 수행되는가?
7. 실패 시 대상 row가 바뀌지 않는가?
8. 공개 `StoragePort::renew_execution_lock` 시그니처와 `HeartbeatHandle`의 key/owner/token/TTL/clock 인자가 변하지 않았는가?
9. 일반 Lock renew 호출처 전체를 검색해 영향 범위를 확인한다.

### BLK-01 테스트 매핑

`mission_05_b1_singleton_storage.rs`의 테스트를 직접 읽고 아래 ID가 실제로 검증되는지 판단한다.

| ID | 필수 검증 |
|---|---|
| T1 | 활성 Singleton + Fence 미부착 storage의 일반 renew가 `ENGINE_DAEMON_ACTIVE`로 거부되고 owner/token/heartbeat/expiry 불변 |
| T2 | 오매칭 Fence 및/또는 실제 인계 후 stale Fence의 일반 renew가 거부되고 대상 row 불변 |
| T3 | 정상 Fence에서 일반 renew 성공, heartbeat/expiry 갱신, 일반 Lock fencing token 유지 |
| T4 | Fence 미부착 storage의 `SINGLETON_LOCK_KEY` 직접 heartbeat 갱신 계약 유지 |
| T5 | 실제 `SqliteStorage`를 사용하는 `HeartbeatHandle` 정상 갱신 및 실패/HeartbeatLost 경로 |

확인할 것:
- 실제 production `SqliteStorage`가 호출되는가? Mock이 fencing 검증을 대체하지 않는가?
- 활성 Singleton expiry가 시스템 시계 기준 충분히 미래인가?
- 실패 시 실제 DB row 전후 값(owner/token/heartbeat/expiry)을 비교하는가?
- T2가 가능하면 기존 coordinator/dead-owner proof 경로로 실제 인계를 수행하는가?
- HeartbeatHandle 작업이 스레드 join/정리를 수행하는가?
- 이미 존재하던 테스트와 신규 테스트를 구분하는가?

## 4. BLK-02 — release_execution_lock Singleton 삭제 차단 감사

대상:
- `crates/gantry-storage/src/repository.rs`
- `crates/gantry-storage/src/sqlite.rs`
- `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`

구현 보고서가 주장한 변경:
- `release_execution_lock`이 `in_immediate_transaction`에 진입하기 전에 `resource_key == SINGLETON_LOCK_KEY`를 검사
- 일치하면 `AppError::Conflict { kind: "SINGLETON_LOCK_PROTECTED", ... }` 즉시 반환
- 일반 key의 기존 DELETE 경로 유지

정적으로 반드시 확인:
1. guard가 transaction 진입 및 DELETE보다 앞에 있는가?
2. 오류 kind가 정확히 `SINGLETON_LOCK_PROTECTED`인가?
3. owner 값, active/released 상태, fence 부착 여부와 무관하게 key 기준으로 차단되는가?
4. 다른 Singleton DELETE 경로 또는 우회 호출처가 남아 있지 않은가?
5. `release_singleton_lock_in_place`만 owner/token CAS에 따라 행을 삭제하지 않고 제자리 해제하는가?
6. 일반 resource key의 기존 삭제 경로와 호출처에는 영향이 없는가?

### BLK-02 테스트 매핑

| ID | 필수 검증 |
|---|---|
| T1 | 활성 Singleton에 대한 fenced/unfenced 일반 release 모두 차단, 행과 token 보존 |
| T2 | `released:` owner 상태의 Singleton도 일반 release로 삭제 불가, 행/owner/token 보존 |
| T3 | 삭제 차단 이후 정식 coordinator 재획득 시 fencing token이 초기화되지 않고 단조 증가 |
| T4 | 정식 `release_singleton_lock_in_place`의 잘못된 owner/token 거부 및 정상 제자리 해제, token 보존 |
| T5 | 일반 Execution Lock release 성공, 해당 행만 삭제되고 Singleton 행은 영향 없음 |

오류 kind만 검사하고 DB 행/토큰 보존을 확인하지 않는 테스트는 충분한 회귀 테스트로 인정하지 않는다.

## 5. Git 범위 및 기존 Phase B-1 변경 보존

구현 보고서 기준 기대 상태:
- Branch `master`, HEAD `c2c099483855fa25d8683b541a94ac86e025a834`
- Modified tracked files 11개
- Untracked implementation files 13개
- Untracked governance documents 4개
- 삭제/이름 변경 0개
- staged changes 0개

Untracked 거버넌스 문서 4개:
- `docs/missions/MISSION-05/final-implementation-audit.md`
- `docs/missions/MISSION-05/phase-b-1-blocker-remediation-design-audit.md`
- `docs/missions/MISSION-05/phase-b-1-blocker-remediation-implementation.md`
- `docs/missions/MISSION-05/phase-b-1.2.3-implementation-approval.md`

필수 검사:
1. `git status --short --untracked-files=all`로 실제 목록을 대조한다.
2. `git diff --stat`은 untracked 파일 내용을 포함하지 않는다는 사실을 반영한다. 신규 테스트 파일 내용은 직접 읽어 확인한다.
3. untracked 신규 테스트 파일의 CRLF/BOM/최종 newline/trailing whitespace/tab/conflict marker를 읽기 전용 검사한다.
4. `git diff --check` 결과를 확인한다.
5. 추가 Cargo manifest/lock, migration, schema, docs/history, docs/adr 변경이 없는지 확인한다.
6. staging area가 비어 있고 HEAD가 유지되는지 확인한다.
7. 이전 Phase B-1 변경과 이번 두 파일의 보완 변경을 구분해 설명한다. 기존 Phase B-1도 같은 파일에 이미 변경을 포함하므로 기준 HEAD 대비 diff만으로 이번 추가 변경분을 혼동하지 않는다.

보호/무변경 대상(기준 HEAD 대비 기존 Phase B-1 변경은 별도 구분):
- `crates/gantry-app/src/commands.rs`, `ports.rs`, `daemon/**`
- `crates/gantry-app/src/service.rs`, `graph_service.rs`, `loop_service.rs`
- `crates/gantry-storage/src/sqlite.rs`, `graph_repository.rs`, `loop_repository.rs`
- `crates/gantry-adapters/**`, `apps/daemon/**`
- `apps/cli/**`, `apps/desktop/**`
- `migrations/**`, `docs/history/**`, `docs/adr/**`

이번 보완에서 위 파일에 추가 변경이 없어야 한다.

## 6. 검증 보고서의 증거 대조

이번 감사에서 검증 명령을 실행하지 않는다. 구현 보고서에 적힌 결과만 다음과 같이 대조한다.

- 대상 테스트 `cargo test -p gantry-storage --test mission_05_b1_singleton_storage --offline`: 5 passed
- `cargo fmt --all -- --check`: exit 0
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: exit 0
- `cargo test --workspace --offline`: 93 passed, 0 failed, 0 ignored
- `cargo build -p gantry-daemon -p gantry-cli -p gantry-desktop --offline`: exit 0
- `git diff --check`: exit 0

Windows AppContainer에서 Cargo lock 및 rustfmt 원자적 파일 교체에 Access Denied가 발생해 Cargo/rustfmt 쓰기 명령은 `BypassSandbox: true`로 재실행했다는 환경 기록을 유지한다. `cargo fmt --all -- --check` 및 `git diff --check`는 sandbox에서 실행했다고 구분한다.

실제 명령 출력 원문이 제공되지 않았다면, 사용자 보고서에 기록된 결과임을 명시한다. 감사자가 실행 출력을 직접 검증한 것처럼 표현하지 않는다.

기존 NOT RUN 유지:
- 서로 다른 Windows 사용자 SID 간 실 OS Mutex/SDDL 교차 계정 테스트
- 관리자 권한 파일 심볼릭 링크 실생성/거부 테스트

NB-01~NB-03 및 OBS-01~OBS-03은 이번 감사에서 해결된 것으로 승격하지 않는다.

## 7. 최종 판정

다음 중 하나만 선택한다.

- `APPROVED_FOR_FINAL_REVIEW`: BLK-01/02 코드·테스트·Git 범위가 정합하고 blocker가 없음. Commit 승인 자체는 아님.
- `APPROVED_WITH_NON_BLOCKING_RISKS`: Blocker는 해결됐으나 명시적 비차단 위험이 남음.
- `BLOCKED`: Blocker 잔존, 테스트 결함, 보호 범위 위반, 기존 계약 침해.
- `INSUFFICIENT_EVIDENCE`: 필요한 소스/테스트/Git 증거 부족.

다음은 BLOCKED 사유다.
- 일반 key renew가 fenced helper를 우회할 수 있음
- Singleton Heartbeat 직접 경로 계약 파손
- 일반 release API가 어떤 owner 상태에서든 Singleton row를 삭제 가능
- 정식 Singleton release가 row 또는 fencing token을 삭제/초기화
- 회귀 테스트가 실제 storage 경로 및 DB 전후 상태를 검증하지 못함
- 승인되지 않은 파일 변경, 기존 미커밋 변경 소실, staging/HEAD 예기치 않은 변경

## 8. 최종 보고서 형식

대화에 다음 항목으로 제출한다. Repository 안에 보고서를 만들지 않는다.

1. 작업 개요/branch/HEAD/READ-ONLY 조건
2. Working Tree 및 staged/untracked 현황
3. BLK-01 코드 감사(파일/줄 번호)
4. BLK-01 테스트 매핑과 검증 근거
5. BLK-02 코드 감사(파일/줄 번호)
6. BLK-02 테스트 매핑과 검증 근거
7. Heartbeat/정식 release/fencing token 불변성
8. 기존 Phase B-1 변경 및 Allowlist 보존
9. 보호 경로/API/schema/dependency 확인
10. 검증 보고서 증거 대조와 환경 제약
11. NOT RUN/NB/OBS/잔여 위험
12. 최종 판정 및 Commit 단계 진입 가능 여부

## 9. 종료 조건

반드시 보고:
- 파일 변경 0건
- 테스트/빌드/Cargo 실행 0건
- Git 쓰기 0건
- staging area 변경 0건
- HEAD 변경 없음
- 기존 Working Tree 변경 없음
- Commit/Push 없음

**감사가 통과해도 Commit/Push를 실행하지 않는다. 결과를 제출하고 사용자에게 별도 승인을 요청한다.**
