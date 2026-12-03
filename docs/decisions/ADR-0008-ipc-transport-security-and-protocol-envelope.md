# ADR-0008 — Local IPC Transport, Security Boundary, and Protocol Envelope

- Status: ACCEPTED
- Date: 2026-11-26
- Approved Date: 2026-11-26 (per `docs/missions/MISSION-05/phase-a-approval.md`, §§2–3)
- Amended Date: 2026-12-03 (Slice 1a/1b IPC contract governance alignment; baseline commit `f06adeb1fa98205196f77b30d48d8c3a9a616a58`)
- Decision Owner: User
- Related Missions: MISSION-05
- Supersedes: None
- Superseded By: None

> **구현 경계 참고:** 본 ADR의 승인은 Phase A 아키텍처/의사결정 확정 및 Phase B-2.2c Slice 1a/1b(`crates/gantry-ipc`)의 프로토콜·오류·수락 정책 계약 정렬을 의미한다. Slice 1a/1b는 재사용 가능한 계약과 정책 타입만 정의하며, Named Pipe 전송 I/O, 데몬 통합, Async Job API(`B-2.2d`), 클라이언트 컷오버(`B-2.3a/b`)는 후속 Slice에서 별도 승인을 거쳐 구현한다.

## Context

[ADR-0007](ADR-0007-local-engine-process-and-singleton-ownership.md)에서 정의한 로컬 `gantry-daemon`(`apps/daemon`)과 CLI(`gantry-cli`)·Tauri Desktop(`gantry-desktop`) 클라이언트 사이의 통신은 낮은 지연시간(실시간 이벤트 푸시 포함)과 강력한 로컬 사용자 격리를 동시에 달성해야 한다. 초기 타깃 플랫폼은 Windows이며, 외부 네트워크 노출 없이 로컬 동일 사용자(Same-User) 및 동일 프로필(`profile_hash`) 범위 내에서만 IPC 통신이 허용되어야 한다.

또한 Mission 00~04에서 확립된 `gantry-app::PlatformApi` 단기 연산 63개와 `RequestContext { correlation_id, idempotency_key, actor, ... }`, 구조화된 `AppError`의 범주·코드·종료 코드 의미(원형 `AppError` 직접 직렬화 금지, 닫힌 `IpcSafeErrorEnvelope` 투영 및 `IpcClientError` 경유), `EventEnvelope(event_seq)` 의미가 IPC 경계를 넘더라도 안전하게 보존되어야 하며, 장기 실행 8개 연산은 Unary v1.0을 블로킹하지 않도록 `B-2.2d` Async Execution Job API로 분리한다. 동시에 256-bit `session_token`과 Mission 06에서 도입될 OS Keychain 기반 API Key 등 비밀 물질이 IPC 요청·응답·이벤트·오류·진단·로그로 절대 유출되지 않도록 엄격한 비밀 경계(Secret Boundary)를 설정해야 한다.

## Decision Drivers

- Windows에서 타 로컬 사용자, 원격 SMB/네트워크 클라이언트, 파이프 스쿼팅(Pipe Squatting), 동일 사용자 내 비인가 프로세스의 무단 연결을 커널 ACL + 연결 클라이언트 OS 신원 검증 + 세션 토큰으로 다층 차단해야 한다.
- gRPC, HTTP, WebSocket 같은 무거운 제3자 RPC 스택 없이도(`mission.md` §3.2) 요청/응답(Unary Command/Query)과 양방향 비동기 이벤트 스트리밍(`EventPush`)을 단일 프로토콜로 지원해야 한다.
- 메시지 크기 폭주, 잘못된 프레임, 프로토콜 버전 불일치, OS 신원 검증 실패에 대해 즉시 연결을 끊고 Fail-Closed로 대응해야 한다.
- 클라이언트 연결 해제(Disconnect)가 서버 측 `PlatformApi` Command 실행 중단이나 락 해제로 전파되지 않아야 한다.

## Considered Options

### Option A — Transport-Abstracted `IpcTransport` + Windows Named Pipes (`\\.\pipe\gantry-engine-{profile_hash}`) + SDDL User ACL + OS Client Identity Check + Bounded Length-Prefixed JSON + Per-Instance Session Token [승인안]
- Advantages:
  - Windows 커널 수준 보안 설명자(SDDL DACL)로 **현재 사용자 SID만 허용(`Everyone`/`NETWORK` 거부)** 하고 `PIPE_REJECT_REMOTE_CLIENTS` 및 `FILE_FLAG_FIRST_PIPE_INSTANCE`를 강제해 파이프 탈취(Squatting)와 원격 접근을 OS 커널 레벨에서 차단한다.
  - 애플리케이션 `Handshake` 수락 **이전에** 연결된 파이프 클라이언트의 OS 신원(최소한 클라이언트 Windows 사용자 SID 검증 및 방어 심화 계층으로서 PID/프로세스 식별 검증)을 서버 측에서 추가 확인한다.
  - 포트 번호 충돌이나 Windows Defender 방화벽 팝업, `0.0.0.0` 바인딩 실수 위험이 전혀 없다.
  - 4바이트 리틀 엔디언 길이 프리픽스(`u32`) + UTF-8 JSON 프레이밍은 기존 `serde`/`serde_json`만으로 구현 가능하다. `PlatformApi` 입출력 DTO는 JSON으로 직렬화하되 원형 `gantry_app::AppError`는 IPC Wire에 **절대 직접 직렬화하지 않으며**, 서버 측 오류는 닫힌 Wire 안전 스키마 `IpcSafeErrorEnvelope`로 투영하고 클라이언트 측 전송·dispatch 확실성은 `IpcClientError` / `IpcDispatchPhase`로 표현한다(Slice 1b는 프로토콜 계약 및 재사용 정책 타입만 정의하며 실제 Named Pipe 전송 I/O 및 완전한 클라이언트 구현 통합은 후속 Slice 범위다).
  - `IpcTransport` Trait 뒤에 Named Pipe를 은닉해 향후 POSIX(UDS `0600` + `SO_PEERCRED` 등) 이식성을 유지한다.
- Disadvantages:
  - Windows Win32 Pipe API(`windows-sys` Feature 확장, Overlapped/다중 인스턴스 accept 루프, 클라이언트 토큰/PID 조회, SDDL 생성 로직)를 신중하게 작성해야 한다.
- Risks:
  - 동일 Windows 사용자 계정 아래에서 실행 중인 다른 비인가 프로그램은 User SID 검사를 통과하므로, 사용자 전용 ACL 파일에 보호되는 **Per-Instance 256-bit `session_token`** 검증과 비밀 취급 규율을 반드시 병행해야 한다.

### Option B — Loopback TCP (`127.0.0.1:<ephemeral_port>`) + Length-Prefixed JSON 또는 HTTP
- Advantages:
  - Rust 표준 라이브러리 `std::net::TcpListener`만으로 크로스 플랫폼 구현이 극도로 단순하다.
- Disadvantages:
  - Windows Loopback TCP는 커널 수준의 사용자 SID/ACL 필터링이나 연결 소켓의 사용자 SID 직접 검증을 지원하지 않아 동일 머신의 다른 로컬 사용자·서비스 계정·브라우저도 소켓 연결 자체를 시도할 수 있다.
  - 고정 포트는 충돌/스쿼팅 위험이 있고, 동적 포트는 재시작마다 변해 추적과 방화벽 정책 관리가 까다롭다.
- Risks:
  - 로컬 사용자 격리 실패 및 Loopback 스캐닝/스쿼팅 위험이 높다.

### Option C — gRPC / WebSocket over Loopback TCP (Tonic / Tungstenite)
- Advantages:
  - 스키마 코드 생성(Protobuf) 및 표준 스트리밍 프레임을 제공한다.
- Disadvantages:
  - Loopback TCP의 보안 결함을 그대로 상속하며, `mission.md` §3.2가 명시적으로 금지한 "측정된 요구 없는 제3자 RPC/HTTP/WebSocket/gRPC 도입 금지" 원칙에 위배된다.
  - 빌드 시간·의존성 트리(`tonic`, `prost`, `hyper`, `h2`)가 과도하게 증가하고 기존 `serde_json` 기반 `PlatformApi` DTO와 이중 타입 변환이 발생한다.
- Risks:
  - 의존성 복잡도 폭증 및 취약점/업데이트 표면 확대.

### 비교 평가 매트릭스

| 평가 기준 | Option A (Named Pipe + SDDL + OS 신원 검증 + Token + Bounded JSON) | Option B (Loopback TCP) | Option C (gRPC / WebSocket over TCP) |
|---|---|---|---|
| **Windows 타 사용자 차단 (커널 ACL + OS 신원)** | **완벽 지원** (User SID SDDL + 연결 시 SID/PID 검증) | 미지원 (토큰 의존) | 미지원 (토큰 의존) |
| **원격 네트워크 차단** | **커널 강제** (`PIPE_REJECT_REMOTE_CLIENTS`) | 바인딩 실수 시 노출 위험 | 바인딩 실수 시 노출 위험 |
| **스쿼팅 방지** | **강력** (`FILE_FLAG_FIRST_PIPE_INSTANCE`) | 취약 (포트 선점 가능) | 취약 (포트 선점 가능) |
| **방화벽 / 포트 충돌** | **없음** | 있음 | 있음 |
| **의존성 & 기존 DTO 호환** | **최소 (`serde_json`, `windows-sys`)** | 최소 | 과도 (`prost`/`tonic`/`hyper`) |

## Decision

**Option A — `IpcTransport` 추상화 계층 위의 Windows Named Pipes + SDDL 커널 ACL + 연결 클라이언트 OS 신원 검증 + Per-Instance 256-bit `session_token` + Bounded Length-Prefixed UTF-8 JSON 프로토콜** 을 채택한다 (`phase-a-approval.md` §§2–3 승인). 원격 네트워크 접근은 미래의 별도 ADR 승인 없이는 전면 금지한다.

### 1. 결정론적 엔드포인트 명명 규칙
- Windows Named Pipe 경로: `\\.\pipe\gantry-engine-{profile_hash}`
  - `{profile_hash}`는 [ADR-0007](ADR-0007-local-engine-process-and-singleton-ownership.md)에서 정의한 `SHA-256(user_sid + "\0" + canonical_db_path)[0..16]` 16진 소문자 문자열이다.
  - 엔드포인트 이름에는 프로젝트 이름, 로컬 파일 경로, 사용자명, 토큰 등 민감 정보를 **절대 포함하지 않는다**.
- (참고 — 미래 POSIX 이식 seam): `$XDG_RUNTIME_DIR/gantry/engine-{profile_hash}.sock` (파일 모드 `0600`).

### 2. Windows 커널 ACL, 스쿼팅 방지, OS 신원 검증 및 세션 토큰 비밀 경계
1. **SDDL 커널 보안 설명자**:
   - 파이프 생성 시 `SECURITY_ATTRIBUTES`에 명시적 DACL을 설정한다: 현재 로그인 사용자 SID에게만 `GENERIC_ALL` 허용, `NETWORK` (`S-1-5-2` / `NU`) 및 `Everyone` (`WD`), `ANONYMOUS LOGON` (`AN`) 명시 거부/배제.
   - `PIPE_REJECT_REMOTE_CLIENTS` 플래그를 지정해 원격 SMB 세션 경유 접속을 커널 수준에서 거부한다.
2. **Pipe Squatting 방지**:
   - `gantry-daemon`의 첫 번째 파이프 인스턴스 생성 시 반드시 **`FILE_FLAG_FIRST_PIPE_INSTANCE`** 를 사용한다.
   - 이미 동일 이름의 파이프가 존재해 `ERROR_ACCESS_DENIED` 또는 생성 실패가 발생하면, 다른 프로세스가 먼저 파이프를 점유했거나 악의적으로 선점한 것으로 간주하고 **Fail-Closed**(`PIPE_ENDPOINT_CONFLICT`)로 즉시 기동을 중단한다(기존 파이프에 강제 덮어쓰기 금지).
3. **연결 클라이언트 OS 신원 검증 (Pre-Handshake Gate)**:
   - 서버는 애플리케이션 레벨 `Handshake` 메시지를 수락하기 **전에** 연결된 파이프 핸들의 OS 신원을 검증한다.
   - 최소 필수 요건으로 연결 클라이언트의 Windows 사용자 SID(예: `ImpersonateNamedPipeClient` 후 스레드 토큰의 User SID 조회 + 즉시 `RevertToSelf`)가 데몬의 현재 사용자 SID와 정확히 일치하는지 검증한다.
   - 방어 심화(Defense-in-Depth)로서 `GetNamedPipeClientProcessId`로 클라이언트 PID 및 프로세스 정체성(예: 동일 사용자 세션·로컬 클라이언트 프로세스 존재 확인, 감사/상관 로깅)을 평가한다.
   - OS 신원 검증에 실패하거나 조회 자체가 불확실하면 즉시 **Fail-Closed**로 연결을 종료한다.
4. **256-bit `session_token` 비밀 취급 규율**:
   - 데몬은 매 기동마다 OS CSPRNG로 256-bit(32바이트) `session_token`을 생성해 사용자 전용 ACL이 적용된 보호 파일(`engine-{profile_hash}.token`, `runtime.json`과 분리)에 저장한다.
   - 클라이언트는 OS 신원 검증을 통과한 연결의 첫 프레임으로 `Handshake` 메시지를 송신하며, 서버는 `session_token`을 상수 시간 비교(Constant-Time Comparison)로 검증한다.
   - **비밀 물질 엄격 통제**: 256-bit `session_token`은 비밀 정보(Secret Material)로 취급한다. 어떠한 경우에도 로그, 진단 출력, `AppError`, 감사/저널, `event_stream`, `runtime.json`에 포함하거나 보호된 세션 토큰 파일 외부에 평문으로 저장·전송하지 않는다.

### 3. 프레이밍, 크기 제한 및 오형식 처리
- **Wire Format**: `[4-byte little-endian u32 length][UTF-8 JSON payload]`
- **상한 정책 (Bounded Framing)**:
  - `MAX_HANDSHAKE_FRAME_BYTES = 64 KiB` (핸드셰이크 전 대용량 할당 방어)
  - `MAX_FRAME_BYTES = 4 MiB` (단일 Command/Query/Response 상한; 향후 대용량 diff 조회는 페이지네이션 또는 참조 반환으로 통제)
  - `MAX_CONCURRENT_CONNECTIONS = 64`, `HANDSHAKE_TIMEOUT = 2s`, 제어 타임아웃 적용.
- **오형식/초과 프레임 Fail-Closed 규칙**:
  - 길이가 `0`이거나 `MAX_*_FRAME_BYTES` 초과 시 payload를 할당/읽기 전에 즉시 연결을 강제 종료한다.
  - UTF-8 디코딩 실패, JSON 역직렬화 실패, 알 수 없는 `protocol_version` 수신 시 구조화된 오류(핸드셰이크 단계 거부 또는 `IPC_MALFORMED_FRAME` / `UNSUPPORTED_PROTOCOL_VERSION`) 1회 응답 후 즉시 연결을 닫는다.

### 4. 프로토콜 버전 협상 및 메시지 봉투(Envelope)
- **버전 체계**: `ProtocolVersion { major: u16, minor: u16 }` (초기 `1.0`).
  - `major` 불일치 시 서버는 `HandshakeAck::Rejected { code: "UNSUPPORTED_PROTOCOL_VERSION", server_version, min_supported_major }` 반환 후 연결 종료(Fail-Closed).
  - 동일 `major` 내 `minor` 차이는 하위 호환 필드(`#[serde(default)]`) 범위 내에서만 허용한다.
- **메시지 봉투 구조**:
  - `HandshakeRequest`: `{ protocol_version, client_id, client_kind ("cli" | "desktop"), client_pid, session_token }`
  - `HandshakeAck`: `{ status ("ok" | "rejected"), server_protocol_version, daemon_instance_id, server_pid, latest_event_seq, rejected_reason? }`
  - `IpcRequestEnvelope`:
    - `protocol_version: ProtocolVersion`
    - `request_id: String` (IPC 프레임 상관/매칭 ID)
    - `correlation_id: String` (기존 `RequestContext.correlation_id` 전파)
    - `idempotency_key: Option<String>` (기존 `idempotency_keys` 테이블 계약 보존)
    - `actor: IpcActorContext` (`CliUser` | `GuiUser`, 단 서버는 `SystemRecovery`/`Agent` 사칭 거부)
    - `operation: IpcOperation` (Unary v1.0 연산 66종)
    - `payload: serde_json::Value`
  - `IpcResponseEnvelope`:
    - `request_id: String`
    - `correlation_id: String`
    - `ok: bool`
    - `payload: Option<serde_json::Value>`
    - `error: Option<IpcSafeErrorEnvelope>`
    - **정규 오류 계약 (Slice 1b `crates/gantry-ipc`)**:
      - 원형 `gantry_app::AppError`는 IPC Wire에 **절대 직렬화하지 않는다**.
      - 서버 측 오류는 `project_app_error_to_wire()`를 통해 닫힌 Wire 안전 스키마 **`IpcSafeErrorEnvelope`** 로 투영한다. 봉투에는 승인된 닫힌 `category`(`IpcErrorCategory` 13종) · `code`(`IpcErrorCode` 닫힌 `SCREAMING_SNAKE_CASE` + 6개 `Unspecified*` 폴백), 고정 정적 안전 `summary`(`<= 256`바이트), `retryable`, `outcome_unknown`, 그리고 승인된 타입 `details`만 포함된다.
      - 허용된 `details`는 (1) `OpaqueEntityRef { entity: IpcSafeEntityKind, opaque_id: Option<String> }` — 7종 UUID 기반 엔티티(`Project`/`prj`, `HarnessSnapshot`/`hsn`, `ChangeRequest`/`chg`, `ApprovalRequest`/`apr`, `Mission`/`msn`, `Task`/`tsk`, `GraphRun`/`run`)는 엄격한 40바이트 엔티티 접두사 + 소문자 정규 UUIDv4 검증을 통과한 경우에만 ID를 노출하고, 5종 경로/사용자 정의 엔티티(`GraphDefinition`, `HarnessArtifact`, `HarnessFileOnDisk`, `Tool`, `ProviderProfile`) 및 `Unknown`은 항상 `opaque_id: None`으로 억제한다 — 또는 (2) `ValidationCodes` — 정적 `IpcValidationCode` allowlist(`UnspecifiedValidationCode` 폴백), 닫힌 `IpcDiagnosticSeverity`, `1..=1_000_000` 범위로 정규화된 `line`/`column`, 최대 32건 제한, `total_count`, `truncated`만 노출하며 `path`·`message`는 0바이트도 직렬화하지 않는다.
      - 클라이언트 측 전송 및 dispatch 확실성은 **`IpcClientError` / `IpcDispatchPhase`** 로 표현하며, **`NotDispatched`**, **`DispatchedOutcomeUnknown`**, **`ResponseReceived`** 세 상태를 명확히 구분한다.
      - 레거시 `AppError` 투영(`to_legacy_display_app_error`)은 화면 표시 및 CLI `exit_code` 호환 전용이며, **재시도(Retry) 결정의 근거로 절대 사용해서는 안 된다**.
      - 누락되거나 보안상 억제된 `NotFound` opaque ID는 `opaque_id: None`을 유지해야 하며 **빈 문자열 ID(`""`)로 표현해서는 안 된다**(레거시 표시 투영도 `AppError::NotFound { id: "" }`를 fabric하지 않고 `AppError::Domain`으로 폴백한다).
      - *(범위 경계)* Slice 1b 타입은 프로토콜 계약과 재사용 가능한 정책 타입만 정의하며, 아직 Named Pipe 전송 I/O나 완전한 클라이언트 구현을 제공하지 않는다.
  - `IpcEventEnvelope` (`B-2.3b` `event_push_v1` 이연 범위):
    - `stream_id: Uuid`
    - `kind: Event | StreamControl` (`EventEnvelope { event_seq, project_id, event_type, payload, created_at }` 또는 `SnapshotResyncRequired { earliest_available_seq, latest_seq, reason }`)

### 5. `PlatformApi` 매핑, 연산 분류, Admission, 타임아웃, 연결 끊김 및 비밀 경계
1. **`PlatformApi` 분할, 66개 Unary v1.0 분류 및 Heavy Admission**:
   - 감사 기준선 `gantry-app::PlatformApi`는 총 **71개** 메서드를 가진다:
     - **63개**는 Unary v1.0(`unary_v1`)에서 지원한다.
     - **8개** `JOB_REQUIRED` 연산(`start_graph_run`, `resume_graph_run`, `recover_graph_run`, `start_mission`, `advance_mission`, `resume_mission`, `recover_mission`, `request_task_retry`)은 `B-2.2d` `async_jobs_v1` 구현 전까지 Unary v1.0에서 **`IpcAsyncJobApiRequired`** (`UnsupportedOperation`, `retryable = false`, `outcome_unknown = false`)로 Fail-Closed 거부한다.
   - `subscribe_events`와 `unsubscribe_events`는 `B-2.3b` `event_push_v1`으로 이연되며, `poll_events`는 Unary v1.0(`ShortBoundedQuery`)에 포함된다.
   - **66개 Unary v1.0(`IpcOperation`) 연산 분할 (`3 + 34 + 4 + 15 + 2 + 8 = 66`)**:
     - Control-Plane (`3`): `engine_ping`, `engine_status`, `engine_shutdown`
     - Short-Bounded Query (`34`)
     - Short-Bounded persistent-idempotent mutation (`4`): `create_mission`, `create_task`, `pause_mission`, `cancel_mission`
     - Short-Bounded non-persistent-idempotent mutation (`15`)
     - Heavy-Bounded Query (`2`): `get_storage_status`, `list_graph_definitions`
     - Heavy-Bounded Mutation (`8`): `scan_project_harness`, `validate_harness`, `validate_harness_change_request`, `set_change_plan`, `apply_approved_harness_change`, `create_rollback_change_request`, `recover_harness_change`, `validate_mission_plan`
   - `engine_status`(Control-Plane)와 `get_storage_status`는 혼동해서는 안 된다. `get_storage_status`는 SQLite `PRAGMA quick_check` 수행으로 인해 **10개 Heavy-Bounded Unary 연산**(Query 2 + Mutation 8)에 속한다.
   - `MAX_CONCURRENT_HEAVY_OPS = 2`는 Slice 1b의 인메모리 논블로킹 리미터(`IpcHeavyOpLimiter`, 포화 시 `IpcHeavyOpBusy` 반환)가 강제한다. 단, 이는 Slice 2 서버에 배선되기 전까지 **재사용 가능한 permit 프리미티브일 뿐 완전한 서버 admission 스케줄러가 아니다**.
   - `CONTROL_PLANE_RESERVED_SLOTS = 4`는 Slice 1b에서 **정책 상수(policy constant)로만 정의**되어 있다. 실제 제어 플레인 예약 워커/연결 스케줄링은 **아직 구현되지 않았으며 Slice 2로 이연**된다.
   - `apply_approved_harness_change`와 `recover_harness_change`는 현재 Unary v1.0 Heavy-Bounded로 유지한다. 향후 실제 환경에서 AV(백신) 경합으로 인한 지연이 정상 요청 타임아웃을 상시 초과하는 것이 관측되면, 별도 문서화된 결정을 통해 `B-2.2d` 승격을 재검토한다.
2. **명령 실행과 소켓 수명 분리**:
   - 클라이언트가 `IpcRequestEnvelope`를 송신하고 서버가 `idempotency_key` 검사 및 작업 접수(또는 동기 작업 실행 시작)를 완료한 뒤 파이프가 끊어져도, **서버는 실행 중인 Command/Mission/GraphRun을 취소하지 않는다**.
   - 응답 송신 시 파이프가 이미 닫혀 있으면 데몬은 응답을 폐기하되, 영속 상태(`idempotency_keys`, `event_stream`, `execution_locks`)는 그대로 유지한다. 클라이언트가 동일 `idempotency_key`로 재요청하면(지원 4개 mutation 및 Query 한정) 저장된 동일 결과를 안전하게 돌려받는다.
   - `CancelMission` / `CancelGraphRun` 같은 취소는 파이프 종료가 아니라 명시적 IPC Command로만 수행된다.
3. **타임아웃 정책**:
   - Unary v1.0의 단기·Heavy-Bounded 66개 RPC 호출에는 클라이언트 대기 타임아웃(기본 30s)을 적용하며, 장기 실행 8개 작업(`start_graph_run`, `resume_graph_run`, `recover_graph_run`, `start_mission`, `advance_mission`, `resume_mission`, `recover_mission`, `request_task_retry`)은 Unary v1.0에서 동기 완료를 대기하지 않고 `B-2.2d` Async Execution Job API를 통해 DB 상태 전이 및 워커 핸들 생성 직후 즉시 구조화 핸들 + `latest_event_seq`를 반환하도록 분리한다.
4. **비밀 정보(Secret) 경계 (Mission 06 대비 + `session_token` 보호)**:
   - API Key 및 자격증명은 Mission 06에서 `gantry-daemon` 내부의 `SecretStorePort`(OS Keychain/Credential Manager)로만 해석된다.
   - `ProviderProfileRecord`, `IpcRequestEnvelope`, `IpcResponseEnvelope`, `IpcSafeErrorEnvelope`, `IpcEventEnvelope`, 데몬/클라이언트 로그는 `secret_ref`(간접 참조 키)만 다루며 평문 API Key나 `session_token`을 직렬화·진단·로깅하는 경로를 구조적으로 허용하지 않는다.

## Positive Consequences

- Windows Named Pipe 커널 DACL + `FILE_FLAG_FIRST_PIPE_INSTANCE` + Pre-Handshake OS SID/PID 검증 + 256-bit `session_token` 다층 방어로 타 사용자·원격·스쿼팅·비인가 로컬 접근을 모두 차단한다.
- 기존 `gantry-app::PlatformApi` 및 `RequestContext` 계약과 `AppError` 범주·종료 코드 의미 계약이 `IpcSafeErrorEnvelope` / `IpcClientError` 안전 투영 경계를 통해 보존되어 `apps/cli`와 `apps/desktop`의 비즈니스 호출 코드 변경 폭이 최소화된다.
- gRPC/HTTP 의존성 없이 `serde_json` + `windows-sys`만으로 경량 Request-Response(`unary_v1`) 및 후속 Event Push 프레이밍 계약을 구현할 수 있다.

## Negative Consequences

- Named Pipe와 Overlapped/비동기 I/O, SDDL 생성, OS 클라이언트 SID/PID 조회 및 IPC 프로토콜·안전 오류·수락 계약은 Windows 전용 OS 의존 코드를 포함하여 신규 전용 crate **`crates/gantry-ipc`** 에 엄격히 캡슐화한다. 의존 방향은 **`gantry-ipc` → `gantry-app` 및 `gantry-adapters`** 단방향을 유지해야 하며, **`gantry-app`은 `gantry-ipc`에 역의존해서는 안 된다**.
- 4 MiB 프레임 상한을 초과할 수 있는 초대형 Diff/아티팩트 조회가 향후 생길 경우 스트리밍 청크 또는 페이징 파라미터 추가가 필요하다.

## Risks and Mitigations

- **Security & Failure Implications**:
  - *Same-User Untrusted Process Flood*: 동시 연결 수 상한(`64`), 제어 플레인 예약 슬롯(`CONTROL_PLANE_RESERVED_SLOTS = 4`, Slice 2에서 실제 스케줄링 적용), Heavy-Bounded 동시성 상한(`MAX_CONCURRENT_HEAVY_OPS = 2`), 핸드셰이크 미완료 연결 2초 타임아웃 강제, `MAX_HANDSHAKE_FRAME_BYTES = 64 KiB` 제한으로 메모리 고갈을 차단한다.
  - *Secret & Token Leakage in Errors/Logs/Diagnostics*: 데몬 IPC 서버 직렬화 경계에 `IpcSafeErrorEnvelope` 닫힌 투영을 강제하고 트레이싱 레이어에 패턴 기반 Redaction 필터를 배치하며, `Handshake` 로그 및 진단 보고서에 `session_token`을 절대 포함하지 않는다.
- **Slice 1b 미구현 경계 (Not Yet Implemented — Future Work)**:
  1. Windows Named Pipe 서버/클라이언트 I/O 및 피어 impersonation/ACL 수명주기.
  2. 데몬 전송 훅(transport hook) 및 `DaemonControlHandle` 통합.
  3. 실제 바운드 서버 워커 풀 및 제어 플레인 예약 슬롯 4개(`CONTROL_PLANE_RESERVED_SLOTS = 4`) 강제 스케줄링.
  4. Runtime 메타데이터/토큰 파일 게시, 파일 ACL, 토큰 로테이션 및 수명주기 관리.
  5. `B-2.2d` Async Execution Job API (`async_jobs_v1`).
  6. `B-2.3a` CLI 컷오버 및 `B-2.3b` Desktop/Event Push (`event_push_v1`) 컷오버.
- **Slice 1b 독립 감사 수용 잔여 위험 (`PASS_WITH_NON_BLOCKING_RISKS`: 0 Blocker / 0 High / 0 Medium / 3 Low) 및 Slice 2 필수 선결 조건**:
  - `AUD-S1B-01` *(Low — 수용됨, 미수정)*: `IpcClientError::to_legacy_display_app_error()`가 모든 `UnsupportedOperation` 코드에 대해 일반 async-job 메시지를 반환한다. 감사된 현재 Slice 1b 경계에서는 표시 전용이며 보안 민감 문제가 아니지만, 사용자 대면 CLI/Desktop 오류 통합이 이에 의존하기 전에 수정하거나 명시적으로 수용 결정을 내려야 한다.
  - `AUD-S1B-02` *(Low — 수용됨, 미수정)*: `has_duplicate_validation_codes`는 미사용 함수이며 `protocol/mod.rs`·`lib.rs`에 재내보내기(re-export)되지 않았다. 공개 API의 일부로 취급하지 않으며 향후 정리 대상 dead utility 위험으로 관리한다.
  - `AUD-S1B-03` *(Low — Slice 1b 수용, **Slice 2 필수 선결 조건**)*: `IpcResponseEnvelope` 생성자(`ok()`, `err()`)는 일관성을 보장하지만, 파생된 `Deserialize`는 모순된 필드 조합(`ok: true` + `error: Some`, 또는 `ok: false` + `error: None`)을 역직렬화할 수 있다(Slice 1b에서는 아직 차단되지 않음). **Slice 2는 전송 디코드 경계에서 이 불변식을 반드시 검증하고, 위반 시 애플리케이션 코드에 응답을 전달하기 전에 `IpcClientError::ProtocolViolation`으로 매핑해야 한다**.
  - **파일시스템 스캔 상한 선결 조건 (**Slice 2 필수 선결 조건**)**: `crates/gantry-adapters/src/fs_adapter.rs`의 `walk_harness_dir`는 금지되거나 건너뛴(forbidden/skipped) 항목을 포함한 **모든 방문 엔트리**에 대해 `MAX_SCAN_ENTRIES_VISITED = 2_000` 상한을 강제해야 한다. 현재 skipped 엔트리 카운팅 누락 격차는 IPC 서버를 통해 비신뢰 프로젝트 스캔이 노출되기 전에 반드시 해소해야 한다.
- **Compatibility & Migration Implications**:
  - CLI와 Desktop Tauri의 기존 `RequestContext` 생성 (`RequestContext::for_cli`, `RequestContext::for_gui`)에 `idempotency_key` 자동/명시 전달 및 `correlation_id` 보존만 유지하면 상위 도메인 서비스 시그니처는 변하지 않는다.
- **Acceptance Criteria (별도 승인 후 Phase B 구현 시)**:
  1. 다른 Windows 사용자 컨텍스트(또는 저신뢰 토큰)에서 Named Pipe 접속 시도 시 커널 ACL 및 서버 Pre-Handshake OS SID 검증에서 거부됨을 검증한다.
  2. 이미 생성된 파이프에 두 번째 서버가 바인딩을 시도하면 `FILE_FLAG_FIRST_PIPE_INSTANCE`에 의해 즉시 Fail-Closed 차단됨을 검증한다.
  3. 잘못된 `session_token`, 구버전 `major` 프로토콜, `> 4 MiB` 프레임, 깨진 JSON 송신 시 서버 패닉 없이 연결이 거부/종료되고 로그·오류 메시지에 `session_token`이 노출되지 않음을 검증한다.
  4. `start_mission` 등 장기 실행 요청의 `B-2.2d` Async Job 제출 직후 클라이언트 파이프를 강제 종료해도 서버 측 `idempotency_keys`와 Mission/GraphRun 실행이 손실 없이 완결됨을 검증한다.
- **Explicit Deferred Items**:
  - `crates/gantry-ipc` 내 POSIX/Unix Domain Socket 구현(현재 non-Windows fail-closed stub), OS Keychain 연동(Mission 06), 대용량 페이로드 청킹(필요 시 추후 확장).

## Future Considerations

- 원격 실행 데몬이 향후 필요해지면 `IpcTransport` Trait 위에 mTLS + 인증서 핀닝을 적용한 별도 트랜스포트를 추가할 수 있으나, 반드시 신규 ADR 승인을 전제로 한다.

## Evidence and References

- `docs/missions/MISSION-05/mission.md` §§2, 3.2, 3.8, 5, 6
- `docs/missions/MISSION-05/phase-a-approval.md` (§§2–3)
- `docs/architecture/cli-gui-contract.md` §§2, 3, 4
- `docs/architecture/governance-security-recovery.md` §§7.2, 8
- `docs/decisions/ADR-0002-dual-interface-shared-core.md`
- `crates/gantry-app/src/commands.rs`, `crates/gantry-app/src/error.rs`, `crates/gantry-app/src/service.rs`
- `crates/gantry-ipc/src/protocol/safe_error.rs`, `crates/gantry-ipc/src/protocol/operations.rs`, `crates/gantry-ipc/src/client_error.rs`, `crates/gantry-ipc/src/admission.rs` (Slice 1b commit `f06adeb1fa98205196f77b30d48d8c3a9a616a58`)
