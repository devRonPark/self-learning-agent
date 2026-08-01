# 운영 절차

## 사전 요구사항

Linux, macOS 또는 Windows에서 Rust toolchain, bun(Node.js 포함), uv(Python 3.11 이상)를 준비한다. Tauri CLI는 저장소의 setup 명령이 cargo로 설치하므로 Rust가 먼저 있어야 한다. 네트워크가 필요한 dependency 설치가 끝나야 backend·Frontend·Tauri를 실행할 수 있다.

## 최초 설치

저장소 루트에서 다음 순서로 실행한다.

```bash
make setup
```

이 명령은 Tauri CLI를 설치하고 `frontend`에서 bun dependency를 설치한 뒤 `fastapi`에서 uv dependency를 동기화한다. 이 순서를 건너뛰면 이후 Make target이 필요한 명령이나 package를 찾지 못할 수 있다.

## 개발 실행

첫 번째 터미널에서 backend를 실행한다.

```bash
make fastapi
```

두 번째 터미널에서 Tauri와 Vite를 실행한다.

```bash
make dev
```

개발 모드에서는 Tauri가 `uv run python -m app.main`으로 FastAPI sidecar를 직접 실행하고, Vite는 Frontend HMR만 담당한다. Sidecar는 동적 loopback 포트를 사용하므로 고정 backend 포트를 먼저 열 필요가 없다. Frontend는 Tauri가 bound 메시지와 health check를 완료한 뒤에만 API 요청을 시작한다.

## DB 초기화와 경로

```bash
make init-db
```

이 명령은 개발 `DATA_DIR=$(프로젝트 루트)/.data`에서 migration과 초기 데이터를 실행한다. FastAPI startup도 같은 prestart 흐름을 실행한다. 패키지 실행에서는 Tauri가 OS별 app data directory를 `DATA_DIR`로 전달한다. 개발 DB를 삭제하거나 복사할 때는 `.data/app.db`, WAL, SHM 파일을 함께 고려한다.

## API client 생성

```bash
make generate-client
```

실행 순서는 FastAPI app에서 OpenAPI JSON 생성, Frontend TypeScript client 생성 및 lint, Rust client 생성, 불필요한 Rust generator 산출물 정리, Tauri `cargo check` 확인이다. 현재 script는 `cargo check` 실패를 경고로 출력하고도 종료 상태는 성공으로 남길 수 있으므로, 출력만 보고 검증 통과로 간주하지 말고 실제 exit status와 compiler output을 확인한다. backend route·model을 바꾼 뒤 이 명령을 실행하지 않으면 두 소비자 client가 오래된 계약을 가리킬 수 있다.

## 패키징

```bash
make package-backend
make package
```

첫 명령은 PyInstaller sidecar를 만들고 `tauri/binaries/fastapi-server*`에 배치한다. 두 번째 명령은 그 sidecar를 포함해 Tauri installer를 만든다. `make package`는 backend package가 먼저 있어야 하며, 결과는 `tauri/target/release/bundle/` 아래에 생성된다. Windows installer는 Windows 환경에서 별도로 검증해야 한다.

## 확인할 환경값

`DATA_DIR`은 DB가 생성될 디렉터리, `HOST`와 `PORT`는 local backend bind, `ENVIRONMENT`는 local/development/production 구분이다. `PROJECT_NAME`, `API_V1_STR`, `DATABASE_NAME`은 API 이름·prefix·DB 파일명을 조정한다. Tauri가 production sidecar에 전달하는 `DATA_DIR`, `HOST`, `PORT`가 실제 기대 경로와 일치하는지 패키지 실행 때 확인한다. 현재 `AUTH_REQUIRED` 및 JWT 관련 환경값은 legacy template 설정이므로 Provider Credential 설정에 재사용하지 않는다.

## 현재 검증 한계

Tauri Rust 회귀 테스트와 Frontend build는 저장소에 존재하지만, WSL에서는 C linker/native dependency가 없어 Rust 전체 suite를 실행하지 못할 수 있다. 이 경우 WSL 실패를 통과로 기록하지 않고 Windows MSVC 환경에서 `cargo test --manifest-path tauri/Cargo.toml`를 다시 실행한다. `make fastapi`와 `make dev`는 각각 별도 터미널에서 실행하며, 실제 Provider OAuth·재시작 복원·Streaming·logout은 자동 build와 별도의 수동 검증이다.

## Local Model Gateway 실행 환경

Tauri는 setup 단계에서 Gateway를 먼저 열고 production sidecar에 `LOCAL_MODEL_GATEWAY_URL`과 `LOCAL_MODEL_GATEWAY_TOKEN`을 전달한다. 두 값은 실행마다 달라지며 파일이나 로그에 저장하지 않는다. Python Test Client는 이 환경변수를 읽어 사용한다.

```text
LOCAL_MODEL_GATEWAY_URL=http://127.0.0.1:<ephemeral-port>
LOCAL_MODEL_GATEWAY_TOKEN=<execution-scoped-token>
```

Gateway 계약은 Rust test와 `fastapi` 디렉터리의 `uv run pytest tests/test_gateway_client.py`로 확인한다. bundled sidecar가 없는 Rust-only 환경에서는 `TAURI_CONFIG='{"bundle":{"externalBin":[]}}'`를 사용해 build script의 resource 검사만 비활성화한다. 이 설정은 package 검증을 대체하지 않는다.
