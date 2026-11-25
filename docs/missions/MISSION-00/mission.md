# Mission 00 — Engineering Platform Architecture Charter

- Mission ID: MISSION-00
- Status: READY FOR EXECUTION
- Mode: DESIGN + DOCUMENTATION ONLY
- Implementation: PROHIBITED
- Depends On: Project Charter, Work Protocol

## 1. Objective

Rust + SQLite 기반의 통합 Engineering Platform에 대한 아키텍처 기준선을 수립한다. CLI와 Desktop GUI를 함께 제공하고, Project Harness, Engineering Loop, Graph Runtime 및 Agent/Tool 실행 구조를 명확히 정의한다.

이번 Mission은 설계와 문서화만 수행한다. 코드, Workspace, 설정, DB, Migration, 테스트를 구현하지 않는다.

## 2. Required Reading

필수:
- `AGENT_ENTRYPOINT.md`
- `docs/PROJECT_CHARTER.md`
- `docs/WORK_PROTOCOL.md`
- `docs/PROJECT_STATE.md`

선택적 읽기(실제 저장소에 있고 접근 권한이 있을 때만):
- 기존 Python Harness의 Mission 30 Validator 관련 설계/소스
- Mission 31 StateManager, Lock 관련 설계/소스
- Mission 32 Approval 관련 설계/소스
- Mission 33 Gate, Execution Lock, Journal, Recovery 관련 설계/소스
- 프로젝트의 기존 Architecture, AGENTS.md, Coding Convention, DB Schema 문서

접근 불가능한 자료는 기억이나 추측으로 채우지 말고 `UNVERIFIED` 또는 `OPEN ITEM`으로 표시한다.

## 3. Repository Guard

작업 전 실제 저장소 루트와 Git 상태를 확인한다.

- 대상은 신규 Engineering Platform 저장소여야 한다.
- 현재 저장소가 GOAD 애플리케이션 저장소 또는 기존 Python AI Harness 구현 저장소라면 문서 생성도 시작하지 말고 `BLOCKED`로 보고한다. 사용자가 해당 저장소를 새 플랫폼 문서의 보관소로 명시 승인한 경우만 예외다.
- 대상 저장소가 확인되지 않거나 현재 작업 디렉터리가 저장소 루트가 아니면 추측해서 다른 경로에 쓰지 말고 `BLOCKED`로 보고한다.
- 작업 전 `git status --short` 결과를 기록한다. 기존 변경사항은 그대로 보존한다.

## 4. Scope

아키텍처 문서에서 다음 주제를 다룬다.

### 4.1 Product and Core Boundaries

- 제품 비전 및 비목표
- Harness / Loop / Graph의 책임과 상호작용
- Core Domain, Application, Adapter, Infrastructure 경계
- Rust Workspace 및 Crate 경계 제안
- 초기 모듈 분리와 향후 확장 경계

### 4.2 CLI and Desktop GUI

- Rust CLI와 Tauri Desktop의 역할
- CLI와 GUI가 공유할 Application API 계약
- Command / Query / Event 모델
- Long-running Execution, Cancellation, Subscription, Reconnect
- GUI의 Harness Workspace, Graph Editor, Loop Monitor, Approval Center, Audit/Recovery UI
- GUI 자연어 Harness 변경 요청의 Plan → Diff → Validate → Approve → Apply 흐름
- CLI/GUI 동시 실행과 상태 동기화

### 4.3 Execution Model

다음 방식을 비교한다.
- CLI와 Tauri Backend가 동일 Rust Library를 각각 포함
- 독립 Engine Process와 IPC
- Library Core + 선택적 Engine Process Hybrid

동시 실행, SQLite 접근, 이벤트 전달, GUI 종료 후 작업 지속, 장애 복구, 테스트 용이성, 복잡도와 전환 비용으로 비교하고 권장안을 결정한다.

### 4.4 Harness

- Generic Harness와 Project/Language/Framework/Database Adapter
- Skills, Policies, Validators, Reference Documents
- 등록, 버전, 호환성, 의존성, 충돌 검사
- 파일 기반 설정과 Git 버전 관리
- AI 기반 변경 요청의 승인 통제 및 감사

### 4.5 Engineering Loop

- Request → Analysis → Planning → Execution → Validation → Evaluation → Retry/Completion
- Mission/Task 상태와 상태 전이
- 재시도, Timeout, Cancellation, Checkpoint, Resume
- Graph Runtime과의 책임 분리

### 4.6 Graph Runtime / Agent / Tool

- Graph Definition, Node, Edge, Schema, Dependency
- Sequential, Conditional, Parallel 제어 흐름
- Loop, Retry, Timeout, Cancellation, Error Propagation
- Checkpoint, Journal, Resume, Versioning, Trace
- Agent Provider/Model Adapter와 Agent Lifecycle
- Tool Registry, Schema, Permission, Timeout, Audit
- DAG에 국한할지 여부와 제어 흐름 모델의 확장성

### 4.7 Data and Storage

- Configuration Data와 Runtime Data 구분
- 각 데이터의 Source of Truth
- SQLite 스키마 영역과 핵심 Entity/관계
- Migration, Transaction, Foreign Key, WAL, Concurrent Access
- Backup, Restore, Integrity, Retention
- DB와 파일 시스템의 중복 소유권 방지

### 4.8 Governance, Security, Recovery

- Path Policy, Execution Permission, Tool/Agent Permission
- Approval Scope와 불변 승인 기록
- File Integrity, Hash, Atomic Apply
- Execution Lock, Journal, Checkpoint, Recovery
- Idempotency, Stale Execution Detection
- Audit Trail과 Secret Management
- Tauri Frontend/Backend 신뢰 경계

### 4.9 Legacy Design Reuse

기존 Python Harness Mission 30~33의 실제 접근 가능한 근거를 조사해 다음으로 매핑한다.
Legacy Concept → Domain Responsibility → Rust Module → Contract → Migration Priority

코드를 기계적으로 포팅하지 않는다. 보존할 불변성, 재설계할 구현, 추가 검증이 필요한 사항을 구분한다.

## 5. Required Deliverables

다음 9개 문서를 생성한다.

1. `docs/architecture/mission-00-charter.md`
2. `docs/architecture/system-architecture.md`
3. `docs/architecture/component-boundaries.md`
4. `docs/architecture/cli-gui-contract.md`
5. `docs/architecture/domain-and-data-model.md`
6. `docs/architecture/governance-security-recovery.md`
7. `docs/architecture/harness-and-change-management.md`
8. `docs/architecture/gui-information-architecture.md`
9. `docs/architecture/migration-roadmap.md`

다음 6개 ADR을 생성한다.

1. `docs/decisions/ADR-0001-rust-and-sqlite.md`
2. `docs/decisions/ADR-0002-dual-interface-shared-core.md`
3. `docs/decisions/ADR-0003-engine-process-model.md`
4. `docs/decisions/ADR-0004-harness-change-governance.md`
5. `docs/decisions/ADR-0005-configuration-and-runtime-storage.md`
6. `docs/decisions/ADR-0006-graph-execution-model.md`

다음 Mission history를 생성한다.

- `docs/history/MISSION-00/final-report.md`
- `docs/history/MISSION-00/decision-summary.md`
- `docs/history/mission-index.md`에 Mission 00 결과 행 추가
- `docs/PROJECT_STATE.md`의 현재 상태 갱신

총 17개의 Mission 산출 문서와 상태/이력 갱신이 기준이다. 사전 존재 파일이 있으면 덮어쓰지 말고 `BLOCKED`로 보고한다.

## 6. Required Diagrams

관련 문서 안에 Mermaid로 포함한다.

1. System Context
2. Container / Process Architecture
3. Component Dependency
4. CLI / GUI Application Flow
5. Harness Structure
6. Engineering Loop Lifecycle
7. Graph Execution Lifecycle
8. Harness Change Approval Lifecycle
9. SQLite Domain Relationship
10. Execution Recovery Flow

다이어그램은 본문에서 정의한 실제 모듈/계약과 일치해야 한다.

## 7. Decision Quality

각 핵심 결정은 대안, 평가 기준, 장단점, 위험, 선택 근거를 포함한다.

사용자가 지정한 Rust 및 CLI+GUI 방향은 고정 요구사항으로 다룬다. SQLite는 `SqlLife` 표현이 SQLite를 뜻한다는 해석을 확인하고, 확인 불가 시 Open Decision으로 남긴다.

Tauri 2 + React + TypeScript는 기본 후보이나, 관련 선택은 근거와 제약을 ADR에 기록한다.

미래의 Multi-Agent, 신규 Adapter, Tool, Graph Node 확장성을 고려하되, 초기 버전부터 마이크로서비스나 분산 시스템을 당연시하지 않는다.

## 8. Allowed and Prohibited Actions

### Allowed

- 저장소 및 기존 문서 읽기
- 기존 Python Harness 설계 자료 읽기(접근 가능하고 허가된 범위)
- 기술 및 아키텍처 대안 비교
- 아래 지정된 Markdown 문서 생성
- 지정된 Mission history와 Project State 갱신

### Prohibited

- Rust/Python/TypeScript/Java 등 소스 코드 생성 또는 수정
- `Cargo.toml`, lockfile, package manifest, build script 생성/수정
- 테스트 코드 생성 또는 테스트 실행
- 의존성 설치 및 빌드
- SQLite DB 또는 Migration 생성
- GOAD 또는 기존 Python Harness 파일 변경
- 기존 파일 삭제/이동/이름 변경/덮어쓰기
- Git commit, push, reset, checkout, clean, stash 등 기록 또는 작업 트리를 바꾸는 작업
- Mission 01 착수

지정된 문서 산출물 외 파일은 만들지 않는다. 단, 최종 보고서와 index/state 갱신은 Section 5에서 허용한다.

## 9. Required Architecture Review

완료 전에 아래 질문에 각각 PASS / GAP / OPEN으로 답하고 근거를 제시한다.

1. Harness, Loop, Graph의 책임 경계가 중복 없이 정의되었는가?
2. CLI와 GUI가 동일한 Application/Core 계약을 사용하는가?
3. GUI에서 Harness 직접 편집과 AI 자연어 변경 요청 모두 가능한가?
4. AI 변경이 Plan, Diff, Validation, Approval, Apply, Audit로 통제되는가?
5. Graph Editor와 CLI가 같은 Graph Definition 및 Runtime을 사용하는가?
6. SQLite와 파일의 Source of Truth가 명확한가?
7. 동시 실행, 재시작, 장기 작업, 취소, 복구가 다뤄졌는가?
8. Approval, Lock, Journal, Checkpoint, Recovery가 상호 일관적인가?
9. 기존 Python Harness Mission 30~33의 실제 근거가 정확히 매핑되었는가?
10. 초기 버전의 구현 복잡도가 통제되었는가?

## 10. Completion Criteria

다음 조건을 모두 충족하면 PASS다.

- 9개 Architecture 문서와 6개 ADR 작성
- 필수 다이어그램 10종 포함
- Harness / Loop / Graph와 CLI / GUI 계약 정의
- GUI Harness 관리 및 AI 변경 거버넌스 정의
- SQLite와 파일 데이터 소유권 정의
- 실행 프로세스 모델 비교와 권장안 제시
- 보안, 승인, 감사, Lock, Journal, Recovery 계약 정의
- Legacy Python Harness 실제 근거 기반 매핑 또는 미확인 표시
- 자체 정합성 검토 완료
- 소스/설정/DB/테스트 변경 0건
- Mission history와 Project State 갱신

## 11. Stop Conditions

아래 중 하나면 작업을 중단하고 BLOCKED 보고한다.

- 대상 저장소가 확인되지 않음
- GOAD 또는 기존 Python Harness 저장소로 판명
- 지정 산출물 경로에 기존 파일이 존재
- 쓰기 범위가 기존 사용자 변경사항과 충돌
- 필수 자료 부재로 안전한 설계를 확정할 수 없고, 추측이 구조적 결정에 영향을 줌

## 12. Final Report

`docs/history/templates/MISSION-REPORT-TEMPLATE.md` 구조를 사용한다. 최소한 다음을 기록한다.

- 최종 판정 및 근거
- 저장소 경로와 사전 Git 상태
- 생성한 파일 전체 목록과 역할
- 핵심 아키텍처 결정과 관련 ADR
- 주요 Domain/상태 모델
- 기존 Python Harness 계승 및 미확인 항목
- 보안/실행/데이터 위험과 Open Decision
- 10개 검토 항목별 PASS/GAP/OPEN
- 생성/수정/삭제 파일 수
- 사후 Git 상태와 기존 변경사항 보존 여부
- Mission 01 제안과 선행 조건

Mission 00 이후 Mission 01을 자동으로 시작하지 않는다. 최종 보고 후 사용자 승인을 기다린다.

---

**END OF MISSION 00**
