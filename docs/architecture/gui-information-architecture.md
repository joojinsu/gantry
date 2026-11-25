# Engineering Platform — Desktop GUI Information Architecture

- Document ID: EP-ARCH-007
- Mission: MISSION-00
- Status: BASELINE (APPROVED)
- Last Updated: 2026-11-25
- Related ADRs: `ADR-0002`, `ADR-0003`, `ADR-0004`, `ADR-0006`

---

## 1. GUI 설계 원칙 및 기술 위치

Desktop GUI(`apps/gantry-desktop`, 기본 후보: **Tauri 2 + React + TypeScript**)는 CLI의 보조 뷰어가 아니라 **CLI와 동등한 1급 제어 인터페이스**다.

- **Thin Client 원칙**: 모든 검증, Diff 계산, 정책 평가, 상태 전이, 파일 적용은 `gantry-app` Rust 백엔드가 수행하며, React 프론트엔드는 오직 조회(Query), 명령 발행(Command), 실시간 이벤트 반영(Subscription), 시각적 편집 및 검토 경험(UX)에 집중한다.
- **동일 데이터 계약**: Graph Editor가 편집하는 그래프와 Harness Workspace가 편집하는 파일은 CLI가 실행·검증하는 것과 100% 동일한 `GraphDefinition` 및 `Harness` 스키마를 사용한다.
- **안전 우선 UX**: AI 변경의 무음 자동 적용(Silent Auto-Apply)을 금지하며, 보호 경로·검증 오류·Stale Hash 충돌·Engine 연결 상태를 시각적으로 상시 노출한다.

---

## 2. 전역 쉘 및 내비게이션 구조

```text
+----------------------------------------------------------------------------------+
| Top Bar: [Project Switcher v] [Harness Status: Synced/Drift] [Engine: Connected] |
|          [Pending Approvals (2)] [Active Runs (1)]           [Settings / Backup] |
+--------------------+-------------------------------------------------------------+
| Left Rail          | Main Workspace Canvas                                       |
|                    |                                                             |
| 1. Dashboard       |   Context-specific primary view                             |
| 2. Harness         |   (Explorer / Editor / Canvas / Live Monitor / Queue)       |
| 3. Loops & Missions|                                                             |
| 4. Graph Studio    |                                                             |
| 5. Approval Center |                                                             |
| 6. Audit & Recovery|                                                             |
+--------------------+-------------------------------------------------------------+
| Bottom Status Bar: [Last Event Seq #1428] [Active Locks: 1] [CLI Sync Indicator] |
+----------------------------------------------------------------------------------+
```

### 2.1 전역 상태 표시기
- **Project Switcher**: 등록된 프로젝트 전환, 어댑터 프로필 배지(예: Rust + SQLite), Harness 드리프트 경고 표시.
- **Engine Connection Banner**: `Embedded` / `Local Engine Connected` / `Reconnecting (Catch-up from seq #N)` 상태를 명확히 표시. 연결 복구 시 커서 기반 자동 재동기화 수행.
- **Pending Approvals Badge**: 승인이 필요한 Harness 변경 요청 또는 Graph `ApprovalGateNode` 건수를 실시간 표시.

---

## 3. 핵심 5대 워크스페이스 상세 설계

### 3.1 Harness Workspace (생성·직접 편집·AI 자연어 변경)

Harness 관리의 중심 화면으로 3-패널 레이아웃을 사용한다.

1. **좌측 — Harness Explorer**:
   - Manifest, Adapters, Skills, Policies, Validators, Reference Docs, Graph Templates를 트리 형태로 탐색.
   - 파일별 보호 등급 배지(`Allowed`, `Protected`, `Forbidden`) 및 Git/인덱스 드리프트 아이콘 표시.
   - 새 Skill/Policy/Validator 생성 마법사(표준 스키마 템플릿 기반 `CreateHarnessArtifact`).
2. **중앙 — Dual Mode Editor (Direct Edit + Structured Form)**:
   - **Form View**: Manifest, Policy, Validator의 핵심 필드(SemVer, Path Rules, Timeout 등)를 스키마 기반 폼으로 안전하게 편집.
   - **Raw Text View**: TOML/YAML/Markdown 직접 편집 + 백엔드 실시간 Schema/Policy 검증 진단 표시.
   - 저장 시 즉시 디스크를 덮어쓰지 않고 `ProposeDirectHarnessEdit` → Diff/Validation 확인 → Apply 흐름을 제공.
3. **우측 — AI Natural-Language Change Assistant & Review Drawer**:
   - **Prompt Composer**: 자연어로 변경 의도 및 대상 범위 입력(`RequestAiHarnessChange`).
   - **Plan & Impact Tab**: AI가 작성한 변경 계획, 영향받는 Skill/Policy/Validator/Graph 목록, 보호 경로 경고 표시.
   - **Diff Tab**: 파일별 Side-by-Side / Unified Diff, Pre-image SHA-256 해시 표시.
   - **Validation Tab**: Schema, SemVer, 의존성, 정책 충돌, Dry-run 결과(`Pass/Warn/Fail`) 표시. 실패 항목이 있으면 **Approve 버튼 비활성화**.
   - **Action Bar**: `Request Revision`, `Reject`, `Approve & Apply` (승인 사유 입력 및 `bound_plan_hash` 확인 모달 포함).

### 3.2 Graph Studio (Graph Editor & Run Inspector)

CLI와 동일한 `GraphDefinition`을 시각적으로 설계하고 실행을 관찰하는 화면.

- **Authoring Mode (편집)**:
  - 노드 팔레트(`AgentNode`, `ToolNode`, `ValidatorNode`, `ApprovalGateNode`, `DecisionNode`, `ParallelJoinNode`, `BoundedLoopNode`).
  - 캔버스 연결(Sequential, Conditional Predicate, Parallel Branch, ErrorFallback) 및 우측 Property Inspector(입출력 JSON Schema, 권한 스코프, Retry/Timeout, `max_iterations` 가드).
  - 실시간 백엔드 정적 검증(`ValidateGraphDefinition`: 비제한 순환, 스키마 불일치, 미등록 Tool, 권한 위반 즉시 표시).
  - **Source Toggle**: 캔버스 뷰와 원본 선언 파일(JSON/YAML) 뷰를 양방향 동기화(CLI와 100% 동일 포맷).
- **Run Inspector Mode (실행 추적)**:
  - 실행 중인 `GraphRun`의 노드 상태(Queued/Running/WaitingApproval/Succeeded/Failed/Cancelled)를 그래프 위에 실시간 오버레이.
  - 노드 클릭 시 실행 시도 횟수, 입력/출력 메타데이터, 스트리밍 Agent 출력, Tool 로그, Checkpoint 시점, 소요 시간 조회.
  - 상단 제어 바: `Run`, `Pause`, `Cancel`, `Resume from Checkpoint`.

### 3.3 Engineering Loop Monitor

Mission과 Task의 전체 엔지니어링 생명주기를 관리하는 화면.

- **Mission List & Kanban/Timeline**: `Requested → Analyzing → Planning → Executing → Validating → Evaluating → Completed/Retrying/Blocked` 상태별 진행 현황.
- **Mission Detail View**:
  - 고정된(Pinned) Harness Snapshot 버전/다이제스트 표시.
  - Task 분해 목록과 각 Task에 연결된 `GraphRun` 바로가기.
  - Validation & Evaluation 결과 요약(통과 기준 충족 여부, 남은 `retry_budget`, 재시도 피드백 히스토리).
  - CLI에서 시작한 Mission도 동일한 이벤트 스트림으로 실시간 표시 및 제어(`Pause`, `Cancel`, `Retry`, `Resume`).

### 3.4 Approval Center

인간의 의사결정이 필요한 모든 승인 대기 건을 통합 관리하는 거버넌스 화면.

- **통합 대기열**:
  - Harness AI 변경 요청 승인(`HarnessChangeRequest`)
  - Harness 보호 정책 직접 수정 승인
  - Graph 실행 중 `ApprovalGateNode` 정지 건
- **검토 패킷 뷰**:
  - 요청 주체(`actor`), Correlation ID, 대상 프로젝트, 만료 시각(`expires_at`), `bound_plan_hash`.
  - 파일별 Diff, 영향 분석, 사전 검증 리포트, 현재 디스크 해시와의 일치 여부(`Hash Verified` vs `Stale Hash Detected`).
- **결정 액션**:
  - `Approve` / `Reject` 시 사유(`rationale`) 기록(불변 `approval_decisions` 저장).
  - Stale Hash가 감지된 경우 `Approve`를 차단하고 `Refresh Plan & Diff`로 유도한다.

### 3.5 Audit & Recovery Console

운영 안정성, 감사 추적, 장애 복구 및 SQLite 건강 상태를 관리하는 화면.

- **Immutable Audit Log Viewer**: 기간, 프로젝트, Actor(`cli`/`gui`/`agent`), Action, Outcome별 필터링 및 상세 트레이스(`correlation_id` 기준 전체 연관 이벤트 추적).
- **Execution Locks & Active Workers**: 현재 보유 중인 `execution_locks`, 소유자, Fencing Token, Heartbeat 경과 시간, 만료 여부 표시.
- **Stale Run & Recovery Panel**: 비정상 종료로 감지된 `Interrupted` 실행 및 미커밋 `ApplyIntent` 목록 표시. 각 항목별 Journal Tail 확인 후 `Resume from Checkpoint`, `Rollback Staged Apply`, `Mark Failed` 복구 액션 실행.
- **Database Health & Backup**: SQLite WAL 크기, `quick_check`/`integrity_check` 실행, 온디맨드 핫 백업 생성(`CreateDbBackup`).

---

## 4. CLI와 GUI 기능 동등성 매트릭스

| 사용자 작업 | CLI (`gantry-cli`) | Desktop GUI (`gantry-desktop`) | 공유 계약 (`gantry-app`) |
|---|---|---|---|
| 프로젝트 등록 및 Harness 인덱싱 | `project register`, `harness index` | Project Switcher / Harness Workspace | `RegisterProject`, `ReindexProjectHarness` |
| Harness 직접 편집·검증·적용 | `harness edit/validate/apply` | Harness Form/Raw Editor | `ProposeDirectHarnessEdit`, `ValidateChangeRequest`, `ApplyChangeRequest` |
| AI 자연어 Harness 변경 | `harness propose "..."` | AI Change Assistant & Review Drawer | `RequestAiHarnessChange` → `Approve` → `Apply` |
| Graph 작성·검증·실행 | `graph validate`, `graph run` | Graph Studio (Canvas + Inspector) | `SaveGraphDefinition`, `ValidateGraphDefinition`, `StartGraphRun` |
| Mission 생명주기 제어 | `mission start/status/cancel/resume` | Engineering Loop Monitor | `StartMission`, `CancelMission`, `ResumeMission` |
| 승인 처리 | `approval list/inspect/grant/deny` | Approval Center | `GrantApproval`, `DenyApproval` |
| 감사 조회 및 장애 복구 | `audit list`, `recovery scan/run` | Audit & Recovery Console | `QueryAuditEvents`, `InspectStaleExecutions`, `RecoverRun` |
