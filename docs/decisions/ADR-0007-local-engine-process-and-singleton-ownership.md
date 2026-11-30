# ADR-0007 — Local Engine Process Model and Singleton Ownership

- Status: ACCEPTED
- Date: 2026-11-26
- Approved Date: 2026-11-26 (per `docs/missions/MISSION-05/phase-a-approval.md`, `OQ-M05-01`)
- Decision Owner: User
- Related Missions: MISSION-05
- Supersedes: None
- Superseded By: None

> **구현 경계 참고:** 본 ADR의 승인은 Phase A 아키텍처/의사결정 확정만을 의미하며, 실제 `apps/daemon` 구현은 별도의 Phase B 명세 및 실행 승인 이후에 착수한다. 본 문서는 [ADR-0003](ADR-0003-engine-process-model.md)의 Local Engine Process 모델을 구체화하며 기존 `ADR-0001`~`ADR-0006`을 변경하지 않는다.

## Context

Mission 00의 [ADR-0003](ADR-0003-engine-process-model.md)은 `Library Core + 선택적 Local Engine Process Hybrid` 모델을 채택했고, `REV-05`는 `system:engine:singleton` 임대 키를 예약했다. 그러나 Mission 01~04 구현 기준선(`HEAD bab4e5f`)에서는 `apps/cli/src/main.rs`와 `apps/desktop/src-tauri/src/lib.rs`(`DesktopAppState`)가 각각 프로세스 내부에 독립적인 `SqliteStorage`와 `PlatformApp` 인스턴스를 생성해 실행한다.

이 구조는 다음 세 가지 한계를 갖는다.

1. **GUI 종료 시 실행 중단**: Tauri 데스크톱 창을 닫으면 해당 프로세스 내의 장기 실행 Mission/GraphRun 구동 주체가 함께 종료된다.
2. **CLI/GUI 동시 실행 시 이벤트 단절**: CLI와 여러 Desktop 창이 서로 다른 `PlatformApp` 메모리를 보유하므로 실시간 인메모리 이벤트 팬아웃이 불가능하고, `event_stream` 폴링과 SQLite `SQLITE_BUSY` 백오프에 의존해야 한다.
3. **단일 실행 권위(Single Runtime Authority) 부재**: 복수 프로세스가 동시에 마이그레이션·복구 스캔·락 획득을 시도하므로 프로세스 단위 싱글톤 보장(`REV-05`)이 완성되지 않았다.

Mission 05 Phase A에서는 Windows를 초기 우선 대상 환경으로 삼아, 데몬의 인스턴스 스코프·프로세스 권한 모델·싱글톤 소유권·패키징 구조를 확정했다.

## Decision Drivers

- 동일 런타임 DB/프로필을 공유하는 CLI 프로세스들과 Tauri Desktop 창들이 항상 **단일 실행 권위(Engine Daemon)** 에 부착되어야 한다.
- `--db <PATH>` 또는 `GANTRY_DB_PATH`를 통해 사용자가 의도적으로 격리된 프로필(개발·테스트·보조 워크스페이스)을 병렬 실행할 수 있어야 한다.
- Desktop 창을 닫더라도 수락된 Mission/Task/GraphRun은 데몬에서 계속 진행되어야 하며, 최소 권한(Least Privilege) 사용자 보안 경계를 훼손하지 않아야 한다.
- `ADR-0001`~`ADR-0006`, `OD-002`(9개 Core/Runtime 계약), Mission 03/04 안전 불변량(`M03-HARDEN-01`, `F04-01`~`F04-04`, `RS-01`~`RS-03`)을 그대로 보존해야 한다.
- 데몬 실행 엔트리포인트를 CLI 관리 클라이언트와 명확히 분리하되, 도메인·애플리케이션·스토리지·런타임 비즈니스 로직 크레이트를 새로 추가하지 않아야 한다.

## Considered Options

### Option A — Canonical DB/Profile ID 기반 Per-User Background Daemon + 별도 얇은 `apps/daemon` 바이너리 패키지 (`gantry-daemon`) [승인안]
- Advantages:
  - 인스턴스 단위를 **OS 사용자 SID + 정규화된 런타임 DB 경로(`canonical_db_path`)** 로 정의해, 동일 DB를 여는 여러 프로젝트·CLI·Tauri 창은 하나의 데몬을 공유하고 `--db`/`GANTRY_DB_PATH`/`--profile`을 달리한 격리 프로필은 충돌 없이 독립 데몬으로 실행된다.
  - 일반 로컬 사용자 권한 백그라운드 프로세스(`CREATE_NO_WINDOW`)로 실행되므로 UAC 승격, Session 0 격리, Windows Service 설치/제거/권한 매핑 문제가 없다.
  - 데몬 바이너리(`apps/daemon`, Windows `gantry-daemon.exe`)가 **순수 엔트리포인트 / Composition Root 역할만** 수행하고 기존 `gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-app`, `gantry-storage`, `gantry-adapters` 계약을 재사용하므로 비즈니스 로직 중복이나 신규 비즈니스 크레이트 생성이 없다.
  - `gantry-cli`는 순수 관리/클라이언트 인터페이스(`gantry engine start|status|stop`)만 담당하여 클라이언트와 데몬 서버의 프로세스 경계·업그레이드/작업 관리자 식별성이 명확하다.
- Disadvantages:
  - Workspace에 얇은 바이너리 패키지 `apps/daemon`이 추가되며, CLI/Desktop 배포 패키지에서 `gantry-daemon.exe` 실행 파일 동반 배치 및 버전 일치 관리가 필요하다.
- Risks:
  - Tauri sidecar 및 CLI auto-spawn이 동일 `gantry-daemon.exe` 바이너리를 안정적으로 탐색·기동하도록 명확한 바이너리 경로 해석 규약이 필요하다.

### Option B — CLI 바이너리 내부에 데몬 서버 진입점 겸용 (`apps/cli`의 `gantry engine serve`)
- Advantages:
  - Workspace 패키지 수를 늘리지 않고 단일 CLI 바이너리 배포를 유지한다.
- Disadvantages:
  - CLI 바이너리가 클라이언트와 상주 서버 구현을 동시에 소유해 역할 경계가 흐려지고, Windows PE 파일 잠금·작업 관리자 프로세스 식별(`gantry.exe` 혼재) 및 Tauri sidecar 결합이 불편하다.
- Risks:
  - `OQ-M05-01` 사용자 검토에서 역할 분리의 명확성을 위해 기각됨.

### Option C — Windows Service (`SCM` 시스템 서비스) 또는 전역 단일 사용자 데몬
- Advantages:
  - Windows Service는 로그오프 후에도 SCM이 상주시킬 수 있고, 전역 단일 데몬은 프로필 계산이 단순하다.
- Disadvantages:
  - Windows Service는 관리자 UAC 승격, Session 0 격리, 사용자 `%LOCALAPPDATA%`/Git/Credential Manager(Mission 06) 컨텍스트 불일치 문제가 심각하다.
  - 전역 단일 데몬만 허용하면 `--db`/`--profile` 기반 격리 실행이 불가능하다.
- Risks:
  - 권한 상승 공격 표면 확대(`mission.md` §3.1 원칙 위배) 및 테스트/프로필 격리 붕괴.

### 비교 평가 매트릭스

| 평가 기준 | Option A (DB/Profile 단위 User Daemon + 별도 얇은 `apps/daemon`) | Option B (`apps/cli` 내 `gantry engine serve` 겸용) | Option C (Windows Service / 전역 단일) |
|---|---|---|---|
| **권한 최소화 (Least Privilege)** | **높음** (현재 사용자 권한) | 높음 | 낮음 (Windows Service UAC/Session 0) |
| **CLI vs Daemon 역할 분리** | **명확** (`gantry-cli` 관리 / `gantry-daemon` 서버) | 혼재 (`gantry.exe` 겸용) | 혼재 또는 과권한 |
| **비즈니스 로직 크레이트 무증가** | **준수** (`apps/daemon` 엔트리포인트 전용) | 준수 | 미정 |
| **다중 프로젝트 공유 / `--db` 격리** | **완벽 지원** (`profile_hash` 격리) | 완벽 지원 | 격리 불가(전역 단일) |
| **프로세스 식별 / Sidecar 관리** | **직관적** (`gantry-daemon.exe`) | 불명확 | 복잡 |

## Decision

**Option A — Canonical DB/Profile Identity 기반 Per-User Background Local Daemon (`apps/daemon` / `gantry-daemon`)** 모델을 채택한다 (`OQ-M05-01` 승인).

### 1. 인스턴스 정체성(Instance Identity) 및 프로필 격리 규칙
1. **경로 해석 우선순위 보존**: 기존 `LocalPathsAdapter::resolve_database_path`(`crates/gantry-adapters/src/lib.rs`)의 우선순위를 그대로 유지하고, 선택적 `--profile <NAME>` 플래그를 상위 별칭(profile dir = `%LOCALAPPDATA%\gantry\profiles\<name>\runtime.db`)으로 추가한다.
   - 해석 순서: `--db <PATH>` > `--profile <NAME>` > `GANTRY_DB_PATH` > OS 기본 경로(`%LOCALAPPDATA%\gantry\runtime.db`).
   - 프로필 이름 허용 문자: `^[a-z0-9][a-z0-9_-]{0,31}$` (경로 탐색 문자 `/`, `\`, `..`, 예약 Windows 디바이스명 차단).
2. **정규화 및 해시 식별자 (`profile_hash`)**:
   - DB 파일 부모 디렉터리 및 파일명을 Windows 정규 절대 경로(대소문자/슬래시/`\\?\` 접두사/심볼릭 링크 정규화, 미생성 DB는 정규화된 부모 경로 + 소문자 파일명 조합)로 변환한다.
   - 현재 Windows 사용자 SID와 정규화된 DB 경로를 결합해 `profile_hash = hex(SHA-256(user_sid + "\0" + canonical_db_path))[0..16]`를 산출한다.
3. **공유 및 격리 의미론**:
   - 동일 사용자가 여러 프로젝트를 등록하고 같은 `runtime.db`를 바라볼 때, 프로젝트 수와 무관하게 **정확히 하나의 `gantry-daemon` 인스턴스**가 모든 프로젝트와 CLI·Tauri 창을 서비스한다.
   - 사용자가 `--db custom.db` 또는 `--profile staging`을 지정하면 별도 `profile_hash`가 생성되어 완전히 격리된 데몬·Named Pipe·Lock 공간으로 동작한다.

### 2. 프로세스 권한 및 패키지 배치 (`OQ-M05-01` 반영)
- **권한 모델**: 현재 로그인한 Windows 사용자의 일반 권한 백그라운드 프로세스(No Elevation, No Windows Service). 자동 기동 시 콘솔 창 깜빡임을 막기 위해 `CREATE_NO_WINDOW | DETACHED_PROCESS` 플래그로 기동한다.
- **패키징 구조 (`apps/daemon` / `gantry-daemon`)**:
  - 별도의 얇은 Workspace 바이너리 패키지 `apps/daemon`(바이너리명 `gantry-daemon`, Windows `gantry-daemon.exe`)을 둔다.
  - `apps/daemon`은 **순수 애플리케이션 엔트리포인트 및 Composition Root 전용**이며, 어떠한 도메인·애플리케이션·스토리지·런타임 비즈니스 로직도 중복 구현하거나 새 비즈니스 로직 크레이트를 생성하지 않는다. 기존 `gantry-domain`, `gantry-harness`, `gantry-graph`, `gantry-loop`, `gantry-app`, `gantry-storage`, `gantry-adapters` 계약만 조합한다.
  - 전송 중립 IPC 계약(`IpcRequestEnvelope`, `IpcResponseEnvelope`, `IpcEventEnvelope`, `IpcTransport` trait, `LocalIpcClient`, `LocalIpcServer`)은 `gantry-app::ipc`에, Windows Named Pipe / OS Mutex 구현은 `gantry-adapters::ipc`에 배치한다.
  - `apps/cli` (`gantry-cli`)는 관리 및 클라이언트 인터페이스(`gantry engine start|status|stop`)로만 동작하며 데몬 서버 구현을 소유하지 않는다. Desktop Tauri 번들은 sidecar 또는 동일 설치 디렉터리의 `gantry-daemon.exe`를 탐색해 기동한다.

### 3. 이중 계층 싱글톤 소유권(Dual-Layer Singleton Ownership)
데몬이 오직 1개만 권한을 행사하도록 OS 계층과 DB 계층을 결합한다.
1. **OS 계층 1차 상호 배제**:
   - Windows Named Mutex `Local\GantryEngine-{profile_hash}`를 생성(`CreateMutexW`)하고 `ERROR_ALREADY_EXISTS` 여부를 검사한다.
   - 동일 프로필 런타임 디렉터리 내 `engine-{profile_hash}.lock` 파일에 비공유 배타 락(`LockFileEx`)을 유지한다.
   - 프로세스가 `TerminateProcess` / `taskkill /F` / 전원 차단으로 강제 종료되면 Windows 커널이 즉시 Mutex와 파일 락 핸들을 자동 회수한다.
2. **DB 계층 2차 펜싱 임대 (`REV-05` 완성)**:
   - SQLite `execution_locks` 테이블의 예약 키 `system:engine:singleton`을 획득한다.
   - `owner_id = "daemon:{instance_id}:pid:{pid}"`, `ttl_secs = 30`, 주기적 하트비트 갱신 `10s`, 단조 증가 `fencing_token`으로 보호한다.
   - 이전 데몬의 `system:engine:singleton` 레코드가 존재할 경우, TTL 만료 여부 **및** 기록된 이전 `pid`/OS Mutex 비활성 확인을 모두 통과해야만 복구 및 인수(Takeover)를 허용한다. 불확실하면 Fail-Closed로 기동을 거부한다.
3. **런타임 디스커버리 파일 (`engine-{profile_hash}.runtime.json`)**:
   - OS Mutex, DB Singleton 임대, 9단계 복구 스캔, Named Pipe 바인딩이 모두 성공한 뒤에만 임시 파일 기록 + `fsync` + 원자적 rename으로 게시한다.
   - 포함 필드: `schema_version`, `instance_id`, `pid`, `started_at`, `protocol_version`, `pipe_name`, `db_path_sha256`, `token_file_name`, `mode` (`explicit` | `auto`), `executable_sha256`(선택 검증용).
   - 절대 포함 금지: API Key, `session_token` 평문, 사용자 비밀, 임의 프로젝트 내부 내용.

## Positive Consequences

- 동일 `runtime.db`를 공유하는 복수 CLI 프로세스와 다중 Tauri 창이 단 하나의 `gantry-daemon` 인스턴스를 통해 일관된 상태와 실시간 이벤트를 공유한다.
- `--db` / `--profile` 별 완벽한 `profile_hash` 격리로 개발/테스트/운영 DB 간 우발적 간섭이나 파이프 충돌이 원천 차단된다.
- CLI 관리 클라이언트(`gantry.exe`)와 데몬 서버(`gantry-daemon.exe`) 프로세스가 깔끔히 분리되면서도 비즈니스 로직 크레이트 증식 없이 기존 계약을 재사용한다.
- OS 커널(Named Mutex + `LockFileEx`) + DB `system:engine:singleton` + Fencing Token 이중 보호로 동시 기동 경합(Race)과 좀비 Split-Brain을 모두 방지한다.

## Negative Consequences

- Workspace에 바이너리 패키지 `apps/daemon`이 추가되며, Tauri 배포 번들 및 CLI 설치 경로에 `gantry-daemon.exe` 동반 배포·경로 탐색 규약을 관리해야 한다.
- Windows 환경에서 `gantry-daemon.exe` 실행 중 바이너리를 업그레이드할 때 파일 잠금 해제를 위해 `gantry engine stop --drain` 정상 종료가 선행되어야 한다.

## Risks and Mitigations

- **Security & Failure Implications**:
  - *동시 자동 기동 경합(Simultaneous Auto-Spawn Race)*: CLI와 Desktop이 동시에 데몬 부재를 감지해 `gantry-daemon.exe`를 기동해도, Windows Named Mutex(`Local\GantryEngine-{profile_hash}`)를 먼저 점유한 1개 프로세스만 서버로 진행하고 패배한 프로세스는 즉시 종료하며 클라이언트는 승자의 `Ready` 대기를 거쳐 `LocalIpcClient`로 접속한다.
  - *Stale `runtime.json` 오탐*: 이전 크래시로 남은 `runtime.json`은 `EngineHealth` 파이프 핑, OS PID 생존 확인, Named Mutex 점유 가능성 3단계 검증으로 판별하며, 생존 확인 불가 시 Stale 파일로 간주해 안전 정리한다.
- **Compatibility & Migration Implications**:
  - 기존 CLI `--db` 및 `GANTRY_DB_PATH` 인자는 동일하게 동작하며, CLI와 Desktop의 내부 `PlatformApi` 바인딩만 `PlatformApp` 직접 생성에서 `LocalIpcClient`(+ 필요 시 `gantry-daemon` 자동 기동)로 전환된다.
  - `crates/gantry-storage/tests/*`의 통합 테스트는 격리된 임시 디렉터리 DB에서 인프로세스 `PlatformApp`을 계속 사용할 수 있다(단, 데몬 활성 DB와의 혼합은 `system:engine:singleton`으로 차단).
- **Acceptance Criteria (별도 승인 후 Phase B 구현 시)**:
  1. `apps/daemon` 패키지가 비즈니스 로직 크레이트 신설 없이 순수 Composition Root로 동작하고, CLI(`gantry-cli`)가 데몬 서버 루프를 소유하지 않음을 검증한다.
  2. 동일 DB 경로에 대해 CLI 2개와 Desktop 1개를 동시에 실행/기동해도 1개의 `gantry-daemon` 인스턴스만 생성되고 모두 동일한 `instance_id`에 연결됨을 검증한다.
  3. 두 클라이언트 프로세스가 동시에 데몬 자동 기동을 트리거해도 `system:engine:singleton`의 `fencing_token` 충돌이나 DB 손상 없이 정확히 1개 데몬만 생존한다.
  4. 서로 다른 `--db` 경로 두 개를 지정하면 각기 독립된 `profile_hash`, Named Pipe, Lock을 가진 `gantry-daemon` 2개가 충돌 없이 공존한다.
- **Explicit Deferred Items**:
  - Linux/macOS용 Unix Domain Socket (`$XDG_RUNTIME_DIR`) 실구현 및 systemd/launchd 통합 (Phase B 이후 크로스 플랫폼 확장).
  - 원격 네트워크 실행 노드 지원 (`RemoteGrpcClient` / TLS 상호 인증 등 별도 미래 ADR 필요).

## Future Considerations

- 향후 Windows 설치형 인스톨러에서 바이너리 교체를 자동화할 경우 `gantry engine upgrade` 서브커맨드가 `Draining` → 파이프 대기 → `gantry-daemon.exe` 교체 → 재기동을 오케스트레이션할 수 있다.

## Evidence and References

- `docs/missions/MISSION-05/mission.md` §§1, 2, 3.1, 4.2, 5, 6
- `docs/missions/MISSION-05/phase-a-approval.md` (`OQ-M05-01`, §2)
- `docs/decisions/ADR-0003-engine-process-model.md`
- `docs/history/MISSION-00/approval-record.md` (`REV-05`, `OD-002`)
- `Cargo.toml`, `crates/gantry-adapters/src/lib.rs`, `apps/cli/src/main.rs`, `apps/desktop/src-tauri/src/lib.rs`
