# Mission 05 — Architecture Decision Record Summary

- Mission ID: `MISSION-05` (`Phase A — ARCHITECTURE & ADR / DESIGN ONLY`)
- Baseline Commit: `bab4e5fd00ebc5a30e1044fd09f41f01e5b0783d`
- Date: `2026-11-26`
- Approval Record: [phase-a-approval.md](../../missions/MISSION-05/phase-a-approval.md) (`2026-11-26`)
- Overall Decision Status: **`APPROVED (PHASE A)` — `ADR-0007`~`ADR-0010` `ACCEPTED` (단, Phase B 구현은 별도 명세/승인 전까지 미착수)**

---

## 1. Approved Decisions (`DEC-0007` ~ `DEC-0010`)

| Decision ID | Topic | Approved Decision | Status | ADR Link |
|---|---|---|---|---|
| **DEC-0007** | 로컬 엔진 프로세스 모델 & 싱글톤 소유권 (`OQ-M05-01`) | **정규화된 `(user_sid, canonical_db_path)` 기준 Per-User Background Daemon + 별도 얇은 `apps/daemon` 바이너리(`gantry-daemon`)**, CLI는 관리/클라이언트 전용(`gantry engine start\|status\|stop`), OS Named Mutex + `LockFileEx` + SQLite `system:engine:singleton`(`REV-05`) 이중 배제, 신규 비즈니스 크레이트 미추가 | **ACCEPTED (2026-11-26)** | [ADR-0007](../../decisions/ADR-0007-local-engine-process-and-singleton-ownership.md) |
| **DEC-0008** | 로컬 IPC 전송 계층, 보안 경계 & 프로토콜 (`§3`) | `IpcTransport` + **Windows Named Pipe (`\\.\pipe\gantry-engine-{profile_hash}`)** + SDDL User-SID DACL + `PIPE_REJECT_REMOTE_CLIENTS` + `FILE_FLAG_FIRST_PIPE_INSTANCE` + **Pre-Handshake OS 클라이언트 SID/PID 검증** + **비밀 수준 256-bit `session_token`**(로그/진단/오류 노출 금지) + 4B LE Bounded JSON (`4 MiB` / `64 KiB`) + `PlatformApi` 1:1 매핑 | **ACCEPTED (2026-11-26)** | [ADR-0008](../../decisions/ADR-0008-ipc-transport-security-and-protocol-envelope.md) |
| **DEC-0009** | SQLite 런타임 소유권, 클라이언트 경계 & 락 순서 (`OQ-M05-04`, `OQ-M05-05`, `§3`) | **`gantry-daemon` 단독 SQLite 소유**, CLI·Desktop 정상 운영/복구 직접 DB 접근 금지(**Phase B `--offline-readonly` 제외**), 전역 4단 락 순서(`singleton -> project:harness -> mission -> run ascending`), 기존 펜싱 비약화 + 실패 시 Fail-Closed `renew_execution_lock`, **`RS02-AUDIT-01` 3건 Phase B-3 전체 포함** | **ACCEPTED (2026-11-26)** | [ADR-0009](../../decisions/ADR-0009-sqlite-runtime-ownership-and-client-boundary.md) |
| **DEC-0010** | 데몬 수명주기, 복구, 정상 종료 & 이벤트 재연결 (`OQ-M05-02`, `OQ-M05-03`, `§3`) | 6상태 수명주기, Single-Flight `gantry-daemon` 자동 기동, 활성 작업 중 기본 `stop` 거부 + **`--drain --timeout 30s` (만료/불확실 시 종료 중단·데몬 유지, `--force-stop` Phase B 제외)** + **15분 Auto-Spawn Idle TTL**(문서화 설정 계약만 허용, 영속 `WaitingApproval`/`Paused` 유지 허용) + 9단계 Fail-Closed 복구 + 영속 `event_seq` 권위 원본 & Bounded Push Hub(오버플로우/시퀀스 갭 시 스냅샷 재동기화) | **ACCEPTED (2026-11-26)** | [ADR-0010](../../decisions/ADR-0010-daemon-lifecycle-recovery-shutdown-and-event-reconnect.md) |

---

## 2. Rejected Alternatives Summary

| 영역 | 기각된 대안 | 기각 사유 |
|---|---|---|
| **패키징 구조** (`OQ-M05-01`, `ADR-0007`) | `apps/cli` 바이너리 내부 `gantry engine serve` 겸용 | CLI 관리 인터페이스와 데몬 서버 엔트리포인트의 명확한 프로세스·역할 분리를 위해 별도 얇은 `apps/daemon` (`gantry-daemon`) 확정 |
| **프로세스 권한 / 범위** (`ADR-0007`) | Windows Service (`SCM`) / OS 사용자 전역 단일 데몬 | UAC/Session 0/자격증명 컨텍스트 불일치 및 `--db`/`--profile` 격리 불가 |
| **종료 강제 옵션** (`OQ-M05-02`, `ADR-0010`) | Phase B 내 `--force-stop` 제공 / 30s 초과 시 강제 종료 | 별도 안전 설계·승인 없이 강제 종료를 허용하면 불안전 상태 유발; 30s 초과 또는 불확실 시 종료 중단(Abort)으로 확정 |
| **Idle TTL 오버라이드** (`OQ-M05-03`, `ADR-0010`) | 미문서화 환경변수 오버라이드 | 설정 계약의 예측성과 감사 가능성을 위해 문서화된 설정 계약으로만 허용 |
| **오프라인 직접 조회** (`OQ-M05-04`, `ADR-0009`) | Phase B 내 CLI `--offline-readonly` 내장 | 클라이언트 바이너리의 직접 SQLite 결합 및 우회 경로 차단을 위해 Phase B에서 제외 |
| **IPC 전송 / DB 접근** (`ADR-0008`, `ADR-0009`) | Loopback TCP / gRPC / Dual-Writer / Client Read-Only CQRS | 커널 User SID ACL·Pre-Handshake OS 신원 검증 부재, 포트 스쿼팅, Split-Brain 위험 |
| **이벤트 전달** (`ADR-0010`) | 순수 폴링 전용 또는 무제한 인메모리 큐 | 지연/IPC 부하 악화 또는 느린 클라이언트에 의한 OOM/워커 블로킹 위험 |

---

## 3. Accepted Trade-Offs (승인안에 따른 수용 트레이드오프)

1. **별도 `apps/daemon` 배포 동반**: Workspace에 `apps/daemon` (`gantry-daemon.exe`) 패키지가 추가되므로 CLI/Desktop 배포·sidecar 탐색 시 두 실행 파일의 버전 일치를 관리해야 한다(단, 비즈니스 로직 크레이트 증가는 0건).
2. **Windows OS-Specific Code 캡슐화**: Named Pipe Overlapped I/O, SDDL DACL, OS 클라이언트 SID/PID 검증(`ImpersonateNamedPipeClient` / `GetNamedPipeClientProcessId`), Named Mutex 구현이 `gantry-adapters::ipc::windows`에 포함되므로 추후 POSIX 이식 시 동일 `IpcTransport` Trait의 Unix 구현이 필요하다.
3. **안전 종료 우선에 따른 종료 지연/거부**: `--drain --timeout 30s` 내 안전 경계·락 해제가 입증되지 않으면 데몬을 강제 종료하지 않고 종료를 중단해 데몬을 살려 두므로, 운영자가 장기 실행 작업을 먼저 일시정지/취소해야 할 수 있다.
4. **오프라인 직접 조회 배제**: Phase B에서는 데몬이 완전히 기동 불가능할 때 CLI 내장 `--offline-readonly` 명령을 제공하지 않으며, 추후 필요 시 별도 ADR/안전 설계를 거쳐 독립 진단 도구를 검토한다.

---

## 4. Resolved Open Questions (`OQ-M05-01` ~ `OQ-M05-05` — All Approved 2026-11-26)

| ID | 질문 / 정책 파라미터 | 승인된 최종 결정 | 상태 | 제약 및 비고 |
|---|---|---|---|---|
| **OQ-M05-01** | **데몬 실행 파일 패키징 방식** | **별도의 얇은 `apps/daemon` 실행 패키지 (`gantry-daemon` / `gantry-daemon.exe`)** | **RESOLVED / APPROVED** | Composition Root 전용(비즈니스 로직 중복/신규 비즈니스 로직 크레이트 금지); CLI는 관리/클라이언트(`start\|status\|stop`)만 담당 |
| **OQ-M05-02** | **활성 작업 중 종료 동작 (`stop`)** | **기본 거부 (`ENGINE_BUSY_ACTIVE_WORK`); `--drain --timeout 30s`만 안전 경계 도달·락 해제 시 종료; 30s 초과/불확실 시 강제 종료 없이 종료 중단; `--force-stop` Phase B 제외** | **RESOLVED / APPROVED** | 검증된 영속 `WaitingApproval`/`Paused` 상태는 종료 시 DB에 그대로 유지 가능(임의 취소/재작성 금지) |
| **OQ-M05-03** | **Auto-Spawn 데몬 유휴 종료 TTL** | **연속 15분** (클라이언트 연결 0 및 엔진 비활동 시 사전 안전 확인 후 종료) | **RESOLVED / APPROVED** | 검증된 영속 `WaitingApproval`/`Paused` 자체만으로는 상주 불요; 새 연결/활동 시 타이머 리셋; **문서화 설정 계약만 허용(미문서화 환경변수 금지)** |
| **OQ-M05-04** | **오프라인 읽기 전용 진단 모드** | **Phase B에서 `--offline-readonly` 제외** (클라이언트 직접 DB 읽기/쓰기 전면 금지) | **RESOLVED / APPROVED** | 향후 독립 진단 도구는 별도 ADR/안전 설계 필요(데몬 중단 및 배타적 읽기 안전성 입증 필수) |
| **OQ-M05-05** | **`RS02-AUDIT-01` 락 정렬 패치** | **식별된 3개 항목 모두 Phase B-3에 포함** (`start_graph_run(task_id=...)`, `resume_graph_run`, `cancel_graph_run`/`deny_approval`) | **RESOLVED / APPROVED** | 정규 순서 `singleton -> project:harness -> mission -> run ascending` 준수, 실패 시 Fail-Closed, 기존 `RS02-AUDIT-01` 회귀 보존(Phase B-3 수정은 별도 Phase B 범위 승인 필요) |

> **미결 Open Question:** **없음 (Phase A 기준 5건 모두 종결)**.

---

## 5. Linked ADR Documents (모두 `ACCEPTED`)

- [ADR-0007: Local Engine Process Model and Singleton Ownership](../../decisions/ADR-0007-local-engine-process-and-singleton-ownership.md) (**`ACCEPTED`**)
- [ADR-0008: Local IPC Transport, Security Boundary, and Protocol Envelope](../../decisions/ADR-0008-ipc-transport-security-and-protocol-envelope.md) (**`ACCEPTED`**)
- [ADR-0009: SQLite Runtime Ownership, Client Access Boundary, and Lock Hierarchy](../../decisions/ADR-0009-sqlite-runtime-ownership-and-client-boundary.md) (**`ACCEPTED`**)
- [ADR-0010: Daemon Lifecycle, Crash Recovery, Graceful Shutdown, and Event Reconnect](../../decisions/ADR-0010-daemon-lifecycle-recovery-shutdown-and-event-reconnect.md) (**`ACCEPTED`**)
