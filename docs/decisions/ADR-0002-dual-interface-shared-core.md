# ADR-0002 — Dual Interface (CLI + Desktop GUI) Over Shared Rust Core & Tauri 2 Selection

- Status: ACCEPTED
- Date: 2026-11-25
- Decision Owner: User
- Related Missions: MISSION-00
- Supersedes: None
- Superseded By: None

## Context

Engineering Platform은 터미널·스크립트·CI 친화적인 **CLI**와 시각적 Harness 편집·Diff 검토·Graph Editor·Loop Monitor·Approval Center를 제공하는 **Desktop GUI**를 모두 동등한 1급 인터페이스로 제공해야 한다. 두 인터페이스는 업무 로직을 중복 구현하지 않고 동일한 Rust Application/Core 계약을 사용해야 한다.

`docs/PROJECT_CHARTER.md`는 Desktop GUI 기본 후보로 **Tauri 2 + React + TypeScript**를 제시하며, ADR을 통해 근거와 제약을 검증할 것을 요구한다.

## Decision Drivers

- CLI와 GUI 간 기능·정책·검증·승인 동작의 100% 일관성(업무 로직 중복 금지)
- 복잡한 시각 UI 구현 생산성(트리 탐색기, Side-by-Side Diff 뷰어, 인터랙티브 Graph Canvas, 실시간 로그/타임라인, 승인 검토 모달)
- Rust 코어와의 자연스러운 통합, 메모리/배포 크기 효율, 크로스 플랫폼(Windows/macOS/Linux) 지원
- 프론트엔드 비신뢰 경계(Untrusted WebView) 유지 및 엄격한 보안 통제

## Considered Options

### Option A — Shared `gantry-app` Contract + Rust CLI + Tauri 2 (React + TypeScript) [권장안]
- Advantages:
  - Tauri 2 백엔드가 Rust 자체이므로 `gantry-app` Crate를 FFI/네트워크 직렬화 오버헤드 없이 직접 호출하거나 Local IPC 클라이언트로 자연스럽게 연결 가능.
  - React + TypeScript 생태계의 성숙한 Diff 뷰어, 그래프 캔버스, 코드/폼 에디터, 접근성(a11y) 컴포넌트를 활용해 Graph Studio와 Harness Workspace를 높은 품질로 빠르게 구축 가능.
  - Electron 대비 현저히 작은 번들 크기와 낮은 메모리 점유율(OS 네이티브 WebView 활용).
  - Tauri 2의 Capability/Permission 시스템으로 프론트엔드의 FS/Shell 직접 접근을 차단하고 Rust 백엔드 게이트를 강제하기 용이.
- Disadvantages:
  - Rust + TypeScript 이중 언어 툴체인(Cargo + Node/pnpm) 관리 및 DTO 타입 동기화(예: `ts-rs` 또는 JSON Schema 기반 타입 생성) 필요.
  - OS별 시스템 WebView(Windows WebView2, macOS WKWebView, Linux WebKitGTK) 간 미세한 렌더링 차이 테스트 필요.
- Risks:
  - 개발 편의로 인해 React 코드에 정책·검증 로직이 누수될 위험.

### Option B — Shared `gantry-app` Contract + Pure Rust GUI (egui / iced / Slint / GPUI)
- Advantages:
  - 단일 Rust 언어·단일 툴체인으로 완전 통합, WebView 의존성 없음.
- Disadvantages:
  - 풍부한 Side-by-Side Diff, 리치 텍스트/Markdown 렌더링, 복잡한 다중 패널 Graph Editor, IME(한국어 입력 포함) 및 접근성 지원의 성숙도와 개발 생산성이 React + TypeScript 대비 현저히 낮음.
- Risks:
  - GUI 구축 일정 지연 및 한국어 입력/Diff/그래프 편집 UX 품질 저하.

### Option C — Shared `gantry-app` Contract + Electron (Node.js + React)
- Advantages:
  - Chromium 번들로 OS 간 렌더링 일관성이 매우 높음.
- Disadvantages:
  - Rust 코어 연동을 위해 별도 N-API 바인딩 또는 필수 상주 데몬 IPC 브리지가 추가되어 구조가 무거워짐.
  - 높은 메모리 사용량과 큰 배포 바이너리 크기.
- Risks:
  - Node.js 메인 프로세스에 업무 로직이 혼입되어 Rust Core 단일 원칙이 흐려질 위험.

### Option D — Local Web Server + Browser UI Only
- Advantages:
  - 데스크톱 패키징 부담 없음.
- Disadvantages:
  - 로컬 HTTP 포트 바인딩 보안(CSRF, DNS Rebinding, 타 로컬 프로세스 접근) 관리 부담 증가.
  - 사용자가 명시적으로 요구한 네이티브 Desktop GUI 경험(창 관리, 트레이/알림, OS 통합)에 미달.
- Risks:
  - 브라우저 세션/포트 충돌 및 보안 경계 약화.

## Decision

1. **공유 계약 원칙**: `gantry-app::PlatformApi`(Command / Query / Event / Subscription)를 CLI와 GUI의 유일한 진입 계약으로 고정한다.
2. **CLI**: `gantry-cli`(Rust)는 인자 파싱, 출력 포맷팅, 스트리밍 렌더링, 로컬 엔진 실행만 담당한다.
3. **Desktop GUI**: **Tauri 2 + React + TypeScript** (`apps/gantry-desktop`)를 Desktop GUI 스택으로 채택한다.
4. **엄격한 Thin Shell 및 보안 제약**:
   - `src-tauri`는 Tauri Command/Event를 `gantry-app::PlatformApi`에 전달하는 얇은 브리지로 제한한다.
   - 프론트엔드 WebView의 직접 파일시스템 쓰기/쉘 실행 플러그인을 금지하고, Rust DTO에서 TypeScript 타입을 자동 생성해 계약 불일치를 방지한다.

## Positive Consequences

- CLI와 GUI가 동일한 검증·승인·실행·복구 동작을 보장한다.
- Graph Editor, Harness Diff 리뷰, Approval Center 등 고밀도 시각화 UI를 높은 완성도와 한국어 IME 호환성으로 구현할 수 있다.
- Rust 백엔드가 Tauri 프로세스 안에서 직접 보안/정책 게이트 역할을 수행한다.

## Negative Consequences

- 프로젝트 빌드 파이프라인에 Rust(Cargo)와 프론트엔드(Node.js/TypeScript) 툴체인이 공존한다.
- OS별 WebView 환경(특히 Windows WebView2 및 Linux WebKitGTK)에서의 UI 회귀 확인이 필요하다.

## Risks and Mitigations

- **위험 1 (프론트엔드 업무 로직 침투)**:
  - 완화: PR/Validator 규칙으로 React 계층의 상태 전이·해시 검증·직접 FS/DB 접근을 금지하고, 모든 변경은 `gantry-app` Command 호출로만 수행.
- **위험 2 (Rust ↔ TypeScript DTO 드리프트)**:
  - 완화: `gantry-app::dto`의 Rust 타입을 단일 계약 원본으로 삼고 코드 생성(TypeScript 타입 자동 생성)으로 동기화 검증.
- **위험 3 (WebView 보안 / XSS)**:
  - 완화: 엄격한 CSP, Markdown/Diff 새니타이징, Tauri capability 최소 권한 화이트리스트 적용.

## Future Considerations

- 향후 별도 IDE 확장(VS Code Extension 등)이 필요해지면 `gantry-app`의 동일한 Local IPC 계약을 재사용해 추가 인터페이스를 연결할 수 있다.

## Evidence and References

- `docs/PROJECT_CHARTER.md` Section 1, 3, 4
- `docs/architecture/cli-gui-contract.md`
- `docs/architecture/gui-information-architecture.md`
- `docs/architecture/governance-security-recovery.md` Section 8
