# Self Learning Agent

Tauri 2 + React + TypeScript + FastAPI + SQLite를 사용하는 개인 설치형 Self Learning Agent의 기반 저장소다. 현재 코드는 Tauri/FastAPI 템플릿의 사용자·아이템 예제를 포함하며, 제품 전환 작업에서 학습 세션과 Provider 연결 구조로 교체한다.

## 현재 구성

- Tauri 2: 데스크톱 실행, native window/tray, Python sidecar lifecycle, 패키징
- React + TypeScript: Tauri WebView 화면과 local API client
- FastAPI + Python: loopback HTTP API와 SQLite 접근
- SQLite + SQLModel + Alembic: local data와 schema migration
- OpenAPI: TypeScript/Rust client 생성의 입력

최종 제품에서는 앱 자체 회원가입·로그인·JWT·관리자·다중 사용자 기능을 사용하지 않는다. ChatGPT OAuth와 OpenAI-compatible endpoint는 Provider 연결이며, Credential·Token Refresh·Provider 선택은 Tauri/Rust가 소유한다. Python Agent는 Rust Local Model Gateway의 Custom LLM Adapter를 통해서만 모델에 접근한다.

## 개발환경

Rust toolchain, bun(Node.js 포함), uv(Python 3.11 이상)를 설치한다. 이후 저장소 루트에서 다음을 실행한다.

```bash
make setup
```

## 기본 실행

개발에서는 backend와 Tauri를 별도 터미널에서 실행한다.

```bash
# 터미널 1
make fastapi

# 터미널 2
make dev
```

FastAPI는 `127.0.0.1:1430`, Vite는 `localhost:1420`에서 실행된다. 개발 Tauri는 sidecar를 직접 실행하지 않으므로 FastAPI를 먼저 시작해야 한다. Frontend만 실행할 때는 `make dev-frontend`를 사용한다.

## 데이터와 migration

개발 SQLite는 프로젝트 `.data/app.db`에 생성되고, production에서는 Tauri가 OS별 app data directory를 `DATA_DIR`로 sidecar에 전달한다.

```bash
make init-db
```

개발 startup은 Alembic migration을 실행한다. 현재 frozen sidecar는 `create_all` 경로를 사용하므로, production schema upgrade는 아직 별도 검증이 필요하다.

## API client 생성

```bash
make generate-client
```

FastAPI OpenAPI → TypeScript client → Rust client 순서로 생성한다. backend route나 model을 바꾼 뒤 generated 결과를 직접 고치지 말고 이 명령으로 갱신한다.

## 패키징

```bash
make package-backend
make package
```

첫 명령은 PyInstaller sidecar를 만들고, 두 번째 명령은 Tauri installer를 생성한다. Linux·macOS·Windows 패키지는 각 운영체제에서 별도로 검증해야 한다.

## 문서

현재 제품 방향과 구현 상태는 `docs/` 아래 문서에 기록되어 있다. `docs/IPC.md`, `docs/data-management.md`, `FUTURE_WORK.md`는 기존 template 자료를 제품 방향에 맞춰 정리한 참고 문서이며, 사용자 인증·Item CRUD·예제 dashboard 설명은 최종 기능으로 간주하지 않는다.
