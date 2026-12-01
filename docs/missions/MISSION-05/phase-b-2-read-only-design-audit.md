# Mission 05 — Phase B-2 전체 READ-ONLY 설계 감사 지시서

## 0. 작업 선언 및 절대 경계

**작업 모드: STRICT READ-ONLY / DESIGN ONLY**

Mission 05 Phase B-2 전체 범위의 아키텍처, 보안, IPC 프로토콜, Daemon lifecycle, CLI/Desktop 연동, 이벤트 전달 및 Phase B-1 이월 항목을 조사한다. 목표는 구현 전 설계 폐쇄, 의존성 순서, 정확한 파일 Allowlist 제안이다.

이 작업은 설계 감사만 수행한다. `READY_FOR_IMPLEMENTATION` 또는 `READY_WITH_CONDITIONS`는 구현 승인이 아니다. 사용자의 별도 명시적 승인 전에는 구현하지 않는다.

### 허용
- 현재 저장소, 소스, 테스트, ADR, 승인서, 기존 보고서의 읽기 전용 조사
- 계약 정합성, 보안 경계, 상태 전이, 프로토콜, 위험 분석
- Slice 분할, 테스트 계획, 정확한 MODIFY/CREATE Allowlist 제안
- 감사 결과를 대화에 보고

### 절대 금지
- 파일 생성·수정·삭제·이동·이름 변경
- 테스트, 빌드, Cargo, Clippy, rustfmt 실행
- SQLite DB/schema/migration 변경 또는 DB 파일 생성
- Lock, WAL, APR, execution journal, daemon state 등 상태 아티팩트 생성·변경
- Daemon 실행, Named Pipe 생성, Mutex/File Lock 생성
- Git add/commit/push/fetch/pull/reset/restore/checkout/clean/stash 등 쓰기 또는 동기화
- 코드 패치, 구현, 테스트 fixture 또는 임시 파일 생성

최종 산출물은 감사 보고서뿐이며, 저장소 파일로 작성하지 않는다.

---

## 1. 저장소 Preflight

저장소 `C:\projects_ai\gantry`에서 다음 읽기 전용 명령만 실행한다.

```powershell
Set-Location C:\projects_ai\gantry
git rev-parse --show-toplevel
git branch --show-current
git rev-parse HEAD
git status --short --untracked-files=all
git diff --name-status
git diff --cached --name-status
git log -8 --oneline --decorate
git remote -v
```

네트워크 조회가 허용되면 아래 명령으로 원격 참조만 확인한다. Fetch/Pull은 금지한다.

```powershell
git ls-remote origin refs/heads/master
```

보고서에 Repository root, branch, HEAD, 최근 Commit, Phase B-1 구현 Commit `5f72af54111b8224ca4e6f387d5dff9e24742394` 존재 여부, Phase B-1 거버넌스 문서 Commit SHA/메시지(확인 가능한 경우), 로컬 HEAD와 원격 master 비교, Modified/Staged/Untracked 현황을 기록한다. SHA를 추정하지 않는다. 원격 조회가 실패하면 그대로 보고한다. Working Tree를 정리하거나 수정하지 않는다.

---

## 2. Phase B-2 목표와 전체 감사 영역

목표: **Daemon을 유일한 엔진 실행 주체로 유지하고 CLI/Desktop이 인증된 IPC를 통해 Daemon에 연결하여 명령, 응답, 상태 이벤트를 교환하도록 통신 및 클라이언트 경계를 설계한다.**

다음 9개 영역을 통합적으로 조사한다.

1. Daemon Boot / Readiness / Seed / Shutdown
2. Windows Named Pipe Server 및 OS Peer Identity 검증
3. Handshake / Authentication / Session Lifecycle
4. 공통 IPC Protocol: Command / Response / Error / Cancel
5. CLI Daemon Client 및 자동 시작·재연결
6. Tauri Desktop Backend/Frontend 통합
7. Event Push / Persistent Sequence / Replay / Resync
8. Storage Fence Enforcement와 IPC 접근 제어 연계
9. End-to-End / Multi-process / Security / Failure 검증

ADR-0007~0010, Phase A approval, Decision Record 및 Phase B-1 승인 문서의 원문을 직접 확인한다. 아래 요약과 승인 문구가 다르면 승인된 원문을 우선하며 차이를 보고한다.

### 2.1 Daemon Composition Root 계약
- `apps/daemon`은 얇은 Production Composition Root다.
- Daemon은 단일 엔진 실행 주체다.
- CLI/Desktop은 Daemon Client다. 직접 SQLite를 열어 엔진 상태를 변경하거나 Daemon을 우회하지 않는다.
- 승인되지 않은 `--offline-readonly` 또는 우회 실행 경로를 도입하지 않는다.
- Singleton, OS identity, heartbeat, fencing, recovery의 Fail-Closed 계약을 약화하지 않는다.

### 2.2 Windows Named Pipe 보안 계약
승인 문서 및 현재 코드에서 다음을 확인하고 구체적인 설계를 제시한다.
- 현재 사용자 SID 전용 SDDL ACL
- `PIPE_REJECT_REMOTE_CLIENTS`
- 최초 인스턴스의 `FILE_FLAG_FIRST_PIPE_INSTANCE`
- Handshake 이전 OS 수준 Client SID/PID 확인
- 연결에 결합되는 256-bit session token의 생성·전달·검증·수명·비밀성
- 타 Windows 사용자, 원격 Client, 위장 Client, 잘못된 PID/SID, ACL 거부, Pipe 이름 선점 및 경쟁에 대한 Fail-Closed

세부적으로 Pipe 이름과 profile identity/SID 결합, 보안 속성 적용 순서, Client connect 후 OS PID/SID 확인 경계, Handshake 전후 허용 메시지, PID 재사용 및 TOCTOU, framing/version/timeout/size 제한, token의 메모리·로그 보호와 만료·폐기, replay/downgrade/partial handshake/중복 연결/reconnect/daemon restart, Win32 오류 매핑을 분석한다. 실제 API·타입·windows-sys 기능은 코드와 Cargo 설정에서 확인하며 존재를 추정하지 않는다.

### 2.3 CLI/Desktop Client
- CLI와 Desktop이 동일한 인증 및 protocol contract를 사용하는 구조를 제안한다.
- Daemon 탐색, 자동 시작, duplicate-start race, 연결 timeout, retry/backoff, disconnect/reconnect 정책을 설계한다.
- 기존 15분 idle TTL 및 active work 보호와 IPC 연결 수명이 충돌하지 않는지 분석한다.
- Client disconnect를 active work 취소 또는 Daemon 강제 종료로 해석하지 않는다.
- Client count, session liveness, 최근 사용자 활동, active task/run 상태를 구분한다.
- CLI/Desktop의 direct SQLite 접근, 중복 Engine 생성, daemon bypass를 전수 조사한다.
- Tauri invoke/event 및 React/TypeScript 경계에서 인증 정보 노출, 책임 중복, 오류 변환, 취소·종료 의미를 구체화한다.

### 2.4 IPC Protocol Contract
아래 항목을 구현 설계가 가능한 수준으로 제안한다.
- protocol version, request/message ID, correlation ID
- handshake / command / response / event / cancel / control message kind
- payload schema와 serialization
- unknown version/field 처리
- maximum frame/message size와 메모리 상한
- timeout, cancellation, duplicate request, idempotency
- backpressure, slow/non-reading Client 격리
- 오류 코드 namespace와 내부 진단/사용자 메시지 분리
- 인증 전 허용 메시지 최소화
- token 및 민감 payload의 로그/telemetry 노출 방지

serde/JSON 등 serialization 현황을 실제 Cargo 설정에서 확인한다. 새 외부 dependency는 필요성, 대안, 공급망 및 빌드 영향의 근거와 함께 제안만 한다.

### 2.5 Event Push / Replay / Resync
승인된 persistent `event_seq`와 bounded push hub capacity 256의 실제 구현을 확인한다.
- sequence 생성/저장의 원자성 및 재시작 후 연속성
- Client 마지막 `event_seq` 기반 reconnect/replay
- 256개 buffer overflow 및 event gap 감지
- 이벤트 제거 이후 snapshot/resync
- 중복·역순·유실 이벤트 처리
- 느리거나 연결이 끊긴 Client 격리
- 구독 취소, Client/Daemon 종료 및 drain 중 전달 정책
- persistent event와 in-memory push hub 책임 분리
- Client 상태 갱신 idempotency 및 stale view 방지

기존 event table/repository/bus/sequence/push hub 수준을 확인하고 중복 구현하지 않는다. DB schema 변경이 필요하면 migration, 호환성, 원자성, rollback, recovery 위험을 보고한다.

---

## 3. Phase B-1 이월 항목 재감사

아래 항목은 이전 감사 보고서만 근거로 삼지 말고 현재 HEAD의 코드와 테스트를 직접 읽는다.

### NB-01 — Built-in Catalog Seed Boot 순서
이전 지적: `apps/daemon/src/main.rs`에서 `seed_builtin_catalog`가 `boot()` 이후 호출되고 실패 시 `shutdown_for_tests()` 사용. Pipe가 Client 연결을 받기 전에 Seed가 끝나야 한다.

조사 항목:
- main boot 순서, `OwnedDaemonSession` 생성 및 ready 전이
- Pipe bind/listen/accept 시점과 Seed 성공 시점 관계
- Seed 원자성, 멱등성, 부분 실패 및 재시도
- 실패 시 Production canonical cleanup (release, heartbeat stop, transport teardown)
- `shutdown_for_tests()` Production 경로 잔존 여부 전수 검색
- readiness marker 및 Client Ready 통보 순서

### NB-02 — Console Shutdown Flag
이전 지적: `early_flag`와 `CONSOLE_SHUTDOWN_REQUESTED` 분리.

조사 항목:
- 두 플래그의 선언·writer·reader·memory ordering·초기화 경로
- `SetConsoleCtrlHandler` callback과 Daemon lifecycle 상태의 정합성
- Handler의 blocking/async/locking 여부
- Ctrl+C, Ctrl+Break, console close, Drain, timeout 경합
- 단일 상태 계약과 필요한 최소 memory ordering

### NB-03 — Drain Timeout / external_stop_flag
이전 지적: Drain timeout 경로에서 `external_stop_flag` 미초기화.

조사 항목:
- flag 소유자, 설정/해제 지점, 모든 return/error/timeout 경로
- timeout 후 재시도/중단/Stop 요청 의미
- stop request 지속·취소 semantics와 ADR 정합성
- 단순 reset으로 동시 요청을 유실할 위험
- generation/token/state machine 대안
- 결정적 동시성 테스트 계획

### OBS-01 — Singleton Fence None 정책
이전 지적: `sqlite.rs`에서 `singleton_fence == None`이 Singleton 미존재/Released를 허용. 일반 IPC Client 작업에서는 정책 강화가 필요할 수 있음.

조사 항목:
- `begin_fenced_immediate_tx`, `attach_fence`, Singleton row 및 모든 caller
- Fence None을 허용할 작업과 금지할 작업 분리
- Boot/migration/recovery/cleanup/test의 합법적 no-fence 상태
- 일반 Client command/engine mutation의 Active/Owned Fence 부재 시 Fail-Closed
- system recovery/seed capability와 일반 Client 권한 분리
- Generic Storage API 우회 가능성 전수 검색
- IPC auth, Process Singleton, Storage fencing이 독립 보안 계층임을 설명

### OBS-02 — Fenced Transaction Clock
이전 지적: `begin_fenced_immediate_tx`가 system `UtcTimestamp::now()` 사용.

조사 항목:
- expiry 판단과 ClockPort/clock contract 정합성
- clock skew, 시스템 시각 변경, deterministic time, expiry boundary
- ClockPort 주입, timestamp 전달, storage 내부 clock 대안 비교
- Phase B-2 필수 해결인지 후속 이관이 안전한지 근거 제시

### OBS-03 — Governance Record Integrity
조사 항목:
- Phase B-1 승인/설계/구현/최종 감사 문서가 실제 Git history에 포함됐는지 확인
- 문서 위치, 참조, 승인·결과 간 일관성
- 누락된 공식 기록은 목록만 보고하고 생성·수정하지 않는다.
- Phase B-2에도 설계 승인, 구현 승인, 구현 보고, 독립 감사, Commit/Push 기록을 유지하는 절차 제안

---

## 4. 코드베이스 조사 경로

아래는 조사 출발점이며 실제 존재 여부를 확인한다.

### Daemon / Lifecycle / OS Adapter
- `apps/daemon/**`
- `crates/gantry-app/src/daemon/**`
- `crates/gantry-app/src/commands.rs`
- `crates/gantry-app/src/ports.rs`
- `crates/gantry-adapters/src/daemon_identity.rs`
- `crates/gantry-adapters/src/os_singleton.rs`
- 관련 recovery/lifecycle/shutdown/multiprocess tests

### CLI / Desktop
- `apps/cli/**`, `apps/desktop/**`
- 실제 workspace member인 `gantry-cli`, `gantry-desktop` crate
- Tauri invoke/event bridge 및 frontend client
- workspace와 관련 crate `Cargo.toml`, `Cargo.lock`

### Storage / Event / Execution
- `crates/gantry-storage/src/**`
- `crates/gantry-app/src/**`
- SQLite schema/migrations
- event repository, sequence, idempotency, mission/task/run command path

### ADR / Governance
- `docs/adr/**`
- `docs/missions/MISSION-05/**`
- Phase A approval, ADR-0007~0010, Phase B-1 승인/설계/구현/감사 기록
- Daemon/IPC 경계를 정하는 AGENTS/architecture 문서

과거 보고서의 line number는 탐색 힌트다. 현재 HEAD의 소스와 정확한 줄 번호를 재확인한다.

---

## 5. 반드시 제출할 설계 감사 결과

### A. 최종 판정
다음 중 하나:
- `READY_FOR_IMPLEMENTATION`
- `READY_WITH_CONDITIONS`
- `BLOCKED`

판정과 구현 승인은 별개임을 분명히 한다.

### B. ADR / Contract Traceability Matrix
표 열:
- ADR/Contract
- 승인된 요구사항
- 현재 구현 증거(파일:라인)
- Phase B-2 변경 필요
- Gap/위험
- 판정

### C. Current Architecture / Gap Analysis
- Daemon startup/lifecycle
- Singleton acquisition/heartbeat/fencing/recovery
- Named Pipe adapter 존재 여부와 trust boundary
- CLI/Desktop의 Engine/SQLite 연결 경로
- Event persistence/push/replay/resync 상태
- production bypass 경로

### D. Threat Model
최소 위협:
- 다른 Windows 사용자 및 Remote Client
- Pipe 이름 선점, duplicate daemon
- PID reuse, SID/PID TOCTOU
- Handshake replay/downgrade
- Token theft/leak/reuse
- malformed/oversized frame, resource exhaustion
- slow Client, push buffer overflow
- event_seq gap/replay/duplicate/out-of-order
- daemon crash/restart, Client reconnect
- IPC auth 이후 stale/lost Singleton Fence
- IPC bypass/direct Storage 접근

각 위협에 공격 전제, 현재 방어, 부족한 점, Fail-Closed 응답, 검증 테스트를 기록한다.

### E. Protocol Specification
- message envelope/versioning
- handshake state machine
- authenticated session lifecycle
- request/response/cancel/idempotency
- event subscribe/replay/resync
- error taxonomy
- size/time/resource limits
- reconnect 및 compatibility

Sequence diagram 또는 Mermaid 사용 가능. 구현 금지.

### F. State Machines
최소 다음 6개:
1. Daemon boot → seed → pipe bind/listen → ready → drain → cleanup
2. Named Pipe server instance lifecycle
3. Client connect → OS identity verification → handshake → authenticated session → disconnect/reconnect
4. Ctrl+C/stop request → drain → timeout/retry/cancel → cleanup
5. Event sequence → replay → overflow/gap → resync
6. Singleton Fence valid/expired/lost/absent와 일반 command 허용 여부

### G. NB/OBS Resolution Matrix
NB-01~03, OBS-01~03 각각에 대해 현재 사실/코드 위치, 위험도, Phase B-2 필수 여부, 설계 해결책, 테스트 요구, 이관 근거/선행 조건을 제시한다.

### H. Implementation Slices / Exact Allowlist
실제 의존성에 근거해 작은 순서로 분리한다. 예시:
- B-2.1 Boot readiness / seed / shutdown hardening
- B-2.2 Secure Named Pipe server / OS peer identity
- B-2.3 Handshake / authentication / session protocol
- B-2.4 CLI and Desktop daemon clients
- B-2.5 Event push / persistence / replay / resync
- B-2.6 Storage fence enforcement / E2E integration

각 Slice별로 다음을 제출한다.
- 목적, 성공 조건, 선행 Slice
- MODIFY 정확한 경로
- CREATE 정확한 경로
- 보호/금지 경로
- DB migration 필요 여부
- 새 dependency 필요 여부 및 근거
- unit/integration/multiprocess/security tests
- 별도 사용자 승인 경계

**전체 Phase B-2 Allowlist와 최초 구현 Slice Allowlist를 구분한다.** 현재 존재를 확인하지 못한 경로는 추측하지 말고 `VERIFY_REQUIRED`로 표시한다. 코드·테스트·문서·migration 경로를 모두 고려한다.

### I. Test Matrix
각 테스트의 setup/action/expected result를 정의하되 실행하지 않는다.
- OS ACL/SID/PID trust boundary
- same-user allow, other-user deny, remote reject
- first-instance collision, duplicate daemon
- malformed/version mismatch/timeout/replay/token invalid handshake
- connect/disconnect/reconnect, daemon crash/restart
- CLI/Desktop simultaneous connection
- cancellation/timeout/idempotency
- event sequence persistence, capacity 256 overflow, gap/resync
- Seed failure 시 Pipe 미노출 및 canonical cleanup
- Ctrl+C/Drain timeout/retry race
- Fence missing/stale/lost 시 일반 Client command 거부
- production client의 direct SQLite/daemon bypass 부재
- slow client/resource limit/backpressure

### J. Risks / Open Decisions
- Blocker / Non-Blocking / Deferred 분리
- 보안, 상태 일관성, lifecycle에 영향 주는 미결정은 Blocker
- 관리자 권한/교차 Windows 사용자 테스트 제약은 NOT RUN 후보와 대체 검증 분리
- ADR 변경 필요 시 변경 제안만 하고 문서를 수정하지 않는다.
- Phase B-3 Graph Lock Alignment(`start_graph_run(task_id=...)`, `resume_graph_run`, `cancel_graph_run`/`deny_approval`)를 B-2에 임의로 합치지 않는다.

---

## 6. 증거 및 분석 품질 규칙

- 핵심 주장은 현재 소스 파일과 정확한 line range로 뒷받침한다.
- 테스트 존재와 테스트가 실제 입증하는 범위를 구분한다.
- 실행하지 않은 검증을 PASS로 표현하지 않는다.
- 과거 보고서는 현재 코드의 증거가 아니다.
- 존재를 확인하지 않은 타입/API/파일을 실제처럼 쓰지 않는다.
- Rust visibility와 현재 caller 수, compiler-enforced restriction을 구분한다.
- safe public trait + Production Composition Root + OS adapter의 TCB를 설명한다.
- IPC 인증, Process Singleton, Storage Fencing을 서로 다른 방어 계층으로 분석한다.
- CLI/Desktop 자동 시작과 reconnect의 race 및 duplicate-start 방지를 구체화한다.
- 기존 ADR 계약과 변경 제안을 명확히 분리한다.

---

## 7. 최종 보고서 순서 및 종료 조건

최종 보고서는 아래 순서로 제출한다.
1. 작업 개요 / Branch / HEAD / READ-ONLY 조건
2. Working Tree / Staged / Untracked 현황
3. ADR 및 계약 추적성 표
4. 현재 아키텍처 및 Gap 분석
5. Named Pipe 보안 Threat Model
6. Protocol / Handshake / Session / Event 설계
7. Boot / Shutdown / Client / Event / Fence 상태 전이
8. NB-01~03 및 OBS-01~03 처리 매트릭스
9. Phase B-2 Slice 순서 및 정확한 Allowlist
10. 테스트 매트릭스
11. 잔여 위험 / 미결정 사항
12. 최종 판정 및 첫 구현 Slice 진입 조건
13. READ-ONLY 종료 조건 확인

종료 조건:
- 파일 변경 0건
- 테스트/빌드/Cargo/Clippy/rustfmt 실행 0건
- DB/Lock/WAL/APR/실행 아티팩트 변경 0건
- Git write / Fetch / Pull 0건
- Daemon / Named Pipe 실행 0건

보고서 마지막에 아래 문구를 그대로 포함한다.

> 본 보고서의 READY_FOR_IMPLEMENTATION 또는 READY_WITH_CONDITIONS 판정은 설계 감사 결과일 뿐 구현 승인이 아니다. 구현은 사용자의 별도 명시적 승인 이후에만 수행할 수 있다.

**이 지시를 수행할 때는 설계 감사만 진행한다. 구현이나 파일 생성을 절대 시작하지 않는다.**
