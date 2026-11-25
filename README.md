# Engineering Platform — 문서 기반 개발 운영 패키지

이 패키지는 Engineering Platform의 설계, Mission 수행, 승인, 실행 결과와 의사결정 이력을 Markdown 문서로 관리하기 위한 시작점이다.

## 핵심 운영 원칙

1. **문서가 작업 기준 원본(Source of Truth)** 이다. 채팅이나 임시 프롬프트에 적힌 설명보다 저장소 안의 Charter, Protocol, Mission 문서를 우선한다.
2. **Mission은 문서로 정의하고 문서로 완료한다.** 매 Mission은 목표, 허용 범위, 금지 범위, 산출물, 검증 기준을 가진다.
3. **이력은 누적한다.** 완료 보고서와 ADR은 과거 기록을 덮어쓰지 않는다. 정정은 새 개정 기록으로 남긴다.
4. **작업 상태는 별도로 관리한다.** `docs/PROJECT_STATE.md`는 현재 진행 상태를 가리키고, `docs/history/`는 불변에 가까운 수행 이력을 보관한다.
5. **에이전트는 필요한 문서만 읽는다.** 매번 전체 문서를 모두 컨텍스트에 넣지 않고, `AGENT_ENTRYPOINT.md`의 읽기 순서와 현재 Mission에 지정된 참조 문서만 읽는다.
6. **CLI와 GUI는 공통 엔진을 사용한다.** CLI와 GUI는 독립적인 업무 로직을 가지지 않고 동일한 Rust Application/Core 계약을 호출한다.

## 저장소에 배치할 위치

이 패키지의 파일과 폴더를 새 Engineering Platform 저장소의 루트에 복사한다. 기존 GOAD 또는 기존 Python Harness 저장소에 무심코 복사하지 않는다.

## Mission 수행 흐름

1. 저장소 루트에서 `AGENT_ENTRYPOINT.md`를 에이전트에게 읽게 한다.
2. 에이전트가 저장소 정체성과 현재 Git 상태를 확인한다.
3. `docs/PROJECT_CHARTER.md`, `docs/WORK_PROTOCOL.md`, `docs/PROJECT_STATE.md`를 읽는다.
4. 지정된 Mission 문서와 그 문서가 참조하는 자료만 읽는다.
5. 허용된 범위 안에서 작업한다.
6. 결과를 `docs/history/MISSION-XX/`에 기록한다.
7. `docs/history/mission-index.md`에 완료 이력을 추가한다.
8. `docs/PROJECT_STATE.md`를 다음 작업 기준으로 갱신한다.
9. 사용자에게 보고하고 다음 Mission 승인을 기다린다.

## 문서 구조

```text
AGENT_ENTRYPOINT.md
EXECUTE_MISSION_00.txt

docs/
  PROJECT_CHARTER.md
  WORK_PROTOCOL.md
  PROJECT_STATE.md
  missions/
    MISSION-00/
      mission.md
  architecture/
  decisions/
    ADR-TEMPLATE.md
  history/
    mission-index.md
    templates/
      MISSION-REPORT-TEMPLATE.md
      DECISION-LOG-TEMPLATE.md
    MISSION-00/
```

Mission 00이 완료되면 `docs/architecture/`와 `docs/decisions/`에 실제 설계 문서가 추가된다.
