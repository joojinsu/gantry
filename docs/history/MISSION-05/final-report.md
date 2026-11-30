# Mission 05 — Phase A Final Architecture & ADR Design Report

- Mission ID: `MISSION-05`
- Phase: `A — ARCHITECTURE & ADR / DESIGN ONLY`
- Report Date: `2026-11-26`
- Approval Basis: [phase-a-approval.md](../../missions/MISSION-05/phase-a-approval.md) (`2026-11-26`)
- Repository: `C:\projects_ai\gantry`
- Baseline Commit: `bab4e5fd00ebc5a30e1044fd09f41f01e5b0783d` (`master` == `origin/master`)

---

## 1. Overall Result

**`PHASE A APPROVED — READY FOR PHASE A DOCUMENTATION COMMIT REVIEW (PHASE B IMPLEMENTATION NOT AUTHORIZED)`**

> **구현 경계 및 미수행 명시 (`Implementation Not Performed`):**
> 본 작업은 `docs/missions/MISSION-05/phase-a-approval.md`에 따라 Mission 05 Phase A 설계 문서와 `ADR-0007`~`ADR-0010`에 사용자 승인 결정(`OQ-M05-01`~`05` 및 §3 보안/프로토콜 제약)을 반영하고 `Status: ACCEPTED`로 확정한 **문서 전용(DOCUMENTATION ONLY)** 작업이다. Phase B 구현(데몬 실행 파일, IPC 서버/클라이언트, `StoragePort` 하트비트, Rust/TypeScript/Cargo/SQLite/Migration 변경), 테스트 실행, Git 쓰기 작업(`add`/`commit`/`push`/`reset`/`clean`)은 **일체 수행하지 않았다**. Phase B 착수는 별도의 구현 명세, 범위 승인, 단계별 실행 승인을 필요로 한다.

---

## 2. Baseline

- **기준 커밋 (`HEAD`)**: `bab4e5fd00ebc5a30e1044fd09f41f01e5b0783d` (`fix(mission-04): harden residual retry and graph cancellation safety`)
- **원격 동기화**: `master` == `origin/master`
- **기존 규범 보존**: `docs/decisions/ADR-0001`~`ADR-0006`, `docs/architecture/*`, `docs/history/MISSION-00`~`04`, `docs/missions/MISSION-05/mission.md`, `docs/missions/MISSION-05/phase-a-approval.md` 모두 바이트 단위 무변경 보존.

---

## 3. Artifacts (생성·수정·보존 문서 목록)

| 경로 | 유형 | 요약 |
|---|---|---|
| `docs/missions/MISSION-05/mission.md` | 보존 (사전 존재) | Mission 05 Phase A 설계 명세 원문 |
| `docs/missions/MISSION-05/phase-a-approval.md` | 보존 (승인 기록) | 사용자 Phase A 의사결정 승인(`OQ-M05-01`~`05`, §2 조건부 `ACCEPTED`, §3 보안/프로토콜/락 제약, §6 Phase B 비승인 경계) |
| `docs/history/MISSION-05/architecture-design.md` | 갱신 (승인 동기화) | `apps/daemon` (`gantry-daemon`), Refuse + 30s Drain(만료/불확실 시 종료 중단, `--force-stop` 제외), 15m Idle TTL, `--offline-readonly` 제외, `RS02-AUDIT-01` 3건 Phase B-3, Pre-Handshake OS SID/PID 검증 및 토큰/이벤트/갱신 제약 반영 |
| `docs/history/MISSION-05/decision-record.md` | 갱신 (승인 동기화) | `DEC-0007`~`DEC-0010` **`ACCEPTED`**, `OQ-M05-01`~`05` **`RESOLVED / APPROVED`**, 기각 대안 및 수용 트레이드오프 동기화 |
| `docs/history/MISSION-05/final-report.md` | 갱신 (최종 보고서) | Phase A 승인 반영 완료 보고서 (`mission.md` §§8–9 및 `phase-a-approval.md` §5 검증 게이트) |
| `docs/decisions/ADR-0007-local-engine-process-and-singleton-ownership.md` | **`ACCEPTED`** | 별도 얇은 `apps/daemon`(`gantry-daemon`), CLI 관리 인터페이스(`start\|status\|stop`), 비즈니스 크레이트 미추가, OS Mutex + `LockFileEx` + `system:engine:singleton` 이중 소유 (`OQ-M05-01` 반영) |
| `docs/decisions/ADR-0008-ipc-transport-security-and-protocol-envelope.md` | **`ACCEPTED`** | Windows Named Pipe + SDDL User-SID DACL + `PIPE_REJECT_REMOTE_CLIENTS` + `FILE_FLAG_FIRST_PIPE_INSTANCE` + Pre-Handshake OS SID/PID 검증 + 비밀 수준 256-bit `session_token` + Bounded JSON (`phase-a-approval.md` §3 반영) |
| `docs/decisions/ADR-0009-sqlite-runtime-ownership-and-client-boundary.md` | **`ACCEPTED`** | `gantry-daemon` 단독 SQLite 소유, Phase B `--offline-readonly` 제외(`OQ-M05-04`), 4단 총순서 락 계층, 기존 펜싱 비약화 + Fail-Closed `renew_execution_lock`, `RS02-AUDIT-01` 3건 Phase B-3 포함(`OQ-M05-05`) |
| `docs/decisions/ADR-0010-daemon-lifecycle-recovery-shutdown-and-event-reconnect.md` | **`ACCEPTED`** | 6상태 수명주기, Refuse 기본 + 30s Safe Drain(만료/불확실 시 중단, `--force-stop` Phase B 제외, `OQ-M05-02`), 15m Auto-Spawn Idle TTL(문서화 설정 계약만, `OQ-M05-03`), 9단계 Fail-Closed 복구, 영속 `event_seq` 권위 이력 + Bounded Push Hub(오버플로우/갭 시 재동기화) |
| `docs/PROJECT_STATE.md` | 수정 | Mission 05 Phase A `APPROVED`, `ADR-0007`~`ADR-0010` `ACCEPTED`, Phase B 미승인/미착수 반영 |
| `docs/history/mission-index.md` | 수정 (행 갱신) | 기존 Mission 00~04 행 무수정 보존, `MISSION-05 (Phase A: Design)` 행을 `APPROVED (PHASE A)`로 동기화 |

---

## 4. ADR Table (`ADR-0007` ~ `ADR-0010`)

| ADR | 제목 | 확정 결정 (Approved Decision) | Status | 핵심 트레이드오프 |
|---|---|---|---|---|
| [ADR-0007](../../decisions/ADR-0007-local-engine-process-and-singleton-ownership.md) | Local Engine Process Model and Singleton Ownership | `(user_sid, canonical_db_path)` `profile_hash` 기준 Per-User Daemon + 별도 얇은 `apps/daemon`(`gantry-daemon`), CLI는 관리 전용, OS Mutex+`LockFileEx`+`system:engine:singleton` | **`ACCEPTED`** | Workspace에 `apps/daemon` 바이너리 추가 및 CLI/Desktop 배포 시 `gantry-daemon.exe` 버전 동기화 필요(비즈니스 로직 크레이트 증식 0건) |
| [ADR-0008](../../decisions/ADR-0008-ipc-transport-security-and-protocol-envelope.md) | Local IPC Transport, Security Boundary, and Protocol Envelope | Windows Named Pipe + SDDL User-SID DACL + `PIPE_REJECT_REMOTE_CLIENTS` + `FILE_FLAG_FIRST_PIPE_INSTANCE` + Pre-Handshake OS SID/PID 검증 + 비밀 수준 256-bit Token + Bounded JSON(`4 MiB`) | **`ACCEPTED`** | Windows Win32 Pipe/SDDL/OS 신원 검증 코드 캡슐화(`gantry-adapters::ipc`) 및 4 MiB 초과 응답의 페이징 강제 필요 |
| [ADR-0009](../../decisions/ADR-0009-sqlite-runtime-ownership-and-client-boundary.md) | SQLite Runtime Ownership, Client Access Boundary, and Lock Hierarchy | `gantry-daemon` 단독 SQLite 소유, Phase B `--offline-readonly` 제외, `singleton -> project:harness -> mission -> run ascending`, 비약화 Fail-Closed `renew_execution_lock`, `RS02-AUDIT-01` 3건 Phase B-3 포함 | **`ACCEPTED`** | 데몬 기동 불가 시 CLI 내장 오프라인 직접 조회 불가; Phase B-3에서 `graph_service.rs`/`service.rs` 3개 락 경계 정밀 정렬 필요 |
| [ADR-0010](../../decisions/ADR-0010-daemon-lifecycle-recovery-shutdown-and-event-reconnect.md) | Daemon Lifecycle, Crash Recovery, Graceful Shutdown, and Event Reconnect | 6상태 수명주기, 기본 `stop` 거부 + `--drain --timeout 30s`(불확실 시 종료 중단, `--force-stop` 제외), 15m Auto-Spawn Idle TTL(문서화 설정 계약만), 9단계 복구, 영속 `event_seq` + Bounded Push Hub(오버플로우/갭 시 재동기화) | **`ACCEPTED`** | 30s 내 안전 정지 불가 시 종료 거부/유지되므로 명시적 일시정지/취소 필요; 클라이언트에 재동기화 상태기계 구현 필요 |

---

## 5. Architecture Summary

1. **Process Model (`ADR-0007`, `OQ-M05-01`)**: `(user_sid, canonical_db_path)` 해시(`profile_hash`)당 1개의 최소 권한 백그라운드 데몬이 **별도 얇은 `apps/daemon` 패키지(`gantry-daemon`)** 로 실행된다. 신규 비즈니스 로직 크레이트 없이 기존 코어를 조합하며, CLI는 관리/클라이언트(`start|status|stop`)만 담당한다.
2. **IPC & Security (`ADR-0008`, `§3`)**: `\\.\pipe\gantry-engine-{profile_hash}` Named Pipe에 SDDL 사용자 SID DACL, 원격 거부, `FILE_FLAG_FIRST_PIPE_INSTANCE`, **Pre-Handshake 연결 클라이언트 OS SID/PID 검증**, **비밀 물질로 보호되는 256-bit `session_token`**, `4 MiB`/`64 KiB` Bounded JSON을 적용한다.
3. **SQLite Ownership & Locks (`ADR-0009`, `OQ-M05-04`, `OQ-M05-05`)**: `gantry-daemon`만 SQLite를 열며 CLI/Desktop은 정상·복구 모두 데몬 우회 직접 접근을 금지한다(`--offline-readonly` 제외). 전역 4단 락 순서(`system:engine:singleton -> project:harness -> mission -> run ascending`)와 `RS02-AUDIT-01` 3건을 Phase B-3에 포함하고, `renew_execution_lock`은 기존 펜싱/소유자 계약을 약화하지 않으며 실패 시 Fail-Closed 처리한다.
4. **Lifecycle, Recovery & Events (`ADR-0010`, `OQ-M05-02`, `OQ-M05-03`)**: 기본 `stop` 거부 + `--drain --timeout 30s`(만료·불확실 시 강제 종료 없이 종료 중단, `--force-stop` Phase B 제외), 15분 Auto-Spawn Idle TTL(문서화 설정 계약만), 9단계 Fail-Closed 부트 복구, 영속 `event_seq` 권위 원본 + Bounded Push Hub(오버플로우/갭 시 재동기화)를 적용한다.

---

## 6. Migration Plan (In-Process → `apps/daemon` + IPC without Split-Brain)

Split-Brain 과도기(이중 권위 프록시) 없이 Phase B 승인 시 다음 순서로 전환한다.

1. **Phase B-1**: `gantry-app::ipc` 계약 및 `StoragePort::renew_execution_lock` 비약화 갱신 구현.
2. **Phase B-2**: 얇은 `apps/daemon`(`gantry-daemon.exe`), Windows Named Pipe(SDDL, `FIRST_PIPE_INSTANCE`, Pre-Handshake OS SID/PID 검증), 256-bit 비밀 Token, `gantry engine start|status|stop`(Refuse + 30s Drain Abort, `--force-stop` 제외), 15m Idle TTL, 9단계 복구, Hybrid Event Hub 구현.
3. **Phase B-3**: `OQ-M05-05` 3건(`start_graph_run(task_id=...)`, `resume_graph_run`, `cancel_graph_run`/`deny_approval` 락 정렬, 기존 `RS02-AUDIT-01` 회귀 보존) 반영 + `apps/cli` 및 `apps/desktop/src-tauri`에서 직접 SQLite 오픈 제거(`--offline-readonly` 미포함) 및 `LocalIpcClient` 전환.
4. **Phase B-4**: E2E, 배압/시퀀스 갭 재동기화, 30s Drain Abort, 15m Idle TTL, 다중 프로필 병렬 데몬 회귀 검증.

---

## 7. Risk Register

| 구분 | 항목 | 내용 및 완화 계획 |
|---|---|---|
| **Resolved in Phase A Approval** | `OQ-M05-01`~`05` 정책 파라미터 | 사용자 승인으로 5건 모두 확정(`apps/daemon`, Refuse+30s Drain Abort/`--force-stop` 제외, 15m Idle TTL, `--offline-readonly` 제외, `RS02-AUDIT-01` 3건 Phase B-3 포함) |
| **Must-Fix in Phase B (Approval Gated)** | `RS02-AUDIT-01` 3건 락 정렬 & 비약화 `renew_execution_lock` | Phase B 명세 및 범위 승인 후 `ADR-0009` §§3–4 계약대로 구현 |
| **Accepted Limitation** | 30s Drain 내 비정지 작업 중 종료 중단 / 강제 Kill 시 인메모리 작업 소멸 | 강제 종료 대신 데몬 생존 유지; OS Kill 후에는 영속 Journal/Checkpoint/Lease 기반 9단계 Fail-Closed 복구로 분류 |
| **Accepted Limitation** | 4 MiB 단건 IPC 프레임 상한 | 초대형 Diff/로그 응답은 향후 페이지네이션/청킹으로 분리 |
| **Deferred Beyond Phase B** | `--force-stop`, 독립 오프라인 DB 진단 도구, Live LLM Providers / OS Keychain (Mission 06), POSIX UDS, `event_stream` TTL 프루닝 | 각각 별도의 안전 설계 / ADR 및 명시적 승인 필요 |

---

## 8. Scope Audit & Validation Checklist (`mission.md` §8 & `phase-a-approval.md` §5)

| # | 점검 항목 | 상태 | 증빙 근거 |
|---|---|---|---|
| 1 | 선택된 프로세스 모델이 명확하고 정규 런타임 ID로 범위 지정되는가? | **PASS** | `ADR-0007` (`profile_hash`, 얇은 `apps/daemon` / `gantry-daemon`) |
| 2 | 크래시 및 동시 기동 포함 정확히 하나의 런타임 권위가 강제되는가? | **PASS** | `ADR-0007` §3, `ADR-0010` §1 |
| 3 | Named Pipes vs loopback TCP가 Windows 보안·배포 근거로 비교되었는가? | **PASS** | `ADR-0008` Option A vs B vs C & 비교표 |
| 4 | IPC 프로토콜이 버전화, 크기 제한, 오형식/과대 메시지 방어가 되는가? | **PASS** | `ADR-0008` §§3–4 (`64 KiB` / `4 MiB` / `ProtocolVersion`) |
| 5 | 전환 후 SQLite 소유권이 데몬에 독점되며 `--offline-readonly`가 배제되었는가? | **PASS** | `ADR-0009` §1 (`OQ-M05-04` 반영, Phase B 직접 DB 접근 0건) |
| 6 | CLI와 Tauri 마이그레이션 단계가 구체적이고 중복이 없는가? | **PASS** | `architecture-design.md` §9 & 본 보고서 §6 |
| 7 | 락 계층이 전역 정렬되고 `OQ-M05-05` 3건과 호환되는가? | **PASS** | `ADR-0009` §§2, 4 (`singleton -> project:harness -> mission -> run ascending`) |
| 8 | 클라이언트 해제, 데몬 크래시, 로그아웃, 재부팅, 30s Drain/Abort, 15m Idle이 구분되는가? | **PASS** | `ADR-0010` §2 & `architecture-design.md` §8 |
| 9 | 기동 복구가 불확실한 Tool 부작용에 대해 Fail-Closed를 유지하는가? | **PASS** | `ADR-0010` §§3–4 (`NeedsIntervention`, 자동 재시도 금지) |
| 10 | 영속 `event_seq` 권위 원본, 시퀀스 갭/오버플로우 재동기화, 중복 제거가 정의되었는가? | **PASS** | `ADR-0010` §5 (`phase-a-approval.md` §3 반영) |
| 11 | 엔드포인트 ACL, Pre-Handshake OS SID/PID 검증, 256-bit 비밀 토큰 보호가 명세되었는가? | **PASS** | `ADR-0008` §§2, 5 & `architecture-design.md` §7 |
| 12 | `ADR-0007`~`0010`이 승인 조건을 모순 없이 반영하고 `ACCEPTED`로 전환되었으며 `ADR-0001`~`0006`은 무변경인가? | **PASS** | `ADR-0007`~`0010` 모두 `Status: ACCEPTED`, `ADR-0001`~`0006` Diff 0건 |
| 13 | 미해결 리스크와 Phase B 이후 이연 항목이 가시화되었는가? | **PASS** | `decision-record.md` §§3–4 (`OQ-M05-01`~`05` 종결), 본 보고서 §7 |
| 14 | 코드·Cargo·TS·SQL·Migration 변경과 테스트 실행 및 Git 쓰기 작업이 전혀 없는가? | **PASS** | 보호 범위 Diff 0건, 문서 전용 작업 |

---

## 9. Validation Summary

모든 Phase A 문서 동기화 완료 후 읽기 전용 검증을 수행하여 다음을 확인한다 (`Step 4` 감사 결과):
- `ADR-0007`~`ADR-0010`: 모두 `Status: ACCEPTED` (모순 없음; `Status: PROPOSED` 잔존 0건).
- `ADR-0001`~`ADR-0006`, `docs/architecture/*`, `docs/history/MISSION-00`~`04`, `docs/missions/MISSION-05/*`: 바이트 단위 무변경.
- `OQ-M05-01`~`05` 전 문서 정합성: `apps/daemon`(`gantry-daemon`), Refuse + `--drain --timeout 30s`(만료/불확실 시 종료 중단, `--force-stop` 제외), 15m Idle TTL(문서화 설정 계약만), `--offline-readonly` 제외, `RS02-AUDIT-01` 3건 Phase B-3 포함 일치.
- 상대 링크, Mermaid 구문, `git diff --check`, 보호 범위 Diff 공백 검증 통과.

---

## 10. Approval & Next Gate Status

- **Phase A 승인 반영 완료:** [phase-a-approval.md](../../missions/MISSION-05/phase-a-approval.md)의 모든 결정(`OQ-M05-01`~`05`, §3 보안/프로토콜 제약, `ADR-0007`~`ADR-0010` `ACCEPTED`)이 동기화되었다.
- **다음 게이트:**
  1. 사용자가 동기화된 Phase A 문서 변경분(`docs/decisions/ADR-0007`~`0010`, `docs/history/MISSION-05/*`, `docs/PROJECT_STATE.md`, `docs/history/mission-index.md`, `docs/missions/MISSION-05/phase-a-approval.md`)을 검토한다.
  2. Phase A 문서 커밋 여부를 결정한다(본 보고서 작성 시점에는 Git 쓰기 미수행).
  3. **Mission 05 Phase B 구현은 본 승인에 포함되지 않으며**, 별도의 구현 명세·범위 승인·Gate-by-Gate 실행 승인 이후에만 착수한다.
