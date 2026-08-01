# 시스템 구성

## 현재 코드로 확인된 사실

제품은 하나의 Tauri 데스크톱 프로세스와 그 안의 React WebView, 별도 FastAPI Python 프로세스로 나뉜다. React는 Tauri가 전달한 동적 loopback 주소의 FastAPI를 호출하고, Tauri Rust 코드는 native window·tray·sidecar lifecycle을 담당한다. FastAPI가 창 제어를 요청할 때는 runtime 디렉터리의 `tauri-fastapi.sock` Unix socket으로 Tauri에 HTTP 형식의 메시지를 보낸다.

개발에서는 Vite HMR을 사용하고 Tauri가 `uv run python -m app.main`을 sidecar로 직접 실행한다. 배포에서는 Tauri가 PyInstaller로 만든 `fastapi-server`를 sidecar로 실행하고, Tauri 앱 데이터 경로를 `DATA_DIR`로 전달한다. FastAPI는 개발·frozen 양쪽에서 Alembic `upgrade head`와 초기화가 끝난 뒤에만 `127.0.0.1:0`에 bind하며, stdout의 단일 `bound` JSON을 받은 Tauri가 실제 주소의 `/api/v1/health`를 확인한 뒤 준비 완료로 간주한다. 종료 시 인증된 내부 종료 API를 요청하고 최대 5초 대기한 뒤 필요한 경우 Windows 프로세스 트리를 강제 종료한다.

FastAPI startup은 개발·frozen 양쪽에서 bind 전에 Alembic `upgrade head`와 초기 데이터 처리를 먼저 수행한다. frozen sidecar는 패키지에 포함된 `alembic.ini`와 migration resource를 사용한다. migration이 실패하면 요청을 받기 전에 sidecar가 종료된다. 현재 초기 데이터는 인증이 꺼진 경우 `local@desktop.app` 기본 사용자를 만든다. 이 사용자는 현재 템플릿 동작이며 최종 제품의 사용자 모델로 확정된 것이 아니다.

## 목표 구성

최종 구성도 같은 세 경계를 유지한다. React는 학습 세션 화면과 설정을 제공하고, Python Agent는 실행과 Workflow orchestration을 담당하며, SQLite는 제품 domain의 영구 저장을 담당한다. Tauri/Rust는 실행·패키징·native window·sidecar lifecycle과 ChatGPT OAuth·Token Refresh·Credential 저장·Provider 선택을 맡는다. Rust Local Model Gateway가 선택된 Provider에 접근하는 경계이며, Python Agent는 그 Gateway를 호출하는 Custom LLM Adapter를 통해서만 모델에 접근한다. Provider 연결 정보의 비밀값은 OS 자격 증명 저장소를 지나며 SQLite에는 비밀이 아닌 metadata만 남긴다.

모델 요청의 흐름은 다음과 같다.

1. 사용자가 화면에서 Provider와 학습 범위를 명시적으로 선택한다.
2. 화면은 선택된 학습 자료, 현재 질문·답변, 평가에 필요한 최소 Context와 Workflow 정보를 local backend에 전달한다.
3. Python Agent는 실행 Context를 만들고 Custom LLM Adapter를 통해 Rust Local Model Gateway를 호출한다. Credential 접근, Token Refresh, Provider 선택은 Tauri/Rust 경계를 넘지 않는다.
4. Gateway가 선택된 Provider에 요청한 결과를 Agent가 질문 평가나 feedback으로 변환하고, 세션·질문·답변과 실행 metadata를 SQLite에 기록한다.
5. 화면은 구조화된 결과를 표시한다. 전체 Prompt와 전체 응답은 기본 실행 기록으로 저장하지 않는다.

Google ADK Python은 Agent 실행과 Workflow orchestration 계층의 후보로 우선 검토한다. 채택하더라도 ADK는 Rust Local Model Gateway용 Custom LLM Adapter만 사용하고, ADK Session·State·Event는 실행 Context일 뿐 제품 데이터의 Source of Truth가 아니다. v0.1.0은 단일 Agent 또는 결정론적 Workflow만 허용한다. 다중 Agent, A2A, MCP, Vertex AI Agent Engine, Cloud Session, Cloud Memory는 구성에 포함하지 않는다. ADK 채택은 Custom LLM Adapter, Streaming, Tool Call, PyInstaller 패키징 Spike가 성공한 뒤 확정한다.

현재 코드에는 ChatGPT OAuth·Credential lifecycle·Codex Gateway Spike와 Tauri 상태 화면, Provider metadata·audit event API가 구현되어 있다. 앱 복원은 Credential 복원·필요한 Refresh 뒤 `GET https://chatgpt.com/backend-api/models` 인증 Probe를 거쳐야만 connected가 된다. Probe 401과 손상·읽기 불가 Credential은 OS Credential cleanup을 수행하며, cleanup 실패는 다음 `get_auth_status` 호출에서 `credential_delete_failed`로 반환된다. Google ADK, Learning Workflow와 최종 Learning domain은 아직 구현되어 있지 않다. 현재 HTTP API에는 여전히 사용자·아이템 템플릿 route도 남아 있으므로, 목표 학습 흐름과 현재 화면을 같은 것으로 간주하지 않는다.

## 구성 요소와 의존 방향

- `tauri/` → React 정적 산출물을 표시하고 FastAPI sidecar를 시작·감시·종료한다. 데이터 규칙과 Provider 호출을 소유하지 않는다.
- `frontend/` → 사용자 입력·화면 상태·local backend API 호출을 소유한다. SQLite와 원문 Credential에 직접 접근하지 않는다.
- `fastapi/` → HTTP 계약, migration, SQLite 접근, 향후 학습 Workflow와 Provider 조정을 소유한다. Tauri native API를 직접 호출하지 않고 socket 경계를 사용한다.
- `tauri/src/client/` 및 `frontend/src/client/` → OpenAPI에서 파생된 타입·호출 코드다. 수동으로 domain 규칙을 추가하는 장소가 아니다.
- `scripts/generate-client.sh` → FastAPI OpenAPI를 입력으로 TypeScript와 Rust client를 갱신한다.

세 영역 사이에서 HTTP JSON, 환경변수, OpenAPI schema, Unix socket 메시지만 경계를 넘는다. SQLite 파일, OS Credential, 애플리케이션 로그는 React나 외부 Provider에 직접 노출하지 않는다.

## Rust Local Model Gateway 흐름

Tauri setup은 Rust Gateway를 먼저 `127.0.0.1:0`에 열고 실행 단위의 URL과 Bearer Token을 준비한다. production sidecar를 spawn할 때 이 값을 `LOCAL_MODEL_GATEWAY_URL`과 `LOCAL_MODEL_GATEWAY_TOKEN` 환경변수로 전달한다. Python이 `/v1/responses`를 호출하면 Gateway가 인증·UUID·stream·model allowlist를 검증한 뒤 현재 AppState의 선택된 ChatGPT OAuth 경로를 실행한다. Rust가 Provider 전용 Header와 Credential을 추가하고 외부 SSE를 최소 OpenAI Responses SSE로 변환한다.

Gateway는 전체 모델 요청을 한 번에 하나만 실행한다. 두 번째 요청은 `409 busy`로 끝나며 queue가 없다. Streaming 연결 종료 또는 명시적 cancel은 AppState의 cancellation signal을 외부 HTTP stream까지 전달한다. 앱 종료는 새 요청 차단, 진행 요청 취소, stream과 Gateway listener 종료, sidecar 종료 순서로 진행하며 최대 5초의 정리 제한을 둔다.
