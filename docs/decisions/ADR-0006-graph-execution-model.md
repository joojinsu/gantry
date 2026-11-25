# ADR-0006 — Graph Execution Model (Structured Typed Control-Flow Graph with Bounded Loops)

- Status: ACCEPTED
- Date: 2026-11-25
- Decision Owner: User
- Related Missions: MISSION-00
- Supersedes: None
- Superseded By: None

## Context

Engineering Platform의 Graph Runtime(`gantry-graph`)은 Agent 호출, Tool 실행, Validator 검증, 인간 승인 게이트(`ApprovalGateNode`)를 조합해 실행해야 한다. 또한 CLI와 GUI Graph Studio가 동일한 `GraphDefinition`을 편집·검증·실행하고, 장애 시 Checkpoint/Journal로부터 결정론적으로 재개할 수 있어야 한다.

핵심 설계 질문은 **"실행 그래프를 순수 DAG(Directed Acyclic Graph)에 국한할 것인가, 아니면 조건 분기·병렬·반복 제어 흐름을 어떻게 수용할 것인가"** 이다.

## Decision Drivers

- 실제 엔지니어링 워크플로 요구(예: 코드 생성 → 테스트 실행 → 실패 시 제한된 횟수만큼 수정 반복, 다중 검증기 병렬 실행, 조건부 승인 분기)
- 무한 루프 및 비용 폭발(LLM 토큰/시간 폭주)의 정적·동적 원천 차단
- 노드 경계에서의 명확한 Checkpoint 저장과 장애 복구(Resume) 결정론성
- GUI Graph Studio에서의 직관적인 시각화, 정적 스키마 검증, 버전 관리 용이성
- 초기 구현 복잡도 통제 및 향후 Multi-Agent/동적 Subgraph 확장성

## Considered Options

### Option A — Pure DAG Only (순환 완전 금지, 반복은 상위 Loop에만 위임)
- Advantages:
  - 위상 정렬 기반 스케줄러 구현이 가장 단순하고 종료성(Termination)이 자명함.
- Disadvantages:
  - "생성 → 린트/테스트 → 국소 수정" 같은 빈번한 소규모 반복을 표현하려면 매번 상위 Engineering Loop 전체를 재실행하거나 노드를 수동 복제해야 함.
  - 조건 분기와 에러 폴백 표현력이 떨어져 실무 Agent 워크플로 설계가 경직됨.
- Risks:
  - 상위 Loop와 Graph 사이에 어색한 우회 패턴이 늘어나고 Graph Studio 활용도가 저하됨.

### Option B — Structured Typed Control-Flow Graph (DAG + Conditional + Parallel + Explicit BoundedLoopNode) [권장안]
- Advantages:
  - 최상위 그래프는 **비순환(Acyclic) 구조**를 유지해 정적 검증, 시각화, 병렬 합류(`ParallelJoinNode`), 에러 전파 규칙이 명확하고 결정론적이다.
  - 반복이 필요한 구간은 임의 역방향 엣지(Arbitrary Back-Edge) 대신 **명시적 `BoundedLoopNode`(내부 서브그래프 + 필수 `max_iterations`, `exit_condition`, `loop_timeout`, `token_budget`)** 로 캡슐화하여 종료성과 비용 상한을 스키마 레벨에서 강제한다.
  - `DecisionNode`(조건 분기), `ParallelJoinNode`(Fan-out/Fan-in), `ApprovalGateNode`(체크포인트 정지 후 재개), `ErrorFallback` 엣지를 일급 개념으로 지원해 실제 엔지니어링 워크플로를 깔끔하게 표현한다.
  - 각 실행(`GraphRun`)은 `GraphDefinition`의 불변 버전 스냅샷에 바인딩되고, 반복 회차(`iteration_index`)까지 포함한 결정론적 Checkpoint 키를 사용해 장애 후 정확히 중단 지점부터 재개한다.
- Disadvantages:
  - 순수 DAG 대비 `BoundedLoopNode` 컨텍스트 스코핑과 병렬 브랜치 합류 상태 관리 구현이 추가로 필요하다.
- Risks:
  - 복잡한 중첩 루프 남용 시 그래프 가독성이 떨어질 수 있음(최대 중첩 깊이 가드로 제어).

### Option C — Unrestricted Cyclic State Graph (임의 역방향 엣지 허용, 예: 자유 상태 전이 그래프)
- Advantages:
  - 이론적으로 모든 제어 흐름과 자유로운 Multi-Agent 대화 루프를 단일 그래프로 표현 가능.
- Disadvantages:
  - 정적 스키마 검증, 병렬 팬인(Fan-in) 동기화, 데드락 탐지, 재개 시점의 체크포인트 의미론이 급격히 복잡해짐.
  - 무한 루프와 제어 불가능한 LLM 비용 폭주 위험이 높아 런타임 휴리스틱에만 의존해야 함.
  - 시각적 Graph Editor에서 병렬 브랜치와 임의 사이클이 섞이면 디버깅·감사가 극도로 어려워짐.
- Risks:
  - 초기 버전 구현 복잡도 폭증 및 장애 복구 비결정성 위험.

## Decision

**Option B — 구조화 타입 제어 흐름 그래프(Structured Typed Control-Flow Graph: Acyclic Core + Conditional + Parallel + Explicit `BoundedLoopNode`)** 를 채택한다.

핵심 계약:
1. **비순환 외곽 + 캡슐화된 제한 반복**: 임의 역방향 엣지는 정적 검증(`ValidateGraphDefinition`) 단계에서 금지한다. 모든 반복은 `BoundedLoopNode`를 통해서만 허용하며 `max_iterations`(상한 필수), `exit_condition`, `loop_timeout`을 필수 필드로 강제한다.
2. **표준 7종 노드 타입**: `AgentNode`, `ToolNode`, `ValidatorNode`, `ApprovalGateNode`, `DecisionNode`, `ParallelJoinNode`, `BoundedLoopNode`.
3. **타입 안전 입출력 계약**: 모든 노드는 입력/출력 JSON Schema를 선언하며, 엣지 연결 시 정적 호환성 검증을 수행한다.
4. **불변 스냅샷 실행 및 버전 관리**: `GraphRun` 시작 시 `GraphDefinition`의 SemVer와 정규화 다이제스트를 고정하여, 실행 중 정의가 수정되어도 진행 중인 Run이 오염되지 않는다.
5. **명확한 책임 분리**:
   - `gantry-graph`는 그래프 내부의 노드 재시도(`NodeRetryPolicy`), 국소 `BoundedLoopNode`, 병렬/분기 실행, Checkpoint/Trace를 담당한다.
   - `gantry-loop`는 Mission 전체 목표 평가(Evaluation)와 재계획(Re-planning) 레벨의 거시적 반복을 담당한다.

## Positive Consequences

- 순수 DAG의 단순함·정적 검증성·종료 보장성과 실무 Agent 워크플로에 필요한 조건·병렬·제한 반복 표현력을 동시에 확보한다.
- CLI와 GUI Graph Studio가 동일한 `GraphDefinition` 포맷과 정적 검증기를 공유한다.
- 모든 실행 지점이 `(run_id, node_id, loop_path, attempt)`로 고유하게 식별되어 장애 복구와 Trace 감사가 결정론적이다.

## Negative Consequences

- 비정형 자유 대화형 Multi-Agent 루프를 표현할 때는 명시적 `BoundedLoopNode` + `AgentNode` 조합으로 모델링해야 한다.

## Risks and Mitigations

- **위험 1 (병렬 브랜치 중 일부 실패 시 잔여 브랜치 처리 혼선)**:
  - 완화: `ParallelJoinNode`에 명시적 정책(`AllSuccess`, `FailFast`, `Quorum`)을 선언하고, `FailFast` 시 형제 브랜치의 `CancellationToken`을 즉시 트리거.
- **위험 2 (중첩 `BoundedLoopNode`로 인한 지수적 실행 폭발)**:
  - 완화: 정적 검증기에서 최대 중첩 깊이(예: depth <= 2)와 Run 전체 최대 노드 실행 수(`max_total_steps`) 및 전역 `run_timeout`을 강제.

## Future Considerations

- 향후 Multi-Agent 협업(예: Planner/Coder/Reviewer 병렬/순환 협업)이 고도화되면, 동일한 `BoundedLoopNode` + `SubgraphNode` 확장으로 기존 스케줄러와 Checkpoint 계약 변경 없이 수용할 수 있다.

## Evidence and References

- `docs/missions/MISSION-00/mission.md` Section 4.6
- `docs/architecture/component-boundaries.md` Section 2, 5
- `docs/architecture/domain-and-data-model.md` Section 3
- `docs/architecture/gui-information-architecture.md` Section 3.2
