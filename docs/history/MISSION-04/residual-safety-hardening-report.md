# Mission 04 Residual Safety Hardening Report — Addendum 02 & Addendum 03

- **Mission ID:** `MISSION-04` (`Addendum 02: RS-01 ~ RS-03` + `Addendum 03: RS02-AUDIT-01`)
- **Baseline Commit:** `28ad9581d0594086651643ba0567c4eb0a7ebede` (`master` / `origin/master`)
- **Date:** `2026-11-26`
- **Repository Root:** `C:\projects_ai\gantry`
- **Final Implementation Status:** **`PASS — RS02-AUDIT-01 resolved`**

---

## 1. Addendum 03 (`RS02-AUDIT-01`) — 근본 원인 및 원자적 잠금 소유권 수정

### 1.1 감사에서 확인된 근본 원인
- Addendum 02 초기 구현은 `cancel_mission_inner`에서 `is_graph_run_lock_active`로 `run:{run_id}` 실행 락을 읽기 전용으로만 조회한 뒤, 락을 소유하지 않은 상태에서 `cancel_graph_run_impl`을 호출했다.
- 따라서 읽기 전용 체크와 `cancel_graph_run_impl` 사이에 외부 `resume_graph_run` 또는 `recover_graph_run` 호출자가 `run:{run_id}` 락을 획득하고 노드를 실행할 수 있는 **TOCTOU 경쟁 조건**이 존재했다.

### 1.2 해결 구현: `GraphRunLockGuard` 및 사전 전체 정렬 획득
- **RAII 락 가드 (`crates/gantry-app/src/loop_service.rs`, `L43-L210`):**
  - `GRAPH_LOCK_TTL_SECONDS = 120` (Graph Runtime `graph_service.rs`와 동일 TTL).
  - 락 소유자 형식: `owner_id = format!("loop:cancel:{}:{}", ctx.client_id, ctx.correlation_id)`.
  - `GraphRunLockGuard::acquire` (`L105-L140`):
    - 기존 `StoragePort::get_execution_lock_info("run:{run_id}")` 조회 시 `expires_at` 파싱 불가(손상/비정규 리스 메타데이터)면 Fail-Closed(`MALFORMED_EXECUTION_LOCK`)로 거부한다.
    - 기존 `StoragePort::acquire_execution_lock`으로 `run:{run_id}` 리스를 원자적으로 획득하고, 즉시 `verify()`를 호출해 fencing token·owner_id·만료 전 유효 상태를 확인한다.
  - `GraphRunLockGuard::verify` (`L142-L174`): `verify_execution_lock_fencing` + `get_execution_lock_info` 재확인을 결합하여 소유자 불일치, 토큰 불일치, 리스 누락/만료 시 `LOCK_OWNERSHIP_UNCERTAIN`을 반환한다.
  - `GraphRunLockGuard::release` (`L176-L184`) 및 `release_all_run_guards` (`L198-L210`): Step C 완료 후 명시적 해제 직전에도 `verify()`를 실행해 동작 중 리스 유실/만료가 조용히 성공으로 처리되지 않도록 보장하며, `Drop` (`L187-L195`)은 조기 반환·오류 시 모든 기획득 락을 즉시 최선(best-effort) 해제해 누수를 방지한다.
- **락 순서 및 5단계 전체 취소 프로토콜 (`cancel_mission_inner`, `crates/gantry-app/src/loop_service.rs`, `L3584-L4059`):**
  1. **전역 락 순서 준수:** 항상 `mission:{mission_id}` (`MissionLockGuard`)를 외부에서 먼저 획득해 전 구간 유지하고, 이후 `run:{run_id}`를 사전순 오름차순으로 획득한다(GraphRun 락을 잡은 채 Mission 락을 획득하는 경로 없음).
  2. **Phase 1 — 읽기 전용 타깃 수집 (`L3640-L3665`):** 모든 활성 `TaskAttempt`(`is_active == true`)의 `run_id`와 모든 Task의 비종료 Orphan `GraphRun` `run_id` 합집합을 `BTreeMap`에 중복 제거·오름차순 정렬로 수집한다.
  3. **Phase 2 — All-or-Nothing 정렬 선획득 (`L3667-L3700`):** 어떠한 `cancel_graph_run_impl`, `TaskAttempt` 갱신, `Task`/`Mission` 상태 변경도 수행하기 전에 `BTreeMap` 오름차순으로 모든 `run:{run_id}` 가드를 선획득한다. 어느 하나라도 실패하면 즉시 기획득 가드를 전부 드롭(해제)한 뒤 Orphan은 `ORPHAN_GRAPH_CANCEL_INCOMPLETE`(`escalate_uncertain_orphan_cancel`), 활성 Attempt는 `GRAPH_CANCEL_INCOMPLETE`로 중단한다.
  4. **Phase 3 — 소유 락 하 대상 재검증 (`L3702-L3765`):** `mission` 및 모든 `run` 가드 유효성을 재확인하고, 활성 Attempt/비종료 Orphan 목록을 재조회해 보유 가드 집합에 빠진 신규 타깃이 있으면 모든 `run` 가드를 해제하고 정렬 선획득 라운드(최대 `MAX_CANCEL_LOCK_ROUNDS = 3`)를 처음부터 재시작한다(상위 락을 쥔 채 하위 락 획득 금지).
  5. **Phase 4 — 소유 락 하 취소 및 종료 검증 (`L3777-L3935`):** `get_graph_run_impl`로 재조회해 여전히 비종료인 Run에만 `cancel_graph_run_impl`을 호출하며, 완료 후 락 소유권(`guard.verify()`)과 `GraphRunStatus::is_terminal()`을 모두 재확인한다. 이미 종료된 Orphan은 호출하지 않고 저널·체크포인트·Tool 증거를 보존한다.
  6. **Phase 5 — Step C 직전 최종 Orphan 재검사 & 명시적 해제 (`L3937-L4050`):** Task/Mission을 `Cancelled`로 전이하기 직전 비종료 Orphan을 다시 스캔하고, 이상 없을 때만 Step C를 수행한 뒤 `release_all_run_guards`로 모든 락을 명시적으로 검증·해제한다.
- **테스트 전용 동시성 배리어 (`crates/gantry-app/src/ports.rs`, `L800-L806`):**
  - `#[cfg(feature = "test-fault-injection")]` 하위에 `LoopFaultPoint::AfterCancelLocksAcquiredBeforeCancel` 추가 (`cancel_mission_inner` `L3767-L3775`에서 모든 락 획득·재검증 완료 후, 첫 취소 부작용 직전에 발화).
  - 기존 진단용 `is_graph_run_lock_active` (`L523-L535`)는 `#[allow(dead_code)]`로 유지되며 취소 인가 프리미티브로는 사용하지 않는다.

---

## 2. Addendum 02 (`RS-01 ~ RS-03`) 유지 요약

### 2.1 RS-01 — Retry Budget 이중 차감 방지 (`PASS`)
- `is_retry_already_charged_for_task` 및 `request_task_retry_impl`이 `MissionLockGuard` 선획득 후 영속 평가·Attempt 이력을 대조해 `RetryableFailure`에서 이미 선차감된 `TaskStatus::Retrying` 재개는 `retries_used` 불변(`+0`), 새 재시도 승인은 `+1` 차감, 활성 Attempt 존재 시 `ACTIVE_ATTEMPT_EXISTS` 거부, `RequiresIntervention`/`NotRetryable` 차단을 그대로 유지한다.

### 2.2 RS-02 — Orphan GraphRun 취소 전파 (`PASS`)
- 위 Addendum 03 `GraphRunLockGuard` 선획득·정렬 취소 프로토콜로 TOCTOU 경쟁 조건까지 해소되었다.

### 2.3 RS-03 — Requested Mission의 Orphan Recovery 검사 순서 (`PASS`)
- `inspect_mission_recovery_impl`, `start_mission_inner`, `recover_mission_impl` 모두 `Requested` 조기 반환보다 앞서 `find_orphan_graph_run_for_mission`을 검사해 `NeedsIntervention` / `NEEDS_INTERVENTION`으로 Fail-Closed 차단하며, Orphan 없는 정상 `Requested` 및 종단 상태 동작을 보존한다.

---

## 3. 회귀 테스트 이름 및 단언 결과 (`crates/gantry-storage/tests/mission_04_loop.rs`)

모든 테스트는 직접 `insert_task_attempt` 호출 없이 공개 `PlatformApi` / `StoragePort` 경로로 수행되었다.

### 3.1 Addendum 03 신규 테스트 (`RS02-03-T1 ~ RS02-03-T4`)

| 테스트 ID & 함수명 | 검증 시나리오 및 주요 단언 | 결과 |
|---|---|---|
| **RS02-03-T1**<br>`mission_04_addendum_03_rs02_t1_external_run_lock_prevents_cancel_before_any_side_effect` | Task 1(활성 `WaitingApproval` Attempt `run_1`) + Task 2(비종료 `WaitingApproval` Orphan `run_2`) 구성 후 `run:{run_2}` 락 선점 → `cancel_mission` 실패(`ORPHAN_GRAPH_CANCEL_INCOMPLETE`) → `run_1`/`run_2` 모두 `WaitingApproval` 및 저널 길이 불변, Task 1 Attempt 활성 유지, Task/Mission 비취소 단언 → 락 해제 후 재취소 성공(`Cancelled`) | **PASS** |
| **RS02-03-T2**<br>`mission_04_addendum_03_rs02_t2_lock_ordering_and_all_or_nothing_pre_acquisition` | 비종료 `WaitingApproval` Orphan 2건(`earlier_run_id < later_run_id`) 중 **사전순 후행** `run:{later_run_id}`만 선점 → `cancel_mission`이 후행 Run ID 충돌로 실패 → 선행 `earlier_run_id` 락이 즉시 해제(누수 없음, 재획득 가능)되고 양 Run·Mission/Task 모두 무변경 단언 → 후행 락 해제 후 재취소 성공 | **PASS** |
| **RS02-03-T3**<br>`mission_04_addendum_03_rs02_t3_competing_resume_and_recover_blocked_while_cancel_owns_lock` | `ApprovalGateNode -> non_idemp_write_node` Orphan 실행 후 `grant_approval`까지 승인 완료 → `cancel_mission_with_fault_hook`으로 `AfterCancelLocksAcquiredBeforeCancel` 배리어 진입 → 별도 OS 스레드(`std::thread::scope`)에서 동일 `run_id`에 대해 `recover_graph_run` 및 `resume_graph_run` 동시 호출 → 두 호출 모두 `LOCK_CONFLICT` 거부 및 `workspace_write_count` 변화 `0` 단언 → 취소 완료 후 `Cancelled`, 락 해제(`None`), 부작용 `0` 단언 | **PASS** |
| **RS02-03-T4**<br>`mission_04_addendum_03_rs02_t4_terminal_runs_and_repeated_cancel_remain_stable` | 이미 종료된 `Succeeded` 비멱등 쓰기 Orphan에 대해 키 A 최초 취소·키 A 재생·키 B 재취소·키 미지정 재취소 4회 수행 → Mission/Task `Cancelled`, Orphan `Succeeded` 유지(재취소 없음), 저널 해시·체크포인트 다이제스트·Tool 호출 ID·`workspace_write_count(+1)` 완전 불변 단언 | **PASS** |

### 3.2 Addendum 02 기존 회귀 테스트 (`RS-01 ~ RS-03`)
- `mission_04_addendum_02_rs01_retry_budget_no_double_charge_and_safety_gates`: **PASS**
- `mission_04_addendum_02_rs02_cancel_propagates_to_orphan_graph_runs`: **PASS**
- `mission_04_addendum_02_rs03_requested_mission_orphan_recovery_ordering`: **PASS**

---

## 4. 전체 검증 및 정적 분석 결과

| # | Command | Exit Code | Result |
|---|---|---|---|
| 1 | `cargo fmt --all -- --check` | `0` | **PASS** |
| 2 | `cargo check --workspace --all-targets` | `0` | **PASS** (0 warnings) |
| 3 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | `0` | **PASS** (0 warnings) |
| 4 | `cargo test --workspace` | `0` | **PASS — 67 passed, 0 failed, 0 ignored** |
| 5 | `cargo build -p gantry-cli` | `0` | **PASS** |
| 6 | `cargo build -p gantry-desktop` | `0` | **PASS** |
| 7 | `npm --prefix apps/desktop/ui test` | `0` | **PASS — 5 passed, 0 failed** (`src/App.test.tsx`) |
| 8 | `npm --prefix apps/desktop/ui run build` | `0` | **PASS** (`tsc --noEmit && vite build`) |

### Crate별 `cargo test --workspace` 상세 카운트 (총 67건)
- `gantry-adapters` (unit): 5 passed
- `gantry-app` (unit): 1 passed
- `gantry-cli` (`cli_smoke`): 4 passed
- `gantry-desktop` (lib unit): 1 passed
- `gantry-domain` (unit): 10 passed
- `gantry-graph` (unit): 7 passed
- `gantry-harness` (unit): 5 passed
- `gantry-loop` (unit): 4 passed
- `gantry-storage` (`mission_02_governance`): 4 passed
- `gantry-storage` (`mission_03_runtime`): 7 passed
- `gantry-storage` (`mission_04_loop`): 13 passed (기존 6 + Addendum 02 3건 + Addendum 03 T1~T4 4건)
- `gantry-storage` (`schema_foundation`): 6 passed

---

## 5. 테스트 전용 Feature 격리 결과

- `LoopFaultPoint::AfterCancelLocksAcquiredBeforeCancel`, `LoopFaultPoint::FailOrphanGraphRunCancel`, `LoopFaultPoint::AfterGraphRunBeforeInsertTaskAttempt` 및 `cancel_mission_with_fault_hook` / `start_mission_with_fault_hook`는 모두 `#[cfg(feature = "test-fault-injection")]` 게이트로 보호된다.
- `cargo tree -p gantry-cli -e features` → `CLI_HAS_FAULT=False` (`test-fault-injection` 미노출)
- `cargo tree -p gantry-desktop -e features` → `DESKTOP_HAS_FAULT=False` (`test-fault-injection` 미노출)

---

## 6. 보호 범위, Migration SHA-256 및 파일 변경 목록

- **보호 범위 diff (`migrations/`, `docs/history/MISSION-00..03`, `docs/history/MISSION-04/{final-report.md,implementation-design.md}`, `docs/architecture`, `docs/adr`, `crates/gantry-graph/src/{compiler.rs,schema.rs}`, `crates/gantry-app/src/graph_service.rs`)**: **변경 0건(빈 출력)**
- **Migration v1~v4 SHA-256 (불변 확인)**:
  - `0001_initial_schema.sql`: `2330A0BE5F488E3BCB6C13DC9B1B4714152C9881E061ECB65B047161EE7D656A`
  - `0002_mission_02_harness_governance.sql`: `472E6B77651817B4078D06D79C3D05196C42C0E7F8D06B0F3689BFBFDD4EBFA4`
  - `0003_mission_03_graph_tool_provider.sql`: `F38D78B04B734B718756DD4217CAA01E3A16A139F5A617B359545B5461E2AB14`
  - `0004_mission_04_engineering_loop.sql`: `DCC305DB7835FB43D46A859241FC1E99CA13D7138604643884DE4C85EEA64C8B`
- **임시 DB/WAL/SHM 잔여 파일**: **0건**
- **실제 파일 변경 목록**:
  - **Modified (5개)**:
    - `crates/gantry-app/src/ports.rs`
    - `crates/gantry-app/src/loop_service.rs`
    - `crates/gantry-storage/tests/mission_04_loop.rs`
    - `docs/PROJECT_STATE.md`
    - `docs/history/mission-index.md`
  - **Added / Untracked (3개 — 보고서 1개 + 사용자 배치 명세 2개)**:
    - `docs/history/MISSION-04/residual-safety-hardening-report.md`
    - *(사용자 배치 명세)* `docs/missions/MISSION-04/residual-safety-addendum-02.md`
    - *(사용자 배치 명세)* `docs/missions/MISSION-04/residual-safety-addendum-03.md`
  - **Deleted (0개)**

---

## 7. 남은 동시성 경계 및 수동 검증 상태

- **외부 `start_graph_run(task_id=...)` 동시 생성 경계 (명시적 제한사항):**
  - 보호 대상인 `crates/gantry-app/src/graph_service.rs`의 `start_graph_run_impl`은 수정 금지 범위에 속하며 `mission:{mission_id}` 락을 획득하거나 Mission 종단 상태(`Cancelled` 포함)를 검사하지 않는다.
  - 본 Addendum 03은 Step C 직전 `list_orphan_graph_runs_for_task` 재검증 및 정렬 선획득 재시도 라운드로 미관찰 비종료 Orphan이 남은 채 `Cancelled`로 확정되는 창을 축소하고 이미 존재하는 모든 타깃 Run에 대한 `run:{run_id}` 원자적 배타 소유를 보장하지만, `graph_service.rs` 자체가 수정되기 전까지는 Step C 커밋과 완전히 동시에 외부 API로 새 `start_graph_run(task_id=...)` 행이 삽입되는 극단적 동시성까지 단일 직렬 배리어로 차단되지는 않는다(참고: 설령 사후 삽입되더라도 `list_graph_runs_for_mission` 노출과 `inspect_retry_safety` `INTERVENTION_ORPHAN_GRAPH_RUN` 진단은 유지된다).
- **수동 Desktop GUI 창 시각 검증:** 헤드리스 환경 특성상 **`NOT PERFORMED`** (자동화 Vitest 5/5, `tsc --noEmit`, Vite 빌드, `cargo build -p gantry-desktop`만 검증 완료).
- **Git 상태:** 기준 `HEAD` `28ad958` 유지, Git 쓰기 명령(`add`/`commit`/`push`/`reset`/`clean`) 미수행, `git diff --check` 공백·충돌 오류 0건.
