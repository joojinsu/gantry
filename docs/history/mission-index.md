# Mission History Index

이 문서는 Mission 수행 이력을 빠르게 찾기 위한 색인이다. 완료/중단된 기록을 삭제하거나 과거 행을 덮어쓰지 않는다.

| Mission | 상태 | 완료일 | 핵심 결과 | 보고서 |
|---|---|---|---|---|
| MISSION-00 | PASS | 2026-11-25 | Architecture Charter 수립 (Architecture 9종, ADR 6종, Diagram 10종 완료; Legacy 30~33 UNVERIFIED 명시) | `MISSION-00/final-report.md` |
| MISSION-00-APPROVAL | APPROVED | 2026-11-25 | 아키텍처 최종 검토(`CONDITIONAL PASS`), ADR-0001~0006 `ACCEPTED`, OD-001~005 확정(`gantry-*`/SQLite), REV-04/07 Mission 01 필수 등록, 초기 Git 기준선 커밋 | `MISSION-00/architecture-review.md`, `MISSION-00/approval-record.md` |
| MISSION-01 | BLOCKED | 2026-11-25 | Preflight 중단 — Rust(`rustc`/`cargo`/`rustup`) 및 MSVC C++ Build Tools 미설치(구현 미착수, 기준선 보존) | `MISSION-01/final-report.md` |
| MISSION-01 (Re-run) | PASS | 2026-11-25 | 9개 `gantry-*` Cargo Workspace, Domain 상태기계, `rusqlite` 20-table 마이그레이션(`REV-02/03/04/06/07`), 공유 `PlatformApi` CLI+Tauri 2 쉘 완료(22/22 테스트, clippy/fmt/UI 빌드 통과) | `MISSION-01/final-report.md`, `MISSION-01/implementation-design.md` |
| MISSION-02 | PASS | 2026-11-25 | Project Registry, Harness Core(TOML/MD+YAML), Change Governance(`GrantApproval`/`DenyApproval`), Windows Atomic Apply & 9단계 장애복구(`REV-08`), Governed Rollback(`REV-10`), Migration v2, CLI+Desktop GUI 완료(Rust 34/34 + UI 2/2, clippy/fmt/빌드 통과; 미커밋 대기) | `MISSION-02/final-report.md`, `MISSION-02/implementation-design.md` |
| MISSION-03 | PASS | 2026-11-26 | Graph Runtime(Schema v1, 8단계 컴파일러, ADR-0006 7종 노드, BoundedLoop/병렬/체크포인트/크래시 복구), `REV-09` 안전 표현식 및 예산 초과 `Failed(BudgetExceeded)`, `REV-01` 단일 `ValidatorPort`, Tool Registry, 오프라인 Mock Agent Provider 계약, Migration v3, CLI+Desktop Graph Studio/Catalog 및 `M03-HARDEN-01` 비멱등 Tool 재시도 Fail-Closed 보완 완료(기준선 Rust 47/47 → 사후 Rust 49/49 + UI 4/4, clippy/fmt/빌드 통과; 미커밋 대기) | `MISSION-03/final-report.md`, `MISSION-03/implementation-design.md` |
| MISSION-04 | PASS | 2026-11-26 | Engineering Loop Runtime & Mission/Task Orchestration + Addendum 01 (`gantry-loop`/`gantry-app`, Mission 12상태·Task 9상태 정합성 & `Paused -> Retrying`, 계획 동결/순차 디스패치, `idx_task_attempts_single_active` & F04-01 orphan `GraphRun` Fail-Closed 차단, `REV-01` Loop Validating, Fail-Closed `RetrySafetyAssessment` & `M03-HARDEN-01` 보존, `create_mission`/`create_task` TX 멱등성, Migration v4, CLI `mission`/`task`/`loop` + Tauri 23종 + `LoopWorkspace` 완료; Rust 60/60 + UI 5/5 + 라이브 CLI 스모크 통과; 커밋 `28ad958`) | `MISSION-04/final-report.md`, `MISSION-04/implementation-design.md` |
| MISSION-04 (Addendum 02 & 03) | PASS | 2026-11-26 | Residual Safety Hardening (`RS-01`: 기차감 `Retrying` 재시도 예산 이중 차감 방지; `RS-02` & `RS02-AUDIT-01`: `cancel_mission` `GraphRunLockGuard` 사전순 오름차순 all-or-nothing 선획득·Orphan 취소 전파·Step C 전 재검사 Fail-Closed; `RS-03`: `Requested` Mission 대상 Orphan Recovery 최우선 검사; Rust 67/67 + UI 5/5 + `clippy`/`fmt`/CLI·Desktop 빌드 통과; 미커밋 대기) | `MISSION-04/residual-safety-hardening-report.md` |
| MISSION-05 (Phase A: Design) | APPROVED (PHASE A) | 2026-11-26 | Local Engine Daemon & IPC 아키텍처 설계 승인 반영 완료 — `ADR-0007`~`ADR-0010` `ACCEPTED`, `OQ-M05-01`~`05` 확정(`apps/daemon` `gantry-daemon`, Refuse+30s Drain Abort/`--force-stop` 제외, 15m Idle TTL, `--offline-readonly` 제외, `RS02-AUDIT-01` 3건 Phase B-3 포함; Phase B 구현 미승인·미착수) | `MISSION-05/architecture-design.md`, `MISSION-05/decision-record.md`, `MISSION-05/final-report.md`, `docs/missions/MISSION-05/phase-a-approval.md` |

## 사용 규칙

- Mission 완료/중단 시 새 행을 추가하거나 기존 진행 행의 상태를 최종 상태로 갱신한다.
- 상세한 실행 내용은 각 Mission 폴더의 보고서를 참조한다.
- 이후 Mission은 관련성이 있는 경우에만 과거 상세 보고서를 읽는다.
