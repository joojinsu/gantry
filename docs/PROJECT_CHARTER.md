# Engineering Platform — Project Charter

- Document ID: EP-CHARTER-001
- Status: BASELINE / Mission 00에서 구체화
- Last Updated: 2026-11-25

## 1. 제품 비전

프로젝트별 개발 지식과 규칙을 보유하는 **Project Harness**, 엔지니어링 작업의 생명주기를 관리하는 **Engineering Loop**, Agent와 Tool의 작업 흐름을 실행하는 **Graph Runtime**을 통합한 엔지니어링 플랫폼을 구축한다.

플랫폼은 CLI와 Desktop GUI를 함께 제공한다. 두 인터페이스는 동일한 Rust 기반 Application/Core 기능을 사용해야 하며 업무 로직을 중복 구현하지 않는다.

## 2. 핵심 제품 능력

- 여러 소프트웨어 프로젝트 등록 및 관리
- 프로젝트별 Harness, Skill, Policy, Validator, 참조 문서 관리
- AI 자연어를 통한 Harness 및 프로젝트 설정 변경 요청
- 변경 계획, 영향 분석, Diff, 검증, 승인, 적용 및 감사 이력
- Mission과 Task의 계획·실행·검증·반복·완료 관리
- 그래프 기반 Agent 및 Tool 오케스트레이션
- 승인, 권한, 무결성, Lock, Journal, Checkpoint, Recovery
- CLI와 GUI에서 공통 자원과 실행 상태 조회 및 제어

## 3. 고정 제약과 기본 후보

| 항목 | 방향 | 상태 |
|---|---|---|
| 핵심 개발 언어 | Rust | 사용자 지정 제약 |
| 데이터베이스 | SQLite | 사용자 표현 SqlLife를 SQLite로 해석한 전제; Mission 00에서 확인 |
| CLI | Rust 기반 | 설계 요구 |
| Desktop GUI | Tauri 2 + React + TypeScript | 기본 후보, ADR에서 검증 |
| 인터페이스 | CLI + GUI | 설계 요구 |
| 핵심 구조 | Harness → Loop → Graph | 제품 방향 |

## 4. 아키텍처 원칙

1. Domain/Core는 CLI와 GUI에 종속되지 않는다.
2. CLI와 GUI는 공통 Application 계약을 사용한다.
3. 프로젝트별 차이는 Adapter와 선언적 설정으로 수용한다.
4. 구성 데이터와 실행 데이터를 구분하고 각각의 Source of Truth를 명시한다.
5. AI가 보호 대상 파일을 승인 없이 변경하지 못하도록 한다.
6. 장기 실행, 동시 실행, 취소, 장애 복구, 감사 추적을 처음부터 설계 고려사항으로 둔다.
7. 미래 확장을 고려하되 초기부터 불필요한 분산 시스템 복잡성을 도입하지 않는다.
8. 중요한 설계 결정은 ADR로 기록하고 이전 결정을 덮어쓰지 않는다.

## 5. 미션 수행 원칙

Mission 문서가 각 작업의 구체적인 범위와 권한을 부여한다. 이 Charter만으로 소스 코드 수정이나 구현 권한이 발생하지 않는다.
