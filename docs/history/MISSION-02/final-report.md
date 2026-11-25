# Mission 02 — 완료 보고서

- Mission ID: `MISSION-02`
- Status: **PASS**
- Start Date: 2026-11-25
- Completion Date: 2026-11-25
- Repository Root: `C:\projects_ai\gantry`
- Working Mode: `IMPLEMENTATION + TESTING + DOCUMENTATION`
- Baseline Commit: `5517914` (`master` tracking `origin/master`, `92e3654` Mission 00 및 `5517914` Mission 01 보존)

---

## 1. Executive Result

**최종 판정: `PASS`**

Gantry Engineering Platform의 **Project Registry, Harness Core, Change Governance, Hash-Bound Approval (`REV-02`), Windows Atomic Apply & Crash Recovery (`REV-08`), Governed Rollback (`REV-10`), CLI 및 Tauri 2 + React Desktop GUI 워크플로**를 공유 Rust Application 계층(`gantry-app`) 위에 구현하고 전체 검증 게이트를 통과했다.

- **Rust 검증**: `cargo fmt --check`, `cargo check --workspace --all-targets`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace` (**34 passed, 0 failed**), `cargo build -p gantry-cli`, `cargo build -p gantry-desktop`, `cargo tree --workspace --depth 1` **전건 Exit Code `0`**.
- **Desktop UI 검증**: `npm --prefix apps/desktop/ui test` (**2 passed, 0 failed**), `npm --prefix apps/desktop/ui run build` (`tsc --noEmit && vite build`) **Exit Code `0`**.
- **수동 GUI 창 시각 검증**: 헤드리스 에이전트 세션 특성상 **미수행 (`NOT PERFORMED`)** — 자동화 UI 테스트, TypeScript 검사, Vite 프로덕션 빌드, Tauri 2 Windows 바이너리 링크 및 `DesktopAppState` 통합 테스트까지만 수행했음을 명확히 구분해 보고한다.
- **Git Commit / Push**: 규칙에 따라 **미수행** (사용자 검토 및 명시적 승인 대기).

---

## 2. Repository, Baseline & Preflight

- **Repository Root**: `C:\projects_ai\gantry` (Gantry 저장소 확인)
- **Baseline / Current `HEAD`**: `5517914` (`master` → `origin/master` `https://github.com/joojinsu/gantry.git`)
- **Preflight 점검 결과**:
  - 1차 시도 시 명세 파일이 `docs/history/MISSION-02/mission.md`에 위치하여 파일 변경 없이 `BLOCKED` 보고 → 사용자가 `docs/missions/MISSION-02/mission.md`로 이동 후 정상 착수.
  - 확인된 툴체인: `rustc 1.100.0`, `cargo 1.100.0`, `rustfmt 1.11.0-stable`, `clippy 0.1.100`, Visual Studio Build Tools 2022, `Node v24.20.0`, `npm 11.19.0`, WebView2 `158.0.4370.33`.
  - Mission 00 (`92e3654`) 및 Mission 01 (`5517914`) 이력·ADR·`migrations/0001_initial_schema.sql` 변경 **0건**.

---

## 3. Project Registry Capabilities & CLI/API Commands

- **기능**: 로컬 프로젝트 등록(경로 정규화, Windows 대소문자 무관 중복 방지, Symlink/Reparse/UNC/비디렉터리 거부), 목록/상세 조회(루트 가용성 표시, 부재 시 레코드 삭제 금지), 메타데이터 수정(루트 경로 불변), 보관(Archive — 이력 보존 및 신규 변경 차단)/재활성화, 안전 Harness 스캔(빌드/테스트 미실행).
- **공유 API**: `register_project`, `list_projects`, `get_project`, `update_project_metadata`, `archive_project`, `reactivate_project`, `scan_project_harness`.
- **CLI**: `gantry project register|list|show|update|archive|reactivate|scan` (`--json` 지원).

---

## 4. Harness Artifact Layout & Parser / Validator Behavior

- **표준 레이아웃**: `<root>/.gantry/{harness.toml, policies/*.toml, validators/*.toml, skills/*.md, docs/*.md, graphs/*.json}` (내부 `.gantry/.gantry-staging/`, `.gantry/.gantry-backups/`는 스캔 및 변경 제안에서 `Forbidden` 차단).
- **파서**:
  - `toml 0.8`: `HarnessManifest`, `PolicyDocument`, `ValidatorDocument` (`schema_version = 1`, `deny_unknown_fields`, line/column 진단, `secret_refs`는 `keychain://` 또는 `env://`만 허용).
  - `serde_yaml 0.9`: Markdown+YAML Frontmatter Skill 및 선택적 Frontmatter ReferenceDoc(본문 바이트 원형 보존).
- **검증기**: 스키마 버전, SemVer, 중복 ID/경로, Skill 상대 참조 존재 여부, 어댑터 프로필 호환성, 정책 규칙 충돌, 변경 제안 시 금지 경로·`protected_paths` 삭제·정책 완화·활성 Validator 비활성화/삭제·`allow_self_approval` 차단.
- **스캔/인덱스 안전성**: 스캔 실패 시 기존 `harness_artifact_index` 및 마지막 정상 `harness_snapshots` 보존.

---

## 5. Change Request, Planner Seam & Approval/Apply Governance

- **자연어 요청 접수 + 정직한 Planner 시임**: `create_harness_change_request`로 자연어 요청 접수, `gantry-harness::ChangePlannerPort` 시임 제공. Mission 02에서는 `Manual` / `Imported` / `RollbackGenerated` 계획을 사용하며 CLI·GUI 모두 계획 출처(`plan_origin`)를 정직하게 표시(AI 생성으로 위장하지 않음).
- **전체 거버넌스 파이프라인**: `Requested → Planned (Diff + plan_hash) → Validating → ValidationFailed | PendingApproval → Approved (GrantApproval) | Rejected (DenyApproval) → Applying → Applied | StaleConflict | RolledBack (+ NeedsIntervention)`. `Drafting` 배제(`REV-06`).
- **해시 바인딩 승인 (`REV-02`)**: `GrantApproval` / `DenyApproval` 단일 명령 사용, `plan_hash` + `pre_image_hashes_json` + 만료 시각 바인딩, 계획 수정 시 기존 승인 자동 무효화, Validation `Fail` 시 승인/적용 차단.

---

## 6. Windows Filesystem Safety, Backup, Journal, Rollback & Recovery (`REV-08`, `REV-10`)

- **안전 적용**: 동일 볼륨 스테이징(`.gantry/.gantry-staging/<change_id>/`), Modify/Delete 바이트-정확 백업(`.gantry/.gantry-backups/<change_id>/`, `sync_all`), Win32 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`, Windows 공유 위반 제한 백오프(최대 5회).
- **한계 명시**: 다중 파일 교체 전체가 OS 수준 단일 원자 연산은 아니므로 `ApplyIntent` + 파일별 `OperationApplied` 해시 체인 저널(`JournalScope::HarnessChange`) + 검증 기반 역순 롤백 + 불확실/외부 변조 시 백업 보존 및 `NeedsIntervention` 에스컬레이션으로 크래시 일관성을 확보했다.
- **Governed Rollback (`CreateRollbackChangeRequest`)**: 적용된 변경의 역연산을 검증된 백업에서 구성해 새로운 `ChangeOrigin::Rollback` 요청으로 생성하고, 일반 검증·`ExplicitGate` 승인·저널·적용·감사 파이프라인을 동일하게 통과한다.

---

## 7. SQLite Migration & Upgrade Results

- **Migration v1 (`0001_initial_schema.sql`)**: 불변 보존(20개 정규 테이블).
- **Migration v2 (`0002_mission_02_harness_governance.sql`)**: 5개 보조 테이블 추가(`project_metadata`, `harness_scan_runs`, `harness_validation_runs`, `change_request_metadata`, `change_request_item_details`).
- **검증**: 신규 DB v1→v2 적용, 멱등 재오픈, **실제 Mission 01 v1 DB 생성 후 v2 업그레이드 및 기존 레코드 보존 테스트(`upgrade_from_mission_01_v1_database_preserves_existing_data_and_applies_v2`) 통과**.

---

## 8. Desktop GUI Screens & Verification Boundary

- **구현 화면 (`apps/desktop/ui/src/App.tsx`)**:
  1. **Projects**: 프로젝트 목록(상태/가용성/스캔/건강도), 등록 폼(중복·오류 표시), 상세 카드(어댑터 능력 및 불투명 `secret_ref` 존재 여부만 표시), 스캔, 보관 확인(이력 보존 안내)/재활성화.
  2. **Harness Workspace**: Overview 카드, 진단 목록(코드/줄/열), 아티팩트 목록, 원문 검사기(HTML 미해석 안전 표시) 및 "Propose Edit as Change Request"(직접 파일 쓰기 없음).
  3. **Change Governance**: 자연어 요청 접수(정직한 Planner 안내), 수동 계획 편집기, Unified Diff 뷰어(`<pre>` 이스케이프), 검증 패널, `GrantApproval`/`DenyApproval` 게이트, Apply 결과, `CreateRollbackChangeRequest`, 복구 후보/실행 및 감사 타임라인.
- **검증 구분**:
  - 자동화 검증 (`vitest run` 2/2, `tsc --noEmit && vite build`, `cargo test -p gantry-desktop`, `cargo build -p gantry-desktop`): **PASS**.
  - 수동 Windows 데스크톱 창 시각 스모크 테스트: **NOT PERFORMED** (헤드리스 세션 한계; 사용자 데스크톱에서 `cargo run -p gantry-desktop`으로 일회용 샘플 프로젝트 대상 확인 가능).

---

## 9. Full Tests & Commands Executed

| # | Command | Exit Code | Result / Count |
|---|---|---|---|
| 1 | `cargo fmt --all -- --check` | `0` | **PASS** (diff 0) |
| 2 | `cargo check --workspace --all-targets` | `0` | **PASS** (9 packages, 0 warnings) |
| 3 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | `0` | **PASS** (0 warnings) |
| 4 | `cargo test --workspace` | `0` | **PASS — 34 passed, 0 failed** (`gantry-domain` 10, `gantry-storage/schema_foundation` 6, `gantry-adapters` 5, `gantry-harness` 5, `gantry-storage/mission_02_governance` 4 [incl. v1→v2 upgrade & all 9 fault-injection points], `gantry-cli` 2, `gantry-app` 1, `gantry-desktop` 1) |
| 5 | `cargo build -p gantry-cli` | `0` | **PASS** |
| 6 | `cargo build -p gantry-desktop` | `0` | **PASS** (Tauri 2 Windows binary linked) |
| 7 | `cargo tree --workspace --depth 1` | `0` | **PASS** (acyclic DAG, zero reverse deps from `gantry-app`) |
| 8 | `npm --prefix apps/desktop/ui test` | `0` | **PASS — 2 passed, 0 failed** (`src/App.test.tsx`) |
| 9 | `npm --prefix apps/desktop/ui run build` | `0` | **PASS** (`tsc --noEmit && vite build`, 3.92s) |
| 10 | Live CLI smoke (`gantry --version`, `--db <TEMP> storage status`, `project list`, `change recovery`) | `0` | **PASS** (WAL, FK=true, 20/20 tables, v1+v2 migrations) |

---

## 10. Files Created / Modified / Deleted

- **Created**: 16개 파일 (`migrations/0002_mission_02_harness_governance.sql`, `crates/gantry-domain/src/models.rs`, `crates/gantry-harness/src/{layout,schema,parser,validator,diff,planner}.rs`, `crates/gantry-adapters/src/fs_adapter.rs`, `crates/gantry-app/src/dto.rs`, `crates/gantry-storage/src/repository.rs`, `crates/gantry-storage/tests/mission_02_governance.rs`, `apps/desktop/ui/src/{api.ts,App.test.tsx}`, `docs/history/MISSION-02/{implementation-design.md,final-report.md}`; 사용자 배치 `docs/missions/MISSION-02/mission.md` 1건 별도 보존)
- **Modified**: 32개 파일 (`Cargo.toml`, `Cargo.lock`, `crates/gantry-domain/src/{ids,lifecycle,lib}.rs`, `crates/gantry-harness/{Cargo.toml,src/lib.rs}`, `crates/gantry-app/{Cargo.toml,src/{error,ports,service,lib}.rs}`, `crates/gantry-adapters/{Cargo.toml,src/lib.rs}`, `crates/gantry-storage/{Cargo.toml,src/{lib,migrations,sqlite}.rs,tests/schema_foundation.rs}`, `apps/cli/{Cargo.toml,src/main.rs,tests/cli_smoke.rs}`, `apps/desktop/src-tauri/{Cargo.toml,src/lib.rs}`, `apps/desktop/ui/{package.json,package-lock.json,vite.config.ts,src/{types.ts,App.tsx,styles.css}}`, `docs/PROJECT_STATE.md`, `docs/history/mission-index.md`)
- **Deleted**: **0개**

---

## 11. `REV-01` ~ `REV-10` Traceability Matrix

| ID | 상태 | 근거 / 대상 Mission |
|---|---|---|
| **REV-02** | **RESOLVED (M01+M02)** | `GrantApproval` / `DenyApproval` 단일 계약 및 CLI(`gantry approval grant/deny`)·GUI(`GrantApproval`/`DenyApproval` 버튼) 매핑 완료 |
| **REV-03** | **RESOLVED (M01)** | `graph_runs.project_id NOT NULL FK`, `task_id NULLABLE FK` 유지 |
| **REV-04** | **RESOLVED (M01+M02)** | 20개 정규 테이블 + `approval_requests` 전용 Nullable FK `CHECK` 유지 및 Mission 02 승인 생성 실사용 검증 |
| **REV-06** | **RESOLVED (M01+M02)** | `Drafting` 배제 유지, `DirectUserCommit` vs `ExplicitGate` 구분 및 감사/승인 기록 실구현·테스트 완료 |
| **REV-07** | **RESOLVED (M01+M02)** | `execution_journal` `HarnessChange` 스코프 실사용(`ApplyIntent`..`NeedsIntervention`) 및 9단계 복구 테스트 완료 |
| **REV-08** | **RESOLVED (M02)** | Windows Create/Modify/Delete 동일 볼륨 스테이징, 백업, `MoveFileExW`, 제한 백오프, 역순 롤백 및 `NeedsIntervention` 완료 |
| **REV-10** | **PARTIALLY RESOLVED (M02) / SPLIT** | `CreateRollbackChangeRequest` 및 Project/Adapter 프로필 조회(불투명 `secret_ref` 표시) 완료; OS Keychain / 전체 Provider Secret 설정 UI는 **Mission 05** 이월 |
| **REV-01** | **DEFERRED** | Loop `Validating` vs `ValidatorNode` `ValidatorPort` 단일 경로 — **Mission 03 / 04** |
| **REV-05** | **DEFERRED** | Embedded / Local Engine 싱글톤 임대(`system:engine:singleton`) 및 핸드오프 — **Mission 05** |
| **REV-09** | **DEFERRED** | `DecisionNode` 안전 조건 표현식 문법 및 `token_budget` 초과 전이 — **Mission 03** |

---

## 12. Security Limitations, Risks & Deferred Work

- **Symlink 테스트 환경 제약**: Windows 비관리자 계정에서는 OS 심볼릭 링크 생성 권한(`SeCreateSymbolicLinkPrivilege`)이 제한될 수 있으나, `LocalFilesystemAdapter`는 `file_type().is_symlink()`과 Windows `FILE_ATTRIBUTE_REPARSE_POINT` 비트를 모두 검사하여 차단하도록 구현했다.
- **`serde_yaml` 유지보수 참고**: `serde_yaml 0.9.34+deprecated`가 사용되었으며 `gantry-harness::parser` 내부에 캡슐화되어 있어 향후 필요 시 인터페이스 변경 없이 대체 가능하다.
- **`npm audit` devDependency 경고**: `vitest`/`jsdom` 개발 의존성 트리에 3건의 audit 경고가 표시되었으며 프로덕션 Tauri/React 번들에는 포함되지 않는다(추후 프론트엔드 의존성 업그레이드 시 정리).
- **이월 범위(미구현 준수)**: Engineering Loop 실행, Graph Runtime 스케줄러/에디터, Agent/LLM Provider Runtime, Tool Runtime, Local Engine IPC 데몬, OS Keychain 비밀 저장소.

---

## 13. Git Commit Status & Next Mission Proposal

- **Git Commit / Push 상태**: **미생성 / 미푸시** — `WORK_PROTOCOL.md` 및 Mission 02 §20에 따라 사용자의 보고서·Diff 검토 및 명시적 승인 후 진행해야 한다.
- **제안 Mission 03 — Graph Runtime, Tool Registry & Agent Provider Contracts**:
  - 선행 조건: 사용자의 Mission 02 완료 보고서·Diff 승인, Mission 02 Git 커밋 승인(선택), 및 **Mission 03 명시적 착수 승인**.
  - 포함 이월 검토 항목: `REV-09` (`DecisionNode` 표현식 문법 및 `token_budget` 전이), `REV-01` (ValidatorPort 통합 준비).

**Mission 03은 시작하지 않고 여기서 중단한다.**
