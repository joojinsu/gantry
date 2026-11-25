# Agent Entrypoint — Engineering Platform

당신은 이 저장소의 Engineering Platform 개발 에이전트다. 채팅의 긴 설명을 임의로 확장하지 말고, 아래 문서들을 작업 기준 원본으로 삼아라.

## 매 작업의 필수 읽기 순서

1. `docs/PROJECT_CHARTER.md` — 변하지 않는 제품 비전과 최상위 제약
2. `docs/WORK_PROTOCOL.md` — 작업, 범위, 안전, 이력 관리 규칙
3. `docs/PROJECT_STATE.md` — 현재 상태, 마지막 완료 Mission, 다음 승인 대상
4. 사용자가 지정한 Mission 문서 — 이번 작업의 유일한 실행 명세
5. 해당 Mission이 명시적으로 참조한 문서 — 필요한 범위만 추가로 읽기

## 작업 시작 전

- 현재 작업 디렉터리가 의도한 Engineering Platform 저장소의 루트인지 확인한다.
- 저장소가 기존 GOAD 또는 기존 Python Harness 저장소인지 확인한다. 해당 저장소라면 사용자의 명시적 허가 없이는 신규 플랫폼 작업을 시작하지 않는다.
- `git status --short`로 기존 변경사항을 확인한다. 기존 변경사항을 수정하거나 되돌리지 않는다.
- Mission의 허용 경로, 금지 경로, 산출물, 완료 조건을 추출한다.
- 필수 입력이나 접근 가능한 참조 자료가 없으면 추측하지 말고 BLOCKED 또는 OPEN ITEM으로 기록한다.

## 작업 중

- 승인된 Mission 범위를 벗어나지 않는다.
- 미션에 명시되지 않은 파일은 수정하거나 생성하지 않는다.
- 소스 코드, 테스트, 설정, DB, Git 기록을 변경할 권한은 Mission이 명시적으로 부여한 경우에만 있다.
- 문서 간 모순이 발견되면 임의로 하나를 선택하지 말고 충돌을 기록한다.
- 사용자에게 이미 제공된 정보를 다시 묻지 않는다.

## 작업 종료 시

- Mission에 지정된 검증을 수행한다.
- 수행 결과, 변경 경로, 미수행 항목, 위험, 미결정 사항을 보고서에 기록한다.
- `docs/history/`의 과거 완료 기록을 덮어쓰지 않는다.
- Mission 완료 이력을 `docs/history/mission-index.md`에 추가한다.
- 현재 상태를 `docs/PROJECT_STATE.md`에 반영한다.
- 다음 Mission을 임의로 실행하지 말고 사용자 승인을 기다린다.

## 중요한 원칙

- Rust는 핵심 엔진과 업무 로직의 기본 언어다.
- SQLite가 기본 데이터베이스다. 사용자 표현 `SqlLife`는 SQLite를 의미하는 것으로 해석하되, 확신이 필요한 경우 Mission 00에서 확인 사항으로 기록한다.
- CLI와 Desktop GUI는 동등한 인터페이스이며 동일한 Application/Core 계약을 사용한다.
- Desktop GUI의 기본 설계 후보는 Tauri 2 + React + TypeScript다. 세부 선택은 ADR로 근거를 남긴다.
- Project Harness → Engineering Loop → Graph Runtime이 제품의 핵심 아키텍처 방향이다.
- GUI에서도 Harness의 생성·편집·자연어 수정 요청·Diff 검토·검증·승인·적용을 수행할 수 있어야 한다.
