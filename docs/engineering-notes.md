# 작업 메모

## 데이터 경로가 실행 모드에 따라 달라진다

증상: 같은 소스라도 개발과 패키지 실행에서 서로 다른 SQLite 파일을 연다. 원인: 개발 명령은 프로젝트 `.data`를 `DATA_DIR`로 넘기고, production Tauri는 OS별 앱 데이터 디렉터리를 sidecar에 넘긴다. 대응: schema나 데이터 초기화 작업은 두 경로를 각각 대상으로 확인하고, 한 경로에서 만든 DB를 다른 경로의 검증 결과로 간주하지 않는다.

## sidecar를 먼저 실행해야 Tauri 개발 시작이 완전하지 않다

증상: `make dev`에서 Tauri가 backend 준비 실패로 종료될 수 있다. 원인: 개발 모드 Tauri는 sidecar를 직접 spawn하지 않고 이미 `127.0.0.1:1430`에서 실행 중인 FastAPI를 health check한다. 대응: 개발 시 먼저 `make fastapi`를 실행한 뒤 Tauri를 시작하고, standalone frontend가 필요하면 별도의 Vite 명령을 사용한다.

## production migration 경로를 그대로 믿으면 안 된다

현재 상태: `fastapi/app/prestart.py`는 개발·frozen sidecar 모두 Alembic `upgrade head`를 실행한다. startup migration이 실패하면 sidecar process가 종료되고 bind하지 않는다. 대응: 새 migration마다 빈 DB·기존 DB·실패 시 데이터 보존을 검증하고, 패키지에 migration resource가 포함되는지 별도로 확인한다.

## 생성 client는 backend schema의 파생 결과다

증상: backend route와 Frontend/Rust client가 서로 다른 endpoint나 operation ID를 가진다. 원인: `scripts/generate-client.sh`가 backend app에서 OpenAPI JSON을 만들고, 그 결과로 TypeScript와 Rust client를 순서대로 생성한다. 저장소의 `frontend/openapi.json`은 생성 산출물이므로 backend 코드와 달라질 수 있다. 대응: route·model 변경 뒤 script를 끝까지 실행하고 generated diff와 `cargo check` 결과를 확인한다. generated 파일만 고쳐 불일치를 숨기지 않는다.

## 현재 로그는 SQL parameter를 포함할 수 있다

증상: SQL과 parameter가 로그에 출력될 수 있다. 원인: `fastapi/app/core/db.py`가 `ENVIRONMENT == "local"`일 때 SQLAlchemy cursor event를 연결하고, Tauri production sidecar는 현재 `ENVIRONMENT`를 전달하지 않아 FastAPI 기본값 `local`을 사용할 수 있기 때문이다. 대응: Provider Credential이나 학습 원문을 SQL parameter로 직접 넣지 말고, production sidecar의 환경값과 logging 정책을 바꿀 때 민감정보가 남지 않는지 확인한다. 제품 정책상 Token·API Key·전체 학습 원문·전체 모델 응답은 로그에 남기지 않는다.

## Unix socket은 local IPC이지 인증 수단이 아니다

증상: FastAPI가 socket 파일을 찾지 못하면 창 제어 요청이 503을 반환하고, 연결이 지연되면 504를 반환한다. 원인: FastAPI가 runtime 디렉터리의 고정 socket 경로에 raw Unix socket으로 연결하고 Tauri가 그 위에서 HTTP를 처리한다. 대응: socket 경로·권한·기존 파일 정리·timeout을 함께 확인한다. 이 경계가 외부 입력을 받도록 넓어질 때는 별도의 인증 정책 없이는 허용하지 않는다.

## 앱 종료와 socket 정리는 별도 lifecycle이다

증상: Tauri 창이 닫혀도 socket server thread가 즉시 종료된다고 보장되지 않는다. 원인: 현재 `lib.rs`의 창 종료 경로는 sidecar를 멈추지만 socket server의 shutdown signal은 Ctrl+C 또는 SIGTERM을 기다리고, socket 파일 삭제도 server가 반환할 때 수행된다. 대응: lifecycle을 바꿀 때 sidecar 종료와 socket server 종료를 각각 검증하고, 정상 종료·강제 종료·이미 존재하는 socket 파일을 모두 확인한다.

## 검증 환경별 테스트 차이

증상: Rust 회귀 테스트는 존재하지만 WSL에서 `cc` linker 또는 native dependency가 없으면 컴파일 단계에서 실행되지 않는다. 원인: Tauri 테스트가 Linux native toolchain과 Windows Credential 경계를 함께 포함하기 때문이다. 대응: WSL 실패를 통과로 기록하지 말고, Frontend build·formatter 결과와 분리해 기록한다. 최종 Provider·Credential 검증은 Windows MSVC 환경의 `cargo test`와 실제 OAuth·재시작·logout 수동 확인으로 완료한다.
## Gateway의 sidecar 환경 전달 순서

증상: Python sidecar가 Gateway URL 또는 Token 없이 시작하면 내부 모델 호출을 할 수 없다. 원인은 Tauri setup이 Gateway를 sidecar보다 늦게 열거나 production spawn 환경에 실행 정보를 추가하지 않는 것이다. 대응: Gateway bind와 Token 생성이 먼저 성공한 뒤에만 sidecar를 spawn하고 `LOCAL_MODEL_GATEWAY_URL`, `LOCAL_MODEL_GATEWAY_TOKEN`을 전달한다. 값이 로그나 파일에 출력되지 않는지 확인한다.

## Gateway 종료와 port 재사용

증상: 앱을 닫은 직후 같은 ephemeral port를 다시 열 수 없거나 진행 요청이 남는다. 원인은 HTTP stream, request cancellation, listener, sidecar 종료가 서로 다른 lifecycle로 처리되는 것이다. 대응: 새 요청 차단 → 진행 요청 취소 → stream 종료 → listener 종료 → sidecar 종료 순서를 지키고 최대 5초 안에 port를 재bind하는 테스트를 실행한다.
