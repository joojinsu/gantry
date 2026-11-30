# Mission 05 — Phase B-1 Allowlist-Only Commit 지시서

## 1. 작업 목적

최종 독립 재감사에서 `APPROVED_WITH_NON_BLOCKING_RISKS` 판정을 받은 Mission 05 Phase B-1 구현분을, 사용자가 이미 승인한 정확한 24개 파일만 대상으로 단일 Git Commit 한다.

이 지시서는 **Commit만** 허용한다. 추가 구현, 코드 수정, 문서 수정, 테스트/빌드 재실행, Git Push 또는 Fetch는 허용하지 않는다.

## 2. 승인된 기준 상태 및 Commit 정보

- Repository: `C:\projects_ai\gantry`
- Branch: `master`
- Expected base HEAD: `c2c099483855fa25d8683b541a94ac86e025a834`
- Approved file count: 정확히 24개
- Commit message:

```text
feat(mission-05): implement daemon singleton and fencing
```

- Push: 금지
- Fetch: 금지
- Amend / 추가 Commit: 금지

## 3. 승인된 24개 파일 Allowlist

아래 경로만 Staging 및 Commit 대상이다. 경로를 추가·삭제·대체하지 않는다.

### Modified — 11개

1. `Cargo.toml`
2. `Cargo.lock`
3. `crates/gantry-adapters/Cargo.toml`
4. `crates/gantry-adapters/src/lib.rs`
5. `crates/gantry-app/src/commands.rs`
6. `crates/gantry-app/src/lib.rs`
7. `crates/gantry-app/src/ports.rs`
8. `crates/gantry-storage/src/graph_repository.rs`
9. `crates/gantry-storage/src/loop_repository.rs`
10. `crates/gantry-storage/src/repository.rs`
11. `crates/gantry-storage/src/sqlite.rs`

### Created — 13개

12. `apps/daemon/Cargo.toml`
13. `apps/daemon/src/main.rs`
14. `apps/daemon/tests/daemon_multiprocess_windows.rs`
15. `crates/gantry-adapters/src/daemon_identity.rs`
16. `crates/gantry-adapters/src/os_singleton.rs`
17. `crates/gantry-adapters/tests/daemon_identity_and_os_singleton.rs`
18. `crates/gantry-app/src/daemon/ports.rs`
19. `crates/gantry-app/src/daemon/singleton.rs`
20. `crates/gantry-app/src/daemon/recovery.rs`
21. `crates/gantry-app/src/daemon/mod.rs`
22. `crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs`
23. `crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs`
24. `crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs`

## 4. 반드시 제외하고 보존할 문서

`docs/` 아래 파일은 이번 Commit 대상이 아니다. 특히 다음 파일은 존재 여부와 관계없이 수정하거나 Staging하지 않는다.

- `docs/missions/MISSION-05/mission.md`
- `docs/missions/MISSION-05/phase-a-approval.md`
- `docs/missions/MISSION-05/phase-b-1.2.3-implementation-approval.md`
- `docs/missions/MISSION-05/final-implementation-audit.md`
- `docs/missions/MISSION-05/phase-b-1-blocker-remediation-design-audit.md`
- `docs/missions/MISSION-05/phase-b-1-blocker-remediation-implementation.md`
- `docs/missions/MISSION-05/phase-b-1-final-blocker-remediation-audit.md`

위 목록 외에도 Allowlist 24개에 포함되지 않은 모든 파일은 Staging 및 Commit에서 제외한다. `git add -A`, `git add .`, 디렉터리 단위 `git add`는 절대 사용하지 않는다.

## 5. 실행 전 Preflight — 불일치 시 즉시 중단

Repository 루트에서 PowerShell로 다음 정보를 읽기 전용으로 확인한다.

```powershell
Set-Location C:\projects_ai\gantry
git rev-parse --show-toplevel
git branch --show-current
git rev-parse HEAD
git status --short --untracked-files=all
git diff --cached --name-status
git diff --name-status
```

다음 조건을 모두 충족해야 한다.

1. 저장소 루트가 `C:\projects_ai\gantry`이다.
2. 현재 브랜치가 `master`이다.
3. HEAD가 정확히 `c2c099483855fa25d8683b541a94ac86e025a834`이다.
4. Staging area가 비어 있다.
5. 작업 트리 변경이 승인된 24개 구현 파일과 기존 비대상 문서/파일 상태만으로 설명된다.
6. 승인된 24개 경로 중 누락, 추가 변경, 삭제, 이름 변경, 충돌 상태가 없다.

**하나라도 불일치하거나 상태를 확정할 수 없으면 Staging 전에 중단**하고 실제 상태만 보고한다. `reset`, `restore`, `checkout`, `clean`, stash 등으로 상태를 맞추려 하지 않는다.

## 6. 명시적 Allowlist Staging

Preflight가 모두 일치할 때만 아래 명령으로 24개 경로를 개별 지정하여 Staging한다.

```powershell
git add -- Cargo.toml Cargo.lock `
  crates/gantry-adapters/Cargo.toml `
  crates/gantry-adapters/src/lib.rs `
  crates/gantry-app/src/commands.rs `
  crates/gantry-app/src/lib.rs `
  crates/gantry-app/src/ports.rs `
  crates/gantry-storage/src/graph_repository.rs `
  crates/gantry-storage/src/loop_repository.rs `
  crates/gantry-storage/src/repository.rs `
  crates/gantry-storage/src/sqlite.rs `
  apps/daemon/Cargo.toml `
  apps/daemon/src/main.rs `
  apps/daemon/tests/daemon_multiprocess_windows.rs `
  crates/gantry-adapters/src/daemon_identity.rs `
  crates/gantry-adapters/src/os_singleton.rs `
  crates/gantry-adapters/tests/daemon_identity_and_os_singleton.rs `
  crates/gantry-app/src/daemon/ports.rs `
  crates/gantry-app/src/daemon/singleton.rs `
  crates/gantry-app/src/daemon/recovery.rs `
  crates/gantry-app/src/daemon/mod.rs `
  crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs `
  crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs `
  crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs
```

## 7. Commit 직전 강제 검증

아래 검증을 모두 통과해야 Commit할 수 있다.

```powershell
$expected = @(
  "Cargo.toml",
  "Cargo.lock",
  "crates/gantry-adapters/Cargo.toml",
  "crates/gantry-adapters/src/lib.rs",
  "crates/gantry-app/src/commands.rs",
  "crates/gantry-app/src/lib.rs",
  "crates/gantry-app/src/ports.rs",
  "crates/gantry-storage/src/graph_repository.rs",
  "crates/gantry-storage/src/loop_repository.rs",
  "crates/gantry-storage/src/repository.rs",
  "crates/gantry-storage/src/sqlite.rs",
  "apps/daemon/Cargo.toml",
  "apps/daemon/src/main.rs",
  "apps/daemon/tests/daemon_multiprocess_windows.rs",
  "crates/gantry-adapters/src/daemon_identity.rs",
  "crates/gantry-adapters/src/os_singleton.rs",
  "crates/gantry-adapters/tests/daemon_identity_and_os_singleton.rs",
  "crates/gantry-app/src/daemon/ports.rs",
  "crates/gantry-app/src/daemon/singleton.rs",
  "crates/gantry-app/src/daemon/recovery.rs",
  "crates/gantry-app/src/daemon/mod.rs",
  "crates/gantry-app/tests/daemon_lifecycle_and_shutdown.rs",
  "crates/gantry-storage/tests/mission_05_b1_singleton_storage.rs",
  "crates/gantry-storage/tests/mission_05_b1_startup_recovery.rs"
)

$actual = @(git diff --cached --name-only | Sort-Object)
$expectedSorted = @($expected | Sort-Object)

if ($actual.Count -ne 24) {
  throw "STOP: staged file count is $($actual.Count), expected 24."
}

$diff = Compare-Object -ReferenceObject $expectedSorted -DifferenceObject $actual
if ($diff) {
  $diff | Format-Table
  throw "STOP: staged paths do not exactly match the approved 24-file allowlist."
}

git diff --cached --check
if ($LASTEXITCODE -ne 0) {
  throw "STOP: staged diff whitespace validation failed."
}

git diff --cached --name-status
git diff --cached --stat
git status --short --untracked-files=all
```

다음을 눈으로도 확인한다.

- Staged 파일이 정확히 24개이며 위 Allowlist와 완전히 일치한다.
- `docs/` 아래 파일은 Staged 목록에 하나도 없다.
- 삭제(D), 이름 변경(R), 복사(C) 항목이 없다.
- Staged diff에 승인되지 않은 변경이 없다.
- `git diff --cached --check`가 성공했다.

불일치가 있으면 Commit하지 않는다. 임의로 파일을 추가하거나 제거하지 말고 상태를 보고한다. 이 지시서의 승인 범위를 벗어나는 수정은 별도 승인이 필요하다.

## 8. 단일 Commit 실행

위 검증을 모두 통과한 경우에만 다음 명령을 정확히 한 번 실행한다.

```powershell
git commit -m "feat(mission-05): implement daemon singleton and fencing"
```

Commit이 실패하면 재시도, amend, 추가 Commit 또는 상태 복구 명령을 실행하지 말고 오류와 현재 Git 상태를 보고한다.

## 9. Commit 후 검증

Commit 성공 후 다음을 실행하여 결과를 확인한다.

```powershell
git rev-parse HEAD
git show --no-renames --format=fuller --stat HEAD
git diff-tree --no-commit-id --name-status -r HEAD
git status --short --untracked-files=all
git diff --cached --name-status
```

성공 조건:

1. 새 HEAD가 기준 HEAD `c2c099483855fa25d8683b541a94ac86e025a834`와 다르다.
2. 최신 Commit 메시지가 정확히 `feat(mission-05): implement daemon singleton and fencing`이다.
3. 해당 Commit이 변경한 경로가 승인된 24개 Allowlist와 정확히 일치한다.
4. 거버넌스 문서 및 기타 비대상 파일은 Commit에 포함되지 않았다.
5. Staging area가 비어 있다.
6. 승인된 24개 변경은 Commit되어 더 이상 미커밋 상태가 아니다.
7. 비대상 문서 등 기존 미추적 파일은 삭제하거나 수정하지 않고 보존한다.

## 10. 절대 금지 작업 및 보고 형식

### 금지

- `git push`, `git fetch`, `git pull`
- `git add -A`, `git add .`, 디렉터리 단위 Staging
- `git commit --amend`, 추가 Commit
- `git reset`, `git restore`, `git checkout`, `git clean`, stash
- 소스/테스트/문서 내용 수정
- 테스트, 빌드, Cargo, Clippy, rustfmt 재실행
- Allowlist 외 파일의 Staging 또는 Commit

### 최종 보고

다음 항목을 실제 명령 결과에 근거하여 보고한다.

- Commit 성공/실패
- Commit SHA 및 정확한 Commit 메시지
- Commit 변경 파일 수와 24개 Allowlist 일치 여부
- Staging area 비어 있음 여부
- Working Tree 상태
- 거버넌스 문서 7개와 기타 비대상 파일 보존 여부
- Push/Fetch 미실행 확인

이 지시서는 이미 승인된 24개 파일 Commit 범위를 구체화한 것이다. 지시서와 실제 저장소 상태가 다르면 추정하거나 복구하지 말고 중단한다.
