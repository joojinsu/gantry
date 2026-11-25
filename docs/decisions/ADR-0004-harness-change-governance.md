# ADR-0004 — Harness Change Governance (Plan -> Diff -> Validate -> Approve -> Atomic Apply -> Audit)

- Status: ACCEPTED
- Date: 2026-11-25
- Decision Owner: User
- Related Missions: MISSION-00
- Supersedes: None
- Superseded By: None

## Context

Engineering Platform은 GUI와 CLI 모두에서 프로젝트 Harness의 생성·직접 편집뿐 아니라 **AI 자연어 기반 Harness 변경 요청**을 지원해야 한다. Harness에는 프로젝트의 보안 정책(Path Policy), 도구 권한, Validator, 참조 문서가 포함되므로, AI가 정책을 몰래 완화하거나 보호 대상 파일을 무단 수정하는 것은 치명적인 거버넌스 실패로 이어진다.

## Decision Drivers

- AI가 제안한 Harness 변경에 대한 무음 자동 적용(Silent Auto-Apply) 원천 차단
- 직접 편집의 사용성(과도한 마찰 방지)과 보호 규칙 변경의 안전성 사이의 균형
- 승인 시점과 적용 시점 사이의 파일 변조/경합(TOCTOU) 방지
- 다중 파일 변경 중 장애 발생 시 부분 적용(Partial Write) 방지 및 완전한 감사 추적

## Considered Options

### Option A — Unified Change Pipeline with Risk-Tiered Approval & Hash-Bound Atomic Apply [권장안]
- Advantages:
  - 직접 편집과 AI 자연어 변경 모두 동일한 `ChangeRequest` 검증 파이프라인(`Plan -> Impact -> Diff -> Validate -> Approve -> Atomic Apply -> Audit`)을 통과한다.
  - AI 변경 요청과 보호 경로(Policies, Core Validators, Manifest 보안 섹션) 직접 편집은 항상 **명시적 해시 바인딩 Approval Gate**를 강제한다.
  - 일반 문서/스킬의 사용자 직접 편집은 Validation 통과 후 명시적 저장 확인 자체가 승인 레코드로 기록되어 불필요한 2중 클릭 마찰을 줄이면서도 감사 추적을 유지한다.
  - `bound_plan_hash` + `pre_image_hashes` 재검증과 Temp-file/`fsync`/`rename` + Pre-image 롤백으로 TOCTOU와 부분 적용을 원천 차단한다.
- Disadvantages:
  - 단순 파일 저장에 비해 Change Request 상태 관리 및 스테이징 로직 구현이 필요하다.
- Risks:
  - Validation이 너무 느리면 직접 편집 UX가 답답해질 수 있음(정적 Schema/Policy 검사는 밀리초 단위 수행으로 해결).

### Option B — Direct File Save for GUI Edit + Separate Ad-Hoc AI Patch Flow
- Advantages:
  - GUI 직접 편집 구현이 단순함.
- Disadvantages:
  - 직접 편집 경로와 AI 변경 경로의 검증·감사·무결성 로직이 이원화되어 정책 우회 구멍이 생김.
  - 사용자가 GUI에서 잘못된 스키마나 충돌 정책을 저장해 Harness가 즉시 깨질 수 있음.
- Risks:
  - 거버넌스 일관성 붕괴 및 감사 누락.

### Option C — Git Pull Request Only (플랫폼 내부 승인 없이 외부 PR에만 의존)
- Advantages:
  - 기존 Git 리뷰 프로세스 재사용.
- Disadvantages:
  - 로컬 개발 중 즉각적인 AI 자연어 Harness 변경·검증·적용 워크플로가 불가능하며, 로컬 파일 적용 단계에서 AI의 무단 쓰기를 막아주지 못함.
- Risks:
  - Charter의 "GUI에서 Harness의 자연어 변경 요청·Diff·검증·승인·적용 수행" 요구사항 미충족.

## Decision

**Option A — 통합 Change Request 거버넌스 파이프라인**을 채택한다.

필수 불변 규칙:
1. **AI 변경 절대 승인 규칙**: AI 자연어 요청으로 생성된 모든 `HarnessChangeRequest`는 Validation 통과 후 인간의 명시적 `ApproveChangeRequest` 없이는 절대 디스크에 적용할 수 없다.
2. **검증 선행 규칙**: Schema, SemVer, 의존성, 정책 충돌, Dry-run 검증에서 `Error`가 1건이라도 존재하면 승인 단계로 전이할 수 없다.
3. **해시 바인딩 및 TOCTOU 검증**: 승인 기록은 `bound_plan_hash`, 모든 대상 파일의 `pre_image_hashes`, `expires_at`에 고정되며, Apply 직전 디스크 해시가 하나라도 다르면 `StaleHashConflict`로 즉시 중단한다.
4. **원자적 적용 및 불변 감사**: 멀티 파일 적용은 `ApplyIntent` Journal → 임시 파일 쓰기/`fsync` → 원자적 교체 → Post-image 해시 검증 → 실패 시 Pre-image 자동 롤백 → 불변 `audit_events` 기록 순서로 수행한다.
5. **Git 분리 원칙**: `ApplyChangeRequest`는 승인된 로컬 파일 시스템 변경까지만 수행하며, 사용자의 명시적 승인 없이 `git commit`이나 `git push`를 자동 실행하지 않는다.

## Positive Consequences

- CLI와 GUI, 직접 편집과 AI 변경이 단 하나의 검증·무결성·감사 엔진(`gantry-harness` + `gantry-app`)을 공유한다.
- AI가 보호 정책을 우회하거나 승인 이후 변경된 파일에 덮어쓰는 사고를 구조적으로 차단한다.
- 모든 Harness 변경에 대해 "누가, 왜, 어떤 Diff와 검증 결과를 보고 승인했는가"를 영구 추적할 수 있다.

## Negative Consequences

- `gantry-harness`와 `gantry-storage`에 Change Request 생명주기, 해시 비교, 스테이징 롤백 모듈을 초기에 구현해야 한다.

## Risks and Mitigations

- **위험 1 (Windows 파일 락으로 인한 Atomic Rename 실패)**:
  - 완화: 대상과 동일 디렉터리 내 임시 파일 생성, 재시도(짧은 backoff) 적용, 실패 시 즉시 스테이징된 Pre-image로 역순 복원 및 `ApplyRolledBack` 기록.
- **위험 2 (AI가 정책을 약화시키는 변경을 정상처럼 제안)**:
  - 완화: Impact Analysis 단계에서 `PolicyWeakeningWarning`(보호 경로 축소, 허용 도구 확대, 승인 요건 제거)을 자동 탐지하여 Approval UI/CLI에 고위험 경고로 강조 표시.

## Future Considerations

- 향후 팀 환경에서 2인 승인(Dual-Control)이나 외부 Git PR 연계가 필요하면 `ApprovalPolicy` 규칙 확장만으로 기존 Change Request 파이프라인을 그대로 확장할 수 있다.

## Evidence and References

- `docs/PROJECT_CHARTER.md` Section 2, 4
- `docs/architecture/harness-and-change-management.md` Section 4
- `docs/architecture/governance-security-recovery.md` Section 4~5
- `docs/architecture/gui-information-architecture.md` Section 3.1, 3.4
