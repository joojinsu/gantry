# Mission 05 — Phase B-1.2.3 Implementation Approval

## 1. 승인 범위

- Mission: `MISSION-05`
- Phase: `B-1`
- Work item: `B-1.2.3 — OS 검증 신뢰 경계 및 Proof 호출 경로`
- Mode: **IMPLEMENTATION AUTHORIZED — STRICT ALLOWLIST**
- Expected baseline: `c2c099483855fa25d8683b541a94ac86e025a834`
- Approved file budget: **24 files total (MODIFY 11 + CREATE 13)**
- Approval meaning: 이 문서는 B-1.2.3의 승인된 설계 구현만 허가한다. Mission 05의 다른 B-1 항목, B-2 IPC, B-3 Lock Alignment, B-4 Client Migration 또는 Phase B 전체를 포괄 승인하지 않는다.

## 2. 실행 전 필수 사전조건

1. 저장소 루트가 `C:\projects_ai\gantry`인지 확인한다.
2. `git rev-parse HEAD`가 승인 기준선과 일치하는지 확인한다.
3. `git status --short --untracked-files=all`이 clean인지 확인한다.
4. 저장소의 승인된 B-1.2.3 설계/최종 감사 자료에서 **정확한 24개 파일 Allowlist(MODIFY 11 + CREATE 13)**를 원문 그대로 추출한다.
5. 이 문서나 대화 요약으로 파일 경로를 추정하지 않는다. Allowlist의 파일 경로·작업 유형이 하나라도 불명확하거나 기준선/워킹 트리가 다르면 구현을 시작하지 말고 차이를 보고한다.
6. 구현 전 실제 파일·Crate 경계·현재 API를 읽고 승인 설계와 불일치가 발견되면 임의로 범위를 확장하지 말고 중단하여 보고한다.

## 3. 구현 목표

승인된 B-1.2.3 설계를 정확히 구현한다.

- `OsSingletonPort`를 `crates/gantry-app/src/daemon/ports.rs`에 크레이트 경계 공개 계약인 `pub trait OsSingletonPort: Send + Sync`로 정의한다.
- `SingletonCoordinator::new(...)`를 통해 `StoragePort`, `OsSingletonPort`, `ClockPort` 의존성을 주입한다.
- Production Composition Root는 `apps/daemon`에서 `gantry_adapters::WindowsOsSingletonAdapter`만 정적으로 생성·주입한다.
- Windows 어댑터는 실제 Win32 경로를 사용해 PID 생존 및 프로세스 생성 시각을 검증한다. 설계에 명시된 API와 오류 처리를 준수하고, 검증 불확실성을 `Dead`로 취급하지 않는다.
- `ProcessLiveness::Dead`가 확인된 경우에만 `proof_seal::verify_and_bind_singleton_dead_owner(...)`를 통해 `VerifiedDeadOwnerProof`를 발행하고, 해당 Proof를 `claim_singleton_lock(..., Some(&proof))` 호출에만 전달한 뒤 외부에 반환하거나 보관하지 않는다.
- `coordinator_seal` 및 `proof_seal` 봉인을 유지한다. Proof의 공개 생성자, 반환 API, 직렬화, 기본값 또는 일반 호출자가 우회할 수 있는 경로를 추가하지 않는다.
- Mock `OsSingletonPort` 구현은 승인된 테스트 전용 `tests/` 경계에만 둔다. `src/` 라이브러리 및 `apps/daemon` 프로덕션 바이너리에 Mock 또는 런타임 교체 경로를 포함하지 않는다.
- OS 검증 실패, PID/creation-time 불일치, Access Denied, API 오류, 불확실한 상태는 승인된 설계대로 Fail-Closed 처리한다.

## 4. 불변 제약

- 정확한 24개 Allowlist 이외의 파일은 수정·생성하지 않는다.
- `service.rs`, `graph_service.rs`, `loop_service.rs` 등 명시적으로 보호된 파일은 수정하지 않는다.
- 신규 외부 Crate를 추가하지 않는다.
- SQLite Schema 및 Migration을 변경하지 않는다.
- Phase B-3로 이연된 Non-Singleton Lock 소유권 연결이나 RS02-AUDIT-01의 추가 Lock 정렬 작업을 선행 구현하지 않는다.
- ADR-0007~0010을 임의 변경하거나 `ACCEPTED` 상태를 되돌리지 않는다.
- 기존 Mission 00~04, M03-HARDEN-01 및 기존 Proof/Lock 계약을 약화하지 않는다.
- 허용 목록 변경, 신규 파일 필요, 설계 충돌, 보호 파일 변경 필요가 발견되면 즉시 중단하고 승인 요청을 한다.
- `git add`, `git commit`, `git push`, `git reset`, `git clean`, amend 및 force push는 수행하지 않는다.

## 5. 검증 요구사항

승인된 설계와 기존 저장소 검증 정책에 따라 가능한 검증을 실행하고 명령·종료 코드·결과를 기록한다. 최소 확인 항목:

1. Formatting, workspace check, Clippy (`-D warnings` 포함).
2. 전체 Rust workspace tests.
3. `gantry-daemon` 및 관련 CLI/Desktop production builds.
4. Windows OS 검증 단위/통합 테스트: PID 존재/부재, PID 재사용 또는 creation-time 불일치, 권한 거부, Win32 API 오류, 검증 불확실성의 Fail-Closed.
5. Proof 봉인 테스트: 외부 생성/구성/역직렬화/반환 경로가 없음을 컴파일 타임 또는 승인된 구조 검증으로 확인.
6. Production feature/dependency inspection: Mock 및 `test-fault-injection`이 daemon/CLI/Desktop 프로덕션 그래프에 포함되지 않음을 확인.
7. Crate dependency DAG 및 기존 24-file Allowlist 준수 확인.
8. 보호 파일, Cargo 의존성, Migration, SQLite Schema 및 Phase B-3 이연 범위의 변경 여부 확인.
9. `git diff --check` 및 최종 Modified/Added/Deleted 목록 대조.

Windows 전용 동작을 현재 실행 환경에서 실증할 수 없는 경우 이를 PASS로 표시하지 말고 `NOT RUN` 또는 `BLOCKED`로 구분하며, 대체 검증의 한계도 명시한다.

## 6. 완료 보고서 요구사항

다음을 포함한 구현 보고서를 작성한다.

- 기준 HEAD 및 시작/종료 Working Tree 상태
- 실제 처리한 Allowlist 24개 전체 목록 (MODIFY/CREATE 구분)
- 각 목표의 구현 파일·API·호출 경로
- Proof 발행·전달·소멸 경로
- Production TCB 및 Mock 격리 증거
- 각 테스트/빌드/정적 검사 명령, 종료 코드와 결과
- Windows 환경에서 미실행한 검증과 사유
- 보호 범위 및 Phase B-3 경계 확인
- 최종 Git diff 통계 및 변경 파일 목록
- 발견 사항, 미해결 위험, 후속 조치
- 최종 판정: `IMPLEMENTATION PASS` 또는 `BLOCKED — FINDING REMAINS`

구현 완료 후 보고하고 대기한다. Commit/Push는 별도 승인 대상이다.
