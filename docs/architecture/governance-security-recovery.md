# Engineering Platform — Governance, Security & Recovery Architecture

- Document ID: EP-ARCH-005
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0002`, `ADR-0003`, `ADR-0004`, `ADR-0005`

---

## 1. 보안 및 거버넌스 기본 철학

AI Agent와 자동화 Tool이 로컬 프로젝트 파일과 개발 도구를 다루는 환경에서 **"프롬프트 지시만 믿지 않고, 모든 경계에서 Rust Core가 결정론적으로 검증·통제한다"** 는 원칙(Defense-in-Depth)을 적용한다.

---

## 2. Path Policy 및 파일 시스템 경계 통제

모든 파일 읽기·쓰기·삭제 요청은 `gantry-adapters::fs` 실행 전 `gantry-domain`의 `PathPolicyEvaluator`를 반드시 통과해야 한다.

| 통제 계층 | 메커니즘 |
|---|---|
| **경로 정규화 (Canonicalization)** | 상대 경로, `..` traversal, Windows UNC/예약 경로, 심볼릭 링크(Symlink)를 실제 물리 경로로 해석한 뒤 워크스페이스 루트 소속 여부를 판정. 루트 탈출 시 즉시 `PolicyViolation` 차단 |
| **3단계 경로 등급** | 1) `AllowedWrite` (명시적 허용 범위)<br>2) `Protected` (Harness 핵심 정책, Charter, Lockfile, CI 설정, `.env` 등 — 명시적 승인 없이는 쓰기 금지)<br>3) `Forbidden` (`.git/objects`, OS 시스템 경로, 자격증명 파일, 비밀 키 저장소 — 읽기/쓰기 전면 차단) |
| **Actor별 차등 정책** | Agent 노드와 AI Change Proposal은 기본 최소 권한(`ReadOnly` 또는 Plan 범위 제한)을 가지며, Protected 경로 변경은 반드시 `ApprovalGate`를 거쳐야 한다 |

---

## 3. 실행 권한 및 Tool / Agent Permission 모델

1. **능력 기반 권한 (Capability-Based Scopes)**:
   - 모든 Graph Run과 Mission은 시작 시 `PermissionScope { allowed_tools[], allowed_path_globs[], network_policy, max_exec_time, allow_process_spawn }`를 부여받는다.
   - 하위 노드나 서브그래프는 부모 스코프보다 **더 넓은 권한을 획득할 수 없다**(Privilege Escalation 금지).
2. **Tool 부작용 등급 통제**:
   - `ReadOnly`: 자동 허용(경로 정책 준수 조건).
   - `WorkspaceWrite`: 허용 경로 내에서는 정책에 따라 실행하되, 보호 경로 또는 Harness 파일 변경 시 Approval Gate 필수.
   - `ProcessExec`: 허용된 명령 템플릿(Allowlist + 인자 스키마 검증, 쉘 메타문자 인젝션 차단)과 Timeout/작업 디렉터리 제한 적용.
   - `ExternalNetwork`: 기본 차단. 명시적으로 등록된 LLM Provider Adapter 또는 승인된 Tool만 허용.
3. **Agent 권한 제한**:
   - Agent는 직접 파일 I/O나 쉘 실행 권한을 갖지 않는다. 오직 선언된 Tool 호출 요청 또는 구조화된 `ChangePlan` 산출물만 생성하며, 실제 실행은 Rust Core의 Policy/Approval 검증 후 수행된다.

---

## 4. Approval Scope와 불변 승인 기록

승인은 단순한 Boolean 플래그(`approved = true`)가 아니라 **암호학적 해시로 대상과 시점이 고정된 불변 레코드**다.

- **Approval Request 바인딩 항목**:
  - `approval_id`, `subject_type` (`HarnessChangeRequest` | `GraphApprovalGate` | `ProtectedWrite`)
  - `bound_plan_hash`: 변경 계획 또는 실행 명세의 정규화(Canonical JSON) SHA-256 해시
  - `pre_image_hashes`: 대상 파일 각각의 승인 요청 시점 SHA-256 해시 맵
  - `scope_summary`: 영향 파일 목록, 도구 목록, 정책 예외 사유
  - `expires_at`: 승인 유효 만료 시각(오래된 승인 재사용 방지)
- **불변 승인 결정 (`approval_decisions`)**:
  - 승인(`Approved`) 또는 거부(`Rejected`) 시 `actor`, `rationale`, `decided_at`, `bound_hash`를 Append-Only로 기록한다. 기존 결정 레코드는 `UPDATE`/`DELETE` 하지 않는다.
- **적용 시점 재검증 (TOCTOU 방어)**:
  - `Apply` 실행 직전에 대상 파일의 현재 디스크 해시가 `pre_image_hashes`와 일치하는지, 승인된 `bound_plan_hash`가 변경되지 않았는지, 만료되지 않았는지 재검증한다. 하나라도 불일치하면 `StaleHashConflict`로 즉시 중단하고 재검토/재승인을 요구한다.

---

## 5. 파일 무결성 및 원자적 적용 (Atomic Apply)

멀티 파일 변경(예: Harness Manifest + Skill + Policy 동시 수정)이 부분 적용(Partial Write)되어 저장소가 깨지는 문제를 방지한다.

1. **사전 검증**: Execution Lock 획득 → Approval/Pre-image SHA-256 검증 → 대상 디렉터리 쓰기 가능 확인.
2. **Staging & Write-Ahead Journal**:
   - 변경 전 원본 파일 스냅샷(또는 해시 + 롤백 백업)을 스테이징 영역에 확보하고, `execution_journal`에 `ApplyIntent` 레코드를 기록한다.
   - 각 변경 내용을 동일 파일시스템 내 임시 파일(`.ep-tmp-<uuid>`)에 기록하고 `fsync` 수행.
3. **원자적 교체 (Atomic Rename)**:
   - 스테이징 검증이 완료된 임시 파일들을 대상 경로로 원자적 교체(`rename`/`replace`)한다.
4. **사후 검증 및 롤백**:
   - 모든 파일의 Post-image SHA-256을 검증하고 `ApplyCommitted`를 Journal과 Audit에 기록한다.
   - 중간 파일 교체 중 I/O 오류가 발생하면 `ApplyRollbackStarted`를 기록하고 스테이징된 원본 스냅샷으로 역순 복원한 뒤 `ApplyRolledBack`을 기록한다.

---

## 6. Execution Lock, Journal, Checkpoint, Idempotency & Recovery

### 6.1 Execution Lock (Lease + Fencing Token)
- 자원 단위 키(`project:<id>:harness`, `project:<id>:workspace`, `run:<run_id>`)로 SQLite `execution_locks` 테이블에 임대 락을 획득한다.
- 모든 락은 `owner_id`(프로세스/클라이언트 식별자), `fencing_token`(단조 증가 정수), `heartbeat_at`, `expires_at`(예: TTL 30초, 10초마다 갱신)을 가진다.
- 모든 중요 상태 쓰기와 파일 적용 시 현재 `fencing_token`을 검증하여, 네트워크/프로세스 일시 정지 후 깨어난 좀비 워커의 뒤늦은 쓰기(Split-Brain Write)를 차단한다.

### 6.2 Stale Execution Detection (비정상 종료 실행 감지)
- 플랫폼 기동 시 또는 주기적 Health Sweep에서 `status IN ('Running', 'Cancelling', 'Applying')`이면서 연결된 `execution_locks.expires_at < now()`이거나 소유 프로세스가 소멸한 실행을 `Interrupted (Stale)`로 탐지한다.
- 탐지 즉시 자동으로 임의 재실행하지 않고(부작용 방지), 먼저 안전하게 `RecoveryRequiredDetected` 이벤트를 발행하며 결정론적 복구 정책(자동 안전 롤백 vs 사용자 확인 후 재개)에 따라 처리한다.

### 6.3 Execution Journal & Checkpoint
- **Execution Journal**: 모든 상태 전이, 노드 시작/종료, Tool 호출 의도/결과, 파일 적용 의도/커밋을 `prev_hash` 해시 체인 형태로 Append-Only 기록한다.
- **Checkpoint**: 노드 실행 완료 및 Loop Phase 전환마다 직렬화된 실행 컨텍스트 + `journal_seq` + `state_digest`를 저장한다.

### 6.4 Idempotency (멱등성 보장)
- 외부 Command는 `idempotency_key`를 `idempotency_keys` 테이블에 저장하여 동일 요청 재전송 시 중복 실행 없이 기존 결과를 반환한다.
- Tool은 `Idempotent`와 `NonIdempotent`로 분류한다. 장애 복구 시 마지막 Journal이 `ToolStarted` 상태이고 `ToolCompleted`가 누락된 경우:
  - `Idempotent` Tool(예: Validator, 린터, 읽기 조회)은 안전하게 재실행한다.
  - `NonIdempotent` Tool(예: 외부 API 쓰기, 비멱등 스크립트)은 자동 재실행하지 않고 `ManualInterventionRequired` 상태로 전환해 운영자 확인을 요구한다.

### 6.5 Diagram 10 — Execution Recovery Flow

```mermaid
flowchart TD
    Start["Engine Startup / Recovery Scan / User RecoverRun"] --> Scan["Scan Active Runs & Pending Apply Intents in SQLite"]
    Scan --> CheckLease{"Lease Expired or\nOwner Process Dead?"}
    CheckLease -->|"No (Healthy Active Run)"| KeepRunning["Do Not Interfere (Active Run)"]
    CheckLease -->|"Yes (Stale Execution)"| AcquireRecLock["Acquire New Lease\n(Increment Fencing Token)"]
    AcquireRecLock --> InspectJournal["Inspect Tail of Execution Journal\n& Last Valid Checkpoint"]

    InspectJournal --> PendingApply{"Uncommitted File\nApplyIntent Found?"}
    PendingApply -->|"Yes"| VerifyFiles["Compare Disk SHA-256 vs\nPre/Post Image Hashes"]
    VerifyFiles -->|"All Post-Images Match"| MarkCommit["Record ApplyCommitted\n& Reindex Harness"]
    VerifyFiles -->|"Partial / Pre-Image"| RollbackFiles["Restore Staged Pre-Images\n& Record ApplyRolledBack"]
    RollbackFiles --> Audit1["Write Recovery Audit Event"]
    MarkCommit --> Audit1

    PendingApply -->|"No"| InspectNode{"In-Flight Node\nWithout Completion?"}
    InspectNode -->|"No (Clean Boundary)"| ResumeOption["Mark Recoverable\n(Resume from Checkpoint)"]
    InspectNode -->|"Yes"| CheckIdemp{"Tool/Node Marked\nIdempotent?"}
    CheckIdemp -->|"Yes"| RetryNode["Re-queue Node from\nLast Checkpoint"]
    CheckIdemp -->|"No (Side-Effect Risk)"| Escalate["Set Status: NeedsIntervention\n& Emit RecoveryRequiredDetected"]

    RetryNode --> Audit2["Write Recovery Journal & Audit"]
    ResumeOption --> Audit2
    Escalate --> Audit2
```

---

## 7. Audit Trail 및 Secret Management

### 7.1 불변 감사 추적 (Audit Trail)
- 모든 프로젝트 등록, Harness 변경 제안·검증·승인·적용, Mission/Graph 시작·취소·복구, 정책 거부, 권한 예외 시도는 `audit_events`에 기록된다.
- 각 레코드는 `audit_seq`, `timestamp_utc`, `correlation_id`, `actor`, `action`, `target_ref`, `policy_decision`, `outcome`, `details_digest`를 포함한다.
- `audit_events`는 애플리케이션 계층에서 수정·삭제 API를 제공하지 않는다.

### 7.2 비밀 정보 관리 (Secret Management)
- API Key, 인증 토큰, 비밀번호는 **절대** Harness 설정 파일(Git), SQLite DB, Audit Log, Execution Journal, LLM 프롬프트 로그에 평문 저장하지 않는다.
- 구성 파일에는 `secret_ref: "keychain://ep/openai_api_key"` 또는 `env://OPENAI_API_KEY`와 같은 간접 참조만 기록한다.
- `gantry-adapters::secrets`가 실행 시점에만 OS Keychain(Windows Credential Manager / macOS Keychain / Linux Secret Service) 또는 허용된 환경변수에서 값을 주입하며, 출력 로거와 Journal 직렬화 파이프라인에 **자동 Secret Redaction 필터**를 배치한다.

---

## 8. Tauri Frontend / Backend 신뢰 경계

| 경계 요소 | 신뢰 수준 | 통제 규칙 |
|---|---|---|
| **React + TypeScript WebView (`gantry-desktop/ui`)** | **Untrusted Presentation** | DOM/외부 Markdown/Diff 렌더링 시 XSS 방어 및 엄격한 CSP 적용. 직접 FS/Shell/DB 접근 금지. 승인 버튼 클릭 시에도 백엔드에 `approval_id`와 `bound_plan_hash`를 전달할 뿐 최종 검증은 Rust가 수행 |
| **Tauri Rust Backend (`gantry-desktop/src-tauri`)** | **Trusted Local Bridge** | 허용된 Tauri Command 화이트리스트만 노출. 모든 요청에 `ActorRef::GuiUser` 태그를 부착하여 `gantry-app::PlatformApi`로 위임 |
| **Local IPC Channel (UDS / Named Pipe)** | **Authenticated Local Channel** | 로컬 사용자 전용 파일/파이프 권한(0600 / Current User ACL) + 엔진 기동 시 생성되는 세션 인증 토큰 검증으로 타 사용자/타 프로세스의 무단 IPC 호출 방지 |
