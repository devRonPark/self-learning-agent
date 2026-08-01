# 개발 규칙

## 영구 규칙

- 한 기기 한 사용자라는 제품 경계를 유지한다. 새 route, table, UI가 앱 로그인·회원가입·역할·관리자 권한·다중 사용자 소유권을 다시 도입하면 위반이다.
- 원문 Credential을 SQLite, `.env`, 일반 설정 파일, React 상태·storage, FastAPI 응답, Rust command 응답, 로그에 저장하거나 전달하면 안 된다. Credential 저장과 접근은 OS 자격 증명 경계 안에서만 일어나야 한다.
- Provider 선택은 사용자 설정에서 결정한다. 실패 경로에서 다른 Provider나 endpoint로 자동 전환하는 코드는 허용하지 않는다.
- 학습 데이터 전송은 사용자가 고른 자료와 현재 Workflow에 필요한 최소 Context로 제한한다. 전송 payload에 전체 DB, 전체 History, 관련 없는 Source, 전체 로컬 경로, 로그가 포함되면 안 된다.
- SQLite schema 변경은 Alembic migration 파일로 재현 가능해야 하며, migration 전후의 데이터 보존·실패 경로를 검증하지 않은 변경은 통과시키지 않는다. 모델 정의만 바꾸고 migration을 생략하면 안 된다.
- FastAPI API 모델 변경 뒤에는 OpenAPI schema를 다시 생성하고 TypeScript 및 Rust client를 같은 생성 순서로 갱신한다. 생성 산출물에 수동 domain 로직을 넣지 않는다.
- Frontend는 HTTP API를 통해서만 학습 데이터와 설정을 다룬다. SQLite 파일과 OS Credential 저장소에 직접 접근하면 안 된다.
- Tauri는 native window, tray, sidecar lifecycle, local IPC만 소유한다. 학습 domain 규칙과 SQLite query를 Rust에 복제하지 않는다.
- sidecar는 readiness health check가 성공하기 전에는 정상 앱 상태로 취급하지 않으며, 종료 경로에서 child process와 Unix socket을 정리해야 한다.
- 기본 Telemetry를 추가하지 않는다. 새 원격 수집을 넣으려면 사용자가 별도로 정책을 확정해야 하며, 현재 Provider payload·학습 원문·Credential을 수집하는 방식은 금지한다.
- Google ADK Python은 도입하더라도 Agent 실행과 Workflow orchestration 계층에만 둔다. ADK가 직접 Provider OAuth·Token Refresh·Credential 저장·Provider 선택을 수행하거나, Rust Local Model Gateway 외의 모델 경로를 호출하면 위반이다.
- Google ADK/Python Agent에 Refresh Token과 API Key를 저장하거나 영구 전달하지 않는다. ADK Session·State·Event는 실행 Context이며 LearningSession·LearningQuestion·LearningAnswer·Review 계열의 Source of Truth가 아니다.
- v0.1.0 Agent는 단일 Agent 또는 결정론적 Workflow만 사용한다. 다중 Agent, A2A, MCP, Vertex AI Agent Engine, Cloud Session, Cloud Memory를 도입하면 범위 결정 없이 진행할 수 없다.
- ADK 버전은 검증된 버전으로 고정한다. 자동 Major Upgrade를 허용하지 않으며, Custom LLM Adapter·Streaming·Tool Call·PyInstaller 패키징 Spike가 성공하기 전에는 ADK를 채택 완료로 표시하지 않는다.

## 의존성과 구조

Python 의존성은 `fastapi/pyproject.toml`과 `fastapi/uv.lock`, Frontend 의존성은 `frontend/package.json`과 `frontend/bun.lock`, Rust 의존성은 `tauri/Cargo.toml`에서 관리한다. 같은 의존성을 별도 수기 목록에 추가하고 실제 manifest와 다르게 유지하면 안 된다.

FastAPI route는 `fastapi/app/api`, 환경·DB·보안 기반 코드는 `fastapi/app/core`, SQLModel은 `fastapi/app/models.py`, DB 동작은 `fastapi/app/crud.py`의 경계를 따른다. Frontend route는 `frontend/src/routes`, 재사용 화면은 `frontend/src/components`, 생성 API 호출은 `frontend/src/client`에 둔다. Tauri의 native 동작은 `tauri/src`에 두고 WebView 화면에 직접 DB 접근을 추가하지 않는다.

## 검증 게이트

- 의존성 설치 후 backend가 `/api/v1/health`를 응답하고 Tauri가 그 endpoint를 기다리는지 확인한다.
- API 모델이나 route를 바꾸면 `./scripts/generate-client.sh`를 실행하고 TypeScript lint와 Rust client compile 확인 결과를 검토한다.
- schema 변경은 빈 개발 DB에서 migration을 적용하고, 기존 DB에서 upgrade를 적용하며, 실패 시 원본 데이터가 보존되는지 확인한다.
- sidecar lifecycle 변경은 개발 모드와 패키지 모드에서 시작·health check·정상 종료·강제 종료를 각각 확인한다.
- Provider 연동 변경은 선택한 Provider 외 전송이 없는지, 로그와 응답에 Credential·전체 원문이 없는지, 실패 시 자동 fallback이 없는지 확인한다.
- Tauri에는 OAuth Probe·Credential lifecycle·Gateway·상태 전이 회귀 테스트가 있다. Frontend build와 FastAPI 실행 확인은 Rust test 통과와 별도의 증거로 기록하며, Windows MSVC 테스트와 WSL native toolchain 한계를 구분한다.

## 환경 설정

현재 코드가 읽는 `DATA_DIR`은 SQLite 디렉터리, `HOST`와 `PORT`는 local HTTP bind, `ENVIRONMENT`는 실행 모드, `PROJECT_NAME`과 `API_V1_STR`은 API 표면을 조정한다. Tauri production은 `DATA_DIR`, `HOST`, `PORT`를 sidecar에 전달한다. `AUTH_REQUIRED`, `SECRET_KEY`, `DEFAULT_USER_EMAIL`, `DEFAULT_USER_NAME`은 현재 템플릿의 legacy 인증 설정이며 새 제품 계약으로 사용하지 않는다. Secret을 설정 파일에 두는 방식으로 Provider Credential을 구현하면 안 된다.
