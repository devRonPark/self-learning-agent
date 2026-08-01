# 현재 상태

## 코드로 확인된 현재 상태

| 영역 | 상태 | 근거와 한계 |
|---|---|---|
| Tauri 데스크톱 실행 | OAuth Spike 리뷰 보완 구현됨·실제 계정 수동 재검증 대기 | 복원 Probe, Credential cleanup 오류 전파, 실행 상태 계약, startup sidecar Event 경계를 보완했다. 2026-08-01 Windows MSVC Rust suite 83개가 package sidecar 요구를 비활성화한 설정에서 통과했고, 실제 계정의 복원 Probe를 다시 확인해야 한다. |
| Python sidecar | migration/provider 기반 검증됨·목표 domain 미구현 | 2026-08-01 pytest 5 passed, ruff passed, 빈/기존 DB migration, metadata upsert, auth 401/403, audit idempotency, retention non-blocking을 확인했다. 학습 Workflow와 Provider Gateway는 없다. |
| React 화면 | ChatGPT OAuth Spike 구현·build 및 mock UI E2E 통과·실계정 재검증 대기 | 기존 로그인·회원가입·관리자·Item route와 브라우저 Token 경계를 제거하고 Tauri Command/Event/Channel 화면으로 교체했다. 2026-08-01 Frontend build와 tauri-driver mock UI E2E(연결·Streaming·재시작 복원·logout)가 통과했고, 실계정 외부 OAuth는 별도 확인이 필요하다. |
| SQLite | 템플릿 구현 | SQLModel/Alembic과 User/Item schema가 있으나 목표 학습 schema는 없다. |
| OpenAPI client 생성 | 현재 계약 일치 확인 | backend `app.openapi()`와 checked-in `frontend/openapi.json`의 semantic JSON이 일치했고, Frontend TypeScript build 및 Tauri `cargo check`가 통과했다. 생성 script는 Rust compile 실패를 경고로 숨길 수 있어 exit status를 별도로 확인해야 한다. |
| 사용자 인증 | 현재 코드에 잔존 | `AUTH_REQUIRED` 기본값 false지만 JWT·User·관리자 route가 남아 있다. 최종 제품에서는 제거한다. |
| Provider 연결 | ChatGPT OAuth/Codex Spike 리뷰 보완 구현됨·실계정 재검증 대기 | PKCE/state, Account ID/`exp`, Windows Credential Manager record, Refresh/401 재시도, Codex SSE Gateway와 Tauri Channel 및 복원 Probe가 구현됐다. 기존 Windows 실계정 증거는 있으나 수정 후 재시작 복원·logout을 다시 확인해야 한다. |
| Agent 실행 계층 | 후보 검토 전 | Google ADK Python을 우선 검토하지만 Custom LLM Adapter·Streaming·Tool Call·PyInstaller Spike 전에는 채택하지 않는다. |
| 학습 domain | 미구현 | LearningSession·Question·Answer 및 실행 metadata가 아직 없다. |
| 테스트 | 자동 검증 통과·실계정 수동 대기 | 2026-08-01 `ruff`, pytest 5개, `cargo fmt --check`, Windows MSVC `cargo check`와 `cargo test` 83개, Frontend build, OpenAPI semantic contract가 통과했다. migration 실패 시 invalid `DATA_DIR` process exit/no bind도 확인했다. Unix socket cleanup test와 실제 외부 OAuth·Windows Credential Manager 실계정 증거는 별도로 남아 있지 않다. |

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

- Windows에서 실제 OAuth·Streaming·재시작·Logout을 리뷰 보완 코드 기준으로 재검증한다.
- 검증 결과를 PR #1에 반영하고 Ready for review로 전환한다. merge는 별도 승인 후 수행한다.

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
## Rust Local Model Gateway 이번 구현

Gateway HTTP 계약은 구현되었다. Rust는 `127.0.0.1:0`에 실행 단위 port와 Bearer Token을 만들고 production sidecar에 URL·Token을 환경변수로 전달한다. `/health`, `/v1/responses`, `/v1/responses/{request_id}/cancel` 인증·입력 검증·model allowlist·단일 요청 busy 정책·OpenAI Responses 최소 SSE·연결 종료 취소·5초 종료 정리를 포함한다. Python Test Client는 health·SSE·cancel 호출과 계약 테스트를 제공한다.

2026-08-01 자동 증거: Rust 전체 `cargo test` 88 passed, `cargo fmt --check` passed, Python 전체 pytest 7 passed, `ruff check app tests` passed. Rust 통합 테스트에서 인증 없는 health `401`, mock Streaming 이벤트, active cancel `202`, 취소 SSE 종료, 종료 후 port 재bind를 확인했다. 실제 Windows Credential Manager를 사용하는 외부 ChatGPT OAuth·Refresh·Provider streaming은 별도 수동 검증으로 남아 있다.
