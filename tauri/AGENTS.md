# Tauri 데스크톱 셸 작업 규칙

## 범위

`tauri/`는 native window, system tray, Tauri command, local Unix socket server, FastAPI sidecar의 시작·health check·종료, package capability와 installer 설정을 소유한다. 최종 구조에서는 ChatGPT OAuth, Token Refresh, OS Credential 저장, Provider 선택과 Rust Local Model Gateway도 이 영역이 소유한다.

## 경계

이 영역은 LearningSession·Question·Answer의 domain 규칙, SQLite query, React 화면 상태, Python Agent orchestration을 소유하지 않는다. Rust code에 Python domain logic을 복제하거나 WebView·Python Agent·Google ADK에 Refresh Token이나 API Key를 반환하지 않는다.

## 지켜야 하는 상태

production에서는 sidecar에 앱 데이터 경로를 전달하고 health endpoint가 준비된 뒤 정상 실행으로 진행한다. 종료 시 sidecar child를 정리하고 runtime socket을 남기지 않는다. local socket은 window control 경계로만 사용하며 외부 네트워크 API로 넓히지 않는다. Tauri capability는 필요한 native 동작과 sidecar spawn만 허용해야 한다.

## 구현 방식

앱 entry는 `src/main.rs`에서 library `run`으로 이어지고, `src/lib.rs`가 setup·tray·window event·sidecar lifecycle을 조정한다. `src/socket_server.rs`는 Axum 기반 Unix socket server이고 `src/config.rs`는 환경 설정을 읽는다. `src/client`는 OpenAPI generator 산출물이다. 향후 Local Model Gateway가 추가되면 Python Agent와의 유일한 모델 접근 경계로 유지한다. Tauri config의 beforeDev/beforeBuild command와 externalBin 이름을 함께 바꾸지 않으면 실행·패키징이 어긋난다.

## 테스트

sidecar가 없는 개발 모드와 bundled binary가 있는 production 모드를 분리해 시작·health timeout·정상 종료·강제 종료를 확인한다. window socket의 잘못된 action, socket 부재, timeout, 이미 존재하는 socket 파일, Windows 종료 경로를 검증한다. Provider Credential·Token Refresh·명시적 Provider 선택과 Local Model Gateway를 추가할 때는 비밀값이 Rust 경계를 벗어나지 않는지 확인한다. package capability가 실제 sidecar 이름을 허용하는지도 확인한다.
Gateway HTTP는 `127.0.0.1`에만 bind하고 실행마다 Token과 port를 생성한다. `/health`와 모델·cancel route는 같은 Token으로 인증하며 Token·Prompt·Response 전문을 로그에 기록하지 않는다. 외부 SSE는 최소 Responses 이벤트로 변환하고 내부 `GatewayEnvelope`를 직접 노출하지 않는다. 종료 테스트는 진행 요청 취소, listener 종료, sidecar 종료와 port 재사용을 함께 확인한다.
