# Engineering Platform — Work Protocol

- Document ID: EP-PROTOCOL-001
- Status: ACTIVE

## 1. 문서 우선순위

1. 사용자가 해당 작업에서 명시한 최신 승인
2. 해당 Mission의 승인된 명세
3. `docs/PROJECT_CHARTER.md`
4. 본 문서
5. `docs/PROJECT_STATE.md`
6. 관련 Architecture 및 ADR 문서
7. 완료된 Mission의 History 기록

상위 문서 간 충돌이 있으면 임의로 해석하지 않고 충돌을 보고한다.

## 2. Mission 단위 운영

모든 작업은 고유 ID를 가진 Mission으로 수행한다. Mission에는 목적, 선행 조건, 읽을 문서, 허용/금지 범위, 수정 허용 경로, 산출물, 검증, 중단 조건, 완료 조건이 있어야 한다.

Mission 하나를 마친 뒤 결과를 보고하고 다음 Mission의 승인을 기다린다. 사용자가 명시적으로 위임하지 않은 후속 Mission을 자동 실행하지 않는다.

## 3. 이력 보존

- Mission 명세는 `docs/missions/MISSION-XX/`에 보관한다.
- 최종 보고서와 실행 기록은 `docs/history/MISSION-XX/`에 보관한다.
- `docs/history/mission-index.md`는 완료·중단 이력의 색인이다.
- `docs/PROJECT_STATE.md`는 현재 작업 위치를 요약하는 포인터이며 과거 이력의 대체물이 아니다.
- 완료된 최종 보고서와 승인된 ADR을 조용히 덮어쓰지 않는다. 수정이 필요하면 개정본 또는 후속 ADR을 만들고 상호 참조한다.
- 문서가 Git으로 관리되는 경우 변경은 사용자의 통상적인 Git 승인 절차를 따른다. Mission에서 허용하지 않은 Commit/Push는 하지 않는다.

## 4. 토큰 및 컨텍스트 효율

매 작업에서 저장소 전체 문서를 무차별적으로 읽지 않는다.

필수 순서:
1. Entrypoint
2. Charter
3. Work Protocol
4. Project State
5. 현재 Mission 명세
6. Mission이 명시한 참조 문서

이전 Mission은 `mission-index.md`와 현재 Mission이 참조한 보고서 요약만 읽는다. 전체 과거 보고서는 충돌 조사나 근거 확인이 필요한 경우에만 연다.

각 Mission 보고서는 다음 Mission이 재사용할 수 있도록 결정, 변경 파일, 검증, 미결정 사항, 후속 의존성을 요약한다.

## 5. 안전 및 범위

- 작업 전 저장소 루트와 Git 상태를 확인한다.
- 기존 사용자 변경사항을 삭제·복원·덮어쓰기하지 않는다.
- Mission이 명시적으로 허용한 경로만 수정한다.
- 금지 경로 또는 보호 경로 충돌이 발견되면 즉시 중단하고 BLOCKED로 보고한다.
- 접근하지 못한 파일이나 실행하지 않은 검증을 완료했다고 주장하지 않는다.
- 구현·테스트·DB 변경은 해당 Mission이 허용한 경우에만 수행한다.

## 6. 상태 및 판정

- `NOT STARTED`: 시작 전
- `IN PROGRESS`: 수행 중
- `PASS`: 모든 필수 완료 조건 통과
- `PARTIAL PASS`: 일부 산출물은 완료했으나 필수 조건 미충족
- `BLOCKED`: 안전한 진행을 막는 선행 조건 또는 충돌 존재
- `FAILED`: 수행을 시도했으나 필수 결과 달성 실패

## 7. 최종 보고

보고서는 `docs/history/templates/MISSION-REPORT-TEMPLATE.md`를 따른다. 실제로 생성·수정한 경로와 검증 결과를 근거와 함께 기록한다.
