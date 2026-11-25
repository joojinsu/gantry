# Mission 02 — Implementation Design Record

- Document ID: EP-IMPL-M02-01
- Mission ID: `MISSION-02`
- Date: 2026-11-25
- Baseline Commit: `5517914` (`feat(mission-01): build Rust workspace, core domain, SQLite 20-table storage, and shared CLI/Tauri shells`)
- Architecture Basis: Mission 00 (`ADR-0001`~`ADR-0006` `ACCEPTED`, `OD-001`~`OD-005` `APPROVED`), Mission 01 (`EP-IMPL-M01-01`)

---

## 1. 실제 모듈 및 파일 설계

기존 9개 `gantry-*` Cargo Workspace 구조와 비순환 의존성 방향(`gantry-app`이 `gantry-storage`/`gantry-adapters`/UI에 역의존하지 않음)을 100% 유지하면서 다음 모듈을 확장했다.

- **`crates/gantry-domain/`** (순수 도메인, I/O·DB·UI 무의존)
  - `ids.rs`: `ScanId` (`scn_...`), `ChangeItemId` (`cit_...`) 추가.
  - `models.rs`: `PlanOrigin` (`Manual` / `Imported` / `PlannerAdapter` / `RollbackGenerated`), `ChangeOperationKind`, `ExpectedFileState`, `ProtectionLevel`, `ArtifactKind`, `ValidationStatus`, `DiagnosticSeverity`, `HarnessDiagnostic`, `ItemApplyState`.
  - `lifecycle.rs`: `ChangeRequestStatus` 유지(`Drafting` 배제, `REV-06`), 재계획(`Planned -> Planning/Planned`, `Approved -> Planning/Planned` 시 기존 승인 무효화) 전이 보완.
- **`crates/gantry-harness/`** (순수 파서·검증·Diff·Planner Port, FS/SQLite 무의존)
  - `layout.rs`: 표준 `.gantry/` 디렉터리 레이아웃, 경로 정규화·탈출 차단(`..`, 절대경로, 드라이브 문자, UNC, ADS `:`, Windows 예약 장치명), 리소스 상한(`MAX_ARTIFACT_FILE_BYTES = 1MiB`, `MAX_SCAN_ARTIFACTS = 500`, `MAX_SCAN_DEPTH = 8`, `MAX_PLAN_OPERATIONS = 100`, `MAX_PLAN_TOTAL_BYTES = 4MiB`).
  - `schema.rs` & `parser.rs`: `toml 0.8` 기반 `HarnessManifest`, `PolicyDocument`, `ValidatorDocument` 파서(`#[serde(deny_unknown_fields)]`로 보안 필드 오타 Fail-Closed, line/column 진단), `serde_yaml 0.9` 기반 Markdown+YAML Frontmatter Skill/ReferenceDoc 파서(본문 바이트 원형 보존).
  - `validator.rs`: 전체 Harness 번들 검증(스키마 버전, SemVer, 중복 ID/경로, 상대 참조 무결성, 어댑터 프로필 호환성, 정책 충돌) 및 변경 제안 검증(금지 경로, `protected_paths` 삭제, 정책 파일 삭제/완화, 활성 Validator 비활성화/삭제, `allow_self_approval` 차단).
  - `diff.rs`: 순수 Rust 결정론적 LCS Unified Diff 생성기, 바이너리(NUL/비UTF-8) 탐지, SHA-256 `compute_plan_hash`.
  - `planner.rs`: 향후 Mission 03/04 Agent Runtime용 `ChangePlannerPort` 확장 시임(Seam).
- **`crates/gantry-adapters/`** (안전 로컬 파일시스템 어댑터)
  - `fs_adapter.rs` (`LocalFilesystemAdapter` implementing `HarnessFsPort`): Windows 대소문자 무관 정규화 키(`canonical_root_key`) 및 `\\?\` 접두어 정리, 경로 전 구간 `symlink_metadata` + Windows `FILE_ATTRIBUTE_REPARSE_POINT` 차단, 동일 볼륨 스테이징(`.gantry/.gantry-staging/<change_id>/`), 바이트-정확 백업(`.gantry/.gantry-backups/<change_id>/`), Windows `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` + 공유 위반(`ERROR_SHARING_VIOLATION=32`, `ERROR_LOCK_VIOLATION=33`, `PermissionDenied`) 제한 백오프(최대 5회, 15ms→240ms), 검증 기반 역순 롤백 및 외부 변조 감지 시 `NeedsIntervention` 반환(`REV-08`).
- **`crates/gantry-app/`** (CLI·GUI 공유 Application 계약 및 오케스트레이터)
  - `error.rs`: `AppError` 확장(`ValidationFailed`, `PolicyViolation`, `ApprovalError`, `Conflict`, `Filesystem` 등) 및 결정론적 CLI 종료 코드 매핑(`2`=검증, `3`=정책/승인, `4`=충돌, `1`=운영).
  - `dto.rs` & `ports.rs`: Project Registry, Harness Core, Change Governance, `GrantApproval`/`DenyApproval` (`REV-02`), `CreateRollbackChangeRequest` (`REV-10`), `ApplyFaultHook` (9개 장애 주입 지점), `StoragePort`, `HarnessFsPort`.
  - `service.rs` (`PlatformApp`): 모든 유스케이스·실행 락(`project:<id>:harness`)·TOCTOU 재검증·`ApplyIntent`/`OperationApplied`/`ApplyCommitted`/`ApplyRolledBack`/`NeedsIntervention` 저널링·멱등 복구·감사/이벤트 기록 조율.
- **`crates/gantry-storage/`** (SQLite 구현체 + Migration v2)
  - `migrations/0001_initial_schema.sql` **불변 유지**, `migrations/0002_mission_02_harness_governance.sql` 추가.
  - `repository.rs`: `StoragePort` 전체 메서드를 `BEGIN IMMEDIATE` 트랜잭션, `PRAGMA foreign_keys = ON`, WAL 모드로 구현.
- **`apps/cli/` (`gantry-cli`)**: `project`, `harness`, `change`, `approval` 서브커맨드 그룹 및 `--json`, 종료 코드 매핑.
- **`apps/desktop/` (`gantry-desktop` + `ui`)**: 28개 얇은 Tauri 2 Command + `gantry://event` 이벤트 발행(FS/Shell 플러그인 없음), React 19 + TypeScript 3개 워크스페이스(Projects, Harness Workspace, Change Governance & Audit) 및 Vitest UI 테스트.

---

## 2. 표준 온디스크 Harness 레이아웃 및 결정 기록 (§18.1)

Mission 00에서 고정되지 않은 세부 설계 항목 3건의 선택 근거를 아래에 기록한다(기존 `ADR-0001`~`ADR-0006`은 수정하지 않음).

| 결정 항목 | 선택안 | 검토 대안 | 선택 근거 및 위험 완화 |
|---|---|---|---|
| **표준 온디스크 Harness 레이아웃** | `<root>/.gantry/{harness.toml, policies/*.toml, validators/*.toml, skills/*.md, docs/*.md, graphs/*.json}` + 내부 전용 `.gantry/.gantry-staging/`, `.gantry/.gantry-backups/` | 루트 분산 파일 또는 사용자 자유 경로만 허용 | 단일 `.gantry/` 하위로 결정론적 스캔·경로 정책·동일 볼륨 스테이징이 간결해짐. 내부 스테이징/백업 디렉터리는 `is_forbidden_relative_path`로 스캔 및 변경 제안에서 완전 차단. |
| **파서·Diff 크레이트 선정** | `toml 0.8`, `serde_yaml 0.9`, 순수 Rust LCS Unified Diff | 외부 `similar`/`yaml-rust2` 추가 | `toml 0.8`은 기존 `Cargo.lock`에 이미 존재하며 `span()` 기반 줄/열 진단 제공. `serde_yaml`은 Frontmatter 역직렬화 성숙도가 높고, 순수 Rust LCS Diff는 의존성 최소화·100% 결정론적 출력을 보장(향후 `serde_yaml` 유지보수 필요 시 `serde_yml`로 파서 경계 내 교체 가능). |
| **Windows 파일 교체 전략 (`REV-08`)** | 동일 볼륨 임시 파일 + `sync_all()` + Win32 `MoveFileExW(MOVEFILE_REPLACE_EXISTING \| MOVEFILE_WRITE_THROUGH)` + 제한 백오프(최대 5회) | `remove_file` 후 `rename` | Windows `std::fs::rename`은 대상 파일 존재 시 실패하며 `remove+rename`은 중간 크래시 윈도우가 남음. `MoveFileExW`는 이미 워크스페이스에 포함된 `windows-sys 0.61`을 활용해 NTFS 단일 커널 교체와 write-through를 보장하며, 백신/에디터 공유 위반 시 제한 백오프로 복구하거나 안전 중단함. |

---

## 3. SQLite Migration v2 및 Source-of-Truth 매핑

`migrations/0001_initial_schema.sql`(20개 정규 테이블)은 단 1바이트도 수정하지 않았다. `migrations/0002_mission_02_harness_governance.sql`은 다음 5개 보조 메타데이터 테이블만 추가한다.

| 테이블 (v2 추가) | 소유 도메인 | 목적 및 불변성 |
|---|---|---|
| `project_metadata` | Project Registry | `canonical_root_key UNIQUE`(Windows 대소문자/구분자 정규화 중복 방지), `display_root_path`, `adapter_capabilities_json`, 최근 스캔/스냅샷 포인터 |
| `harness_scan_runs` | Harness Scan | 스캔 이력 불변 기록(스캔 실패 시 기존 `harness_artifact_index` 보존) |
| `harness_validation_runs` | Harness Validation | 프로젝트 Baseline/Scan 검증 보고서(`0001`의 `validation_reports`는 `change_id XOR run_id` CHECK 제약이 있어 Change 검증 전용으로 재사용) |
| `change_request_metadata` | Change Governance | `plan_origin`(`Manual`/`Imported`/`PlannerAdapter`/`RollbackGenerated`), `plan_version`, `validation_report_id`, `rollback_source_change_id`, `requires_intervention`, `intervention_reason` |
| `change_request_item_details` | Change Governance / Apply | `seq_order`, `expected_state`, `rationale`, `old/new_size_bytes`, `staged_rel_path`, `backup_rel_path`, `apply_state` (파일 본문 바이트는 SQLite가 아닌 파일시스템에 보관하여 이중 SoT 방지) |

- **Harness Snapshot 의미론 (§5.5)**: `harness_snapshots`는 특정 스캔 시점의 불변 인덱스 버전 및 전체 정규화 `(relative_path, sha256)` 다이제스트(`content_digest`) 기록이다. 전체 복원용 풀 백업이 아니며, 실제 롤백용 바이트-정확 백업은 Apply 시점 `.gantry/.gantry-backups/<change_id>/`에 기록·해시 검증된다.

---

## 4. Windows Atomic Apply, 9단계 장애 복구 및 Rollback 설계

1. **Apply 사전 검증(Fail-Closed)**: 프로젝트 Active 여부, `Approved` 상태, 미만료·`plan_hash` 일치 승인 레코드, 기존 `ApplyIntent`/`ApplyCommitted` 부재, 실행 락(`project:<id>:harness`) 획득, 라이브 디스크 Pre-image SHA-256(TOCTOU) 및 승인 `pre_image_hashes_json` 일치, 전체 Harness 정책 재검증.
2. **다중 파일 트랜잭션 순서**: 스테이징 해시 검증 → Modify/Delete 바이트-정확 백업 생성(`sync_all`) → `ApplyIntent` 저널 기록(`JournalScope::HarnessChange`) → `seq_order` 순 파일별 교체/삭제 및 `OperationApplied` 저널 → `ApplyCommitted` + Harness 재인덱싱 + 감사/이벤트.
3. **실패 및 크래시 복구**:
   - 대상 변이 전 실패(`BeforeStaging`, `AfterStagingNewFile`, `AfterBackupCreation`): 즉시 `RolledBack` 중단.
   - 변이 후 실패(`AfterApplyIntentJournal`, `AfterFirstOperation`, `AfterDestinationReplaceBeforeComplete`, `AfterDeleteBeforeComplete`): 적용된 항목을 역순 롤백하며 대상 파일의 현재 해시가 본 트랜잭션의 `post_image_sha256`과 일치할 때만 복원/삭제한다.
   - 롤백 중 실패 또는 외부 사용자 편집 감지(`DuringReverseRollback`, `DuringRollbackFinalization`): 백업을 절대 삭제하지 않고 `requires_intervention = 1` + `NeedsIntervention` 저널로 에스컬레이션한다.
   - `recover_harness_change`: 멱등 복구(이미 전 항목이 Post-image면 안전 확정, Pre-image면 `RolledBack` 정리, 외부 편집 충돌 시 `NeedsIntervention` 유지).
4. **Governed Rollback (`CreateRollbackChangeRequest`, `REV-10`)**: `Applied` 상태의 원본 변경에서 역연산(`Create↔Delete`, `Modify→백업 원본 바이트`)을 생성하되, 현재 디스크 해시가 원본 적용 결과와 일치하고 백업 SHA-256이 검증될 때만 새 `ChangeOrigin::Rollback` + `PlanOrigin::RollbackGenerated` 요청을 생성한다. 일반 검증과 `ExplicitGate` 승인을 반드시 거친다.

---

## 5. 공유 Application API 및 CLI/GUI 매핑

- **Project**: `register_project`, `list_projects`, `get_project`, `update_project_metadata`, `archive_project`, `reactivate_project`, `scan_project_harness` ↔ `gantry project register|list|show|update|archive|reactivate|scan`
- **Harness**: `get_harness_overview`, `list_harness_artifacts`, `get_harness_artifact`, `validate_harness`, `get_harness_snapshot` ↔ `gantry harness overview|artifacts|artifact|validate|snapshot`
- **Change & Recovery**: `create_harness_change_request`, `list_harness_change_requests`, `get_harness_change_request`, `set_change_plan`, `get_change_plan_diff`, `validate_harness_change_request`, `apply_approved_harness_change`, `create_rollback_change_request`, `get_change_apply_status`, `inspect_harness_recovery`, `recover_harness_change`, `list_audit_events` ↔ `gantry change create|list|show|plan|diff|validate|apply|rollback|status|recovery|recover|audit`
- **Approval (`REV-02`)**: `grant_approval`, `deny_approval` ↔ `gantry approval grant|deny`
- **Desktop GUI**: 동일 `PlatformApi` 메서드를 얇은 Tauri 2 Command로 1:1 노출하며 React UI는 `@tauri-apps/api/core` `invoke`와 `gantry://event` 구독만 사용한다.
