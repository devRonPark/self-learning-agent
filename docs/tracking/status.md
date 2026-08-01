# 현재 상태

## 코드로 확인된 현재 상태

| 영역 | 상태 | 근거와 한계 |
|---|---|---|
| Tauri 데스크톱 실행 | OAuth·Credential·Gateway·Command 구현됨·Windows 개발 실행 검증됨 | `tauri/src/auth`, `tauri/src/gateway`, `tauri/src/app_state.rs`, `tauri/src/lib.rs`가 PKCE/state, Windows Credential Manager 경계, Refresh, Streaming Command/Channel을 제공한다. Windows `cargo tauri dev` 실행과 실제 OAuth/Streaming 수동 검증을 완료했다. |
| Python sidecar | 구현됨·미검증 | FastAPI 실행·health check·PyInstaller spec이 있다. 학습 Workflow와 Provider Gateway는 없다. |
| React 화면 | ChatGPT OAuth Spike 구현·build·Streaming 수동 검증됨 | 기존 로그인·회원가입·관리자·Item route와 브라우저 Token 경계를 제거하고 Tauri Command/Event/Channel 화면으로 교체했다. Windows WebView에서 실제 응답 표시를 확인했다. |
| SQLite | 템플릿 구현 | SQLModel/Alembic과 User/Item schema가 있으나 목표 학습 schema는 없다. |
| OpenAPI client 생성 | 구현됨·미검증 | TypeScript와 Rust 생성 script가 있다. checked-in OpenAPI와 backend route 불일치 가능성, script의 compile 실패 은닉이 있다. |
| 사용자 인증 | 현재 코드에 잔존 | `AUTH_REQUIRED` 기본값 false지만 JWT·User·관리자 route가 남아 있다. 최종 제품에서는 제거한다. |
| Provider 연결 | ChatGPT OAuth/Codex Spike 구현·Windows 실제 로그인/Streaming/재시작/Logout 검증됨 | PKCE/state, Account ID/`exp`, Windows Credential Manager record, Refresh/401 재시도, Codex SSE Gateway와 Tauri Channel이 구현됐다. 실제 Windows 계정 로그인, 프롬프트 전송, Streaming 응답 표시, 앱 재시작 후 `connected` 복원, Logout 후 `disconnected` 전환과 Credential 두 slot 삭제를 확인했다. |
| Agent 실행 계층 | 후보 검토 전 | Google ADK Python을 우선 검토하지만 Custom LLM Adapter·Streaming·Tool Call·PyInstaller Spike 전에는 채택하지 않는다. |
| 학습 domain | 미구현 | LearningSession·Question·Answer 및 실행 metadata가 아직 없다. |
| 테스트 | Windows Rust 자동 검증 65개 통과·실제 Streaming 수동 통과·WSL 실행 차단 | state, Account ID/exp, Credential lifecycle, Refresh/rotation/concurrency, 401, SSE, cancel/stale/logout 테스트가 Windows에서 통과했다. Windows에서 실제 OAuth와 Streaming 응답도 통과했다. WSL에는 pkg-config·GTK/WebKit 개발 패키지가 없어 동일 suite를 실행할 수 없다. |

## 이번 전환에서 확인된 결정

- 앱은 한 기기 한 사용자의 개인 설치형 앱이며 앱 자체 인증은 없다.
- Provider는 사용자 설정으로 명시적으로 고르고 실패 시 자동 fallback하지 않는다.
- Credential은 OS 자격 증명 저장소에만 두고 SQLite에는 metadata만 둔다.
- ChatGPT OAuth·Token Refresh·Credential 저장·Provider 선택은 Tauri/Rust가 담당하고, Python Agent는 Rust Local Model Gateway용 Custom LLM Adapter로만 모델에 접근한다.
- Google ADK는 채택 전 후보이며, ADK Session·State·Event는 제품 데이터가 아닌 Agent 실행 Context로만 취급한다.
- v0.1.0 Agent 범위는 단일 Agent 또는 결정론적 Workflow로 제한한다.
- 모델 호출에는 선택된 자료와 최소 Context만 보내며 기본 Telemetry를 수집하지 않는다.
- v0.1.0은 설정, Provider metadata, LearningSession·Question·Answer, 최소 실행 metadata를 대상으로 한다.

## 남은 작업

- User/JWT/signup/admin/Item CRUD와 템플릿 화면·password recovery를 제거하거나 제품 구조로 교체한다.
- AppSetting, ModelProviderAccount, LearningSession, LearningQuestion, LearningAnswer, ExecutionRecord schema와 Alembic migration을 구현한다.
- Google ADK Python 도입 Spike를 수행한다. Custom LLM Adapter, Streaming, Tool Call, PyInstaller 패키징이 모두 검증되기 전에는 framework 채택을 확정하지 않는다.
- 선택된 자료·질문·답변·최소 Context를 사용하는 Learning Workflow와 상태 전이를 구현한다.
- WSL에서 native dependency를 갖춘 환경 또는 Windows에서 Rust 자동 test를 실행하고 결과를 기록한다.
- production frozen sidecar에서 기존 DB schema upgrade가 가능한 migration 경로를 결정하고 검증한다.
- Linux 외 macOS·Windows의 sidecar, socket, credential store, installer를 검증한다.
- v0.2.0의 Source/Concept/Mastery/Review 계열과 v0.3.0의 import/chunk 계열은 별도 migration으로 계획한다.
- Provider 상태 전이·Token Refresh·Credential 폐기·감사 기록의 30일 보존을 구현한다. v0.1.0 데이터 내보내기는 제공하지 않는다.
- 앱 제거 후 사용자 데이터 보존 정책은 별도 설치·제거 결정으로 남아 있다.
