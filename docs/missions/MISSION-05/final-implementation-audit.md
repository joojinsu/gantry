# Mission 05 — Phase B-1 Final Implementation Audit

## 1. 작업 목적

Mission 05 Phase B-1 (B-1.2.3) 구현 완료 결과에 대한 최종 독립 감사를 수행한다.

구현 완료 보고서의 주장만 확인하는 것이 아니라 실제 Rust 소스 코드, 통합 테스트, 공개 API, 호출 경로, SQLite 트랜잭션 및 Git 변경 범위를 직접 대조하여 구현 정합성과 잔여 위험을 판정한다.

이번 단계는 구현 승인이나 Commit 승인을 수행하는 단계가 아니다.

## 2. 작업 모드 및 절대 제약

**STRICT READ-ONLY / FINAL IMPLEMENTATION AUDIT**

다음 작업을 절대 수행하지 않는다.

- 파일 생성·수정·삭제·이동
- Rust 소스 코드 수정
- 테스트 실행
- Cargo build / test / clippy 실행
- SQLite 데이터베이스 변경
- Migration 변경
- Git add / commit / push
- Git reset / checkout / restore / clean
- Lock / WAL / APR / 실행 저널 생성
- 기존 구현을 개선하거나 보완하는 작업

허용 작업:

- 소스 코드 및 테스트 코드 읽기
- Git status / diff / log / rev-parse 조회
- 기존 문서 및 ADR 조회
- 정적 검색 및 호출 그래프 추적
- 파일별 변경 범위 비교
- 읽기 전용 PowerShell 검사

검증 중 문제가 발견되더라도 직접 수정하지 않는다.

## 3. 기준선 및 변경 범위

기준 HEAD:

`c2c099483855fa25d8683b541a94ac86e025a834`

기준 브랜치: `master`

감사 대상 Allowlist는 다음과 같다.

### Modified 11개

1. `Cargo.toml`
2. `Cargo.lock`
3. `crates/gantry-app/src/commands.rs`
4. `crates/gantry-app/src/ports.rs`
5. `crates/gantry-app/src/lib.rs`
6. `crates/gantry-storage/src/sqlite.rs`
7. `crates/gantry-storage/src/repository.rs`
8. `crates/gantry-storage/src/graph_repository.rs`
9. `crates/gantry-storage/src/loop_repository.rs`
10. `crates/gantry-adapters/Cargo.toml`
11. `crates/gantry-adapters/src/lib.rs`

### Created 13개

1. `crates/gantry-app/src/daemon/ports.rs`
2. `crates/gantry-app/src/daemon/singleton.rs`
3. `crates/gantry-app/src/daemon/recovery.rs`
4. `crates/gantry-app/src/daemon/mod.rs`
5. `crates/gantry-adapters/src/daemon_identity.rs`
6. `crates/gantry-adapters/src/os_singleton.rs`
7. `apps/daemon/Cargo.toml`
8. `apps/daemon/src/main.rs`
9. `crates/gantry-adapters/tests/daemon_identity_and_os_singleton.rs`
10. `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`
11. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
12. `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`
13. `apps/daemon/tests/daemon_multiprocess_windows.rs`

사전 존재 문서:

`docs/missions/MISSION-05/phase-b-1.2.3-implementation-approval.md`

이 문서는 Allowlist에 포함되지 않으며, 기존 승인 기록으로 보존한다.

## 4. 감사 항목

### A. Git 변경 범위 및 기준선 무결성

다음을 확인한다.

1. HEAD가 기준 HEAD와 동일한가?
2. 승인된 Modified 11개가 정확히 변경되었는가?
3. 승인된 Created 13개가 정확히 생성되었는가?
4. 사전 존재 승인 문서 이외의 추가 변경이 있는가?
5. 보호 파일 및 디렉터리에 변경이 없는가?
6. 기존 Mission 00~04 기록이 보존되었는가?
7. 모든 13개 신규 파일의 공백 및 줄 끝 오류를 정적으로 확인했는가?

신규 파일은 Git 추적 대상이 아니므로 일반적인 `git diff --check`만으로 검사가 완료되었다고 판정하지 않는다. 파일 내용을 직접 읽어 검사하거나 읽기 전용 PowerShell 검사를 사용한다.

### B. Singleton 소유권 및 Windows OS 검증

검토 대상:

- `crates/gantry-app/src/daemon/ports.rs`
- `crates/gantry-app/src/daemon/singleton.rs`
- `crates/gantry-adapters/src/daemon_identity.rs`
- `crates/gantry-adapters/src/os_singleton.rs`
- `apps/daemon/src/main.rs`

검증 사항:

1. ProfileIdentity 계산이 Windows User SID와 canonical DB path에 정확히 결합되는가?
2. Named Mutex 이름 및 LockFileEx 소유권이 동일 profile을 기준으로 일관되는가?
3. `WAIT_OBJECT_0` / `WAIT_ABANDONED` / `WAIT_TIMEOUT` 처리가 정확한가?
4. Mutex와 LockFile의 획득 및 해제 순서가 안전한가?
5. 파일 Reparse Point 및 Junction 거부가 실제 파일 핸들 기준으로 수행되는가?
6. PID 생존 검사에 `OpenProcess`, `GetExitCodeProcess`, `GetProcessTimes`가 모두 적절하게 적용되는가?
7. PID 재사용에 따른 Creation-Time 불일치를 차단하는가?
8. Alive 및 Uncertain 상태에서 기존 소유권을 임의로 회수하지 않는가?
9. OS 오류가 Uncertain 또는 Fail-Closed로 처리되는가?

### C. VerifiedDeadOwnerProof 봉인 및 호출 경로

검토 대상:

- `crates/gantry-app/src/daemon/singleton.rs`
- `crates/gantry-app/src/daemon/ports.rs`
- `crates/gantry-app/src/ports.rs`
- `crates/gantry-storage/src/repository.rs`

검증 사항:

1. `coordinator_seal` 및 `proof_seal`의 실제 Rust visibility 확인
2. `VerifiedDeadOwnerProof`의 필드 및 생성 경로 확인
3. Deserialize / Default / From / 공개 생성자 / 외부 반환 API 존재 여부
4. `verify_and_bind_singleton_dead_owner`의 실제 호출처 전체 검색
5. Proof 발행과 SQLite CAS 검증 사이의 데이터 정합성
6. Proof 참조 전달 후 Drop되는 실제 생명주기
7. 테스트 Mock과 프로덕션 구현체의 분리
8. `pub(super)` 접근 범위와 실제 단일 호출처를 구분하여 평가

중요: `pub(super)`는 컴파일러가 접근을 허용하는 범위와 실제 호출처가 일치한다는 것을 의미하지 않는다. 현재 호출처가 하나라는 정적 감사 결과와 컴파일 타임 접근 제한을 별도로 판정한다.

### D. SQLite Singleton Fencing 및 트랜잭션 경계

검토 대상:

- `crates/gantry-storage/src/sqlite.rs`
- `crates/gantry-storage/src/repository.rs`
- `crates/gantry-storage/src/graph_repository.rs`
- `crates/gantry-storage/src/loop_repository.rs`

검증 사항:

1. `open_verified_and_migrate`의 실행 순서
2. PRAGMA `quick_check`와 미래 Schema Version 거부
3. Singleton Fence의 설정 및 제거 조건
4. `begin_fenced_immediate_tx`의 실제 구현
5. `in_immediate_transaction`의 Fencing 적용 여부
6. 모든 직접 Immediate Transaction 경로의 검색 및 분류
7. 승인된 8개 직접 TX 경로의 전환 여부
8. `SINGLETON_LOCK_KEY` 직접 획득 차단
9. Fence 불일치 및 소유권 불확실 시 Fail-Closed
10. 기존 `acquire_execution_lock` 및 `insert_project` 경로의 정합성
11. `owner_id` / `fencing_token` CAS 검증
12. Lease 만료 및 갱신 실패 처리

특히 코드 전체에서 `TransactionBehavior::Immediate` 및 트랜잭션 생성 경로를 검색하여 누락된 쓰기 경로가 없는지 확인한다.

직접 TX 개수와 공통 TX 개수는 실제 소스 검색 결과를 기준으로 산정한다. 기존 보고서에 없는 숫자를 추정하지 않는다.

### E. Startup Recovery 및 Lifecycle

검토 대상:

- `crates/gantry-app/src/daemon/recovery.rs`
- `crates/gantry-app/src/daemon/mod.rs`
- `apps/daemon/src/main.rs`
- 관련 테스트 파일

검증 사항:

1. 6개 Daemon 상태 전이의 유효성
2. `OwnedDaemonSession`의 기동 및 정리 순서
3. Singleton 획득과 SQLite Fence 부착 순서
4. Startup Recovery 실행 시점
5. 방안 2-A의 Non-Singleton Lock Fail-Closed 계약
6. 미만료 Lock 자동 만료 금지
7. 손상 DB 및 미래 Schema Version 처리
8. WaitingApproval / Paused 상태 보존
9. `seed_builtin_catalog`의 실행 시점
10. 정상 종료 및 비정상 종료 시 리소스 정리

### F. 테스트 및 검증 증거

다음 기존 테스트 파일을 직접 확인한다.

- `crates/gantry-adapters/tests/daemon_identity_and_os_singleton.rs`
- `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`
- `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
- `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`
- `apps/daemon/tests/daemon_multiprocess_windows.rs`

검증 사항:

1. 테스트가 실제 구현 경로를 호출하는가?
2. 테스트가 단순 Mock 결과 확인에만 의존하지 않는가?
3. SQLite 관련 테스트가 실제 DB 상태 및 Fence를 검증하는가?
4. 멀티프로세스 테스트가 실제 프로세스 간 경합을 검증하는가?
5. `Child::kill` 및 `CTRL_BREAK` 종료 경로가 분리되어 검증되는가?
6. Fencing Token 인계 및 재기동을 검증하는가?
7. 테스트 결과 보고서와 실제 테스트 케이스가 일치하는가?
8. NOT RUN 항목이 PASS로 잘못 표시되지 않았는가?

기존 테스트를 읽고 분석만 한다. 재실행하지 않는다.

### G. 프로덕션 경계 및 의존성

검증 사항:

1. `gantry-daemon`의 Composition Root가 `WindowsOsSingletonAdapter`만 주입하는가?
2. 프로덕션 `src` 및 `apps/daemon` 경로에 Mock 구현이 존재하지 않는가?
3. `test-fault-injection`이 프로덕션 Feature 그래프에 포함되지 않는가?
4. 신규 외부 Crate가 추가되지 않았는가?
5. 기존 Crate DAG가 유지되는가?
6. Phase B-3 구현이 조기에 유입되지 않았는가?

### H. 보호 범위 및 이전 Mission 회귀 위험

다음 경로의 변경 여부를 확인한다.

- `crates/gantry-app/src/service.rs`
- `crates/gantry-app/src/graph_service.rs`
- `crates/gantry-app/src/loop_service.rs`
- `apps/cli/`
- `apps/desktop/`
- `migrations/`
- `crates/gantry-domain/`
- `crates/gantry-harness/`
- `crates/gantry-graph/`
- `crates/gantry-loop/`
- `docs/`

Mission 04 및 기존 ADR의 계약이 변경되지 않았는지 확인한다.

## 5. 환경 제약 및 NOT RUN 관리

다음 두 항목은 이전 구현 보고서에서 NOT RUN으로 분류되었다.

1. 서로 다른 Windows 사용자 SID 간 실 OS Mutex/SDDL 교차 계정 검증
2. 관리자 권한 파일 심볼릭 링크 실생성 및 거부 검증

이번 감사에서 이를 임의로 PASS로 승격하지 않는다. 실행 증거가 없다면 NOT RUN으로 유지한다.

대신 정적 구현 코드와 기존 단위 테스트가 해당 보안 경계를 얼마나 뒷받침하는지 별도로 평가한다.

## 6. 최종 판정 기준

다음 네 가지 중 하나를 선택한다.

- `APPROVED_FOR_COMMIT`
- `APPROVED_WITH_NON_BLOCKING_RISKS`
- `BLOCKED`
- `INSUFFICIENT_EVIDENCE`

판정 원칙:

- 필수 보안 계약 위반: `BLOCKED`
- Allowlist 외 변경: `BLOCKED`
- Singleton Fencing 우회 경로 발견: `BLOCKED`
- Proof 위조 또는 검증 경로 우회 발견: `BLOCKED`
- 증거가 부족하여 핵심 계약을 검증할 수 없음: `INSUFFICIENT_EVIDENCE`
- 환경 제약에 따른 NOT RUN: 명확히 분리하고 잔여 위험으로 기록
- 선택 개선 사항: Non-Blocking으로 분류 가능

## 7. 최종 보고서 작성 형식

`docs/history/MISSION-05/final-implementation-audit.md`를 생성하지 않는다. 이번 단계는 READ-ONLY이므로 보고서는 작업 결과로만 제출한다.

보고서 구성:

1. 작업 개요 및 기준 HEAD
2. Git 변경 범위 감사
3. Allowlist 24개 파일 검증 결과
4. Singleton 및 Windows OS 검증 감사
5. Proof 봉인 및 호출 경로 감사
6. SQLite Fencing 및 전체 TX 경로 감사
7. Startup Recovery 및 Lifecycle 감사
8. 테스트 코드 및 기존 검증 증거 감사
9. 프로덕션 TCB 및 Feature/DAG 감사
10. 보호 범위 및 이전 Mission 회귀 감사
11. NOT RUN 및 환경 제약
12. 발견 사항 (Blocker / Non-Blocking / Observation)
13. 최종 판정 및 근거
14. Commit 전 필요한 후속 조치

각 핵심 판정에는 실제 파일 경로와 함수명, 관련 코드 위치를 제시한다.

완료 후 반드시 다음을 명시한다.

- 파일 변경 0건 여부
- 테스트 실행 0건 여부
- Git 쓰기 0건 여부
- 기준 HEAD 유지 여부
- Working Tree 상태
- Commit/Push 승인 필요 여부

이번 작업은 감사만 수행한다. 발견된 문제를 직접 수정하지 않는다.
