# 프로세스 통신

## 경계

개발과 배포 모두 세 영역이 협력한다.

```text
React WebView ── HTTP ──> FastAPI sidecar ── Unix socket ──> Tauri/Rust
       │                         │                              │
       └──── Tauri command/IPC ──┴──────────── native window/tray
```

React는 학습 데이터와 설정을 FastAPI local HTTP API로 요청한다. Tauri command는 window·tray 같은 native 동작에 사용한다. FastAPI는 창 상태 변경이 필요할 때 runtime directory의 `tauri-fastapi.sock`으로 Tauri에 요청한다. SQLite 파일과 OS Credential은 이 통신 payload에 포함하지 않는다.

## 개발 모드

`make dev`가 Vite HMR과 Tauri를 실행하고, Tauri가 개발 sidecar를 `uv run python -m app.main`으로 직접 spawn한다. Sidecar는 `127.0.0.1:0`에 bind한 뒤 stdout에 단일 `bound` JSON을 출력하며, Tauri는 실제 주소의 `/api/v1/health`를 확인해 backend가 준비될 때까지 Frontend 요청을 차단한다.

## 배포 모드

패키징 시 PyInstaller로 만든 `fastapi-server`가 Tauri sidecar로 포함된다. Tauri는 앱 data directory를 `DATA_DIR`, loopback bind를 `HOST`와 `PORT`로 전달한 뒤 같은 health endpoint를 확인한다. 앱 종료 시 sidecar에 graceful stop을 시도하고, socket server 종료와 socket 파일 제거도 별도로 확인해야 한다.

## 오류 경계

health가 준비되지 않으면 Tauri startup은 실패한다. FastAPI의 window request는 socket 부재·연결 거부를 503, timeout을 504로 변환한다. socket에서 성공 응답을 받지 못한 현재 구현은 500으로 변환한다. 이 IPC는 local window control용이며 Provider 모델 호출이나 학습 데이터 전체 전달에 사용하지 않는다.
