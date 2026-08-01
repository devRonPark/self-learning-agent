# 해결되지 않은 문제

## Git 실행 파일은 설치되어 있으나 현재 Codex 프로세스의 PATH가 오래된 상태

- 확인일: 2026-08-01
- 증상: `git` 명령은 찾지 못했지만 `C:\Program Files\Git\cmd\git.exe`는 존재하고 `git version 2.55.0.windows.3`을 반환함.
- 원인: 사용자 PATH에는 `C:\Program Files\Git\cmd`가 이미 등록되어 있으나, 현재 Codex/PowerShell 프로세스가 시작될 때의 PATH에는 해당 항목이 반영되지 않음.
- 영향: ready 작업이 Git 미설치로 오판되어 중단될 수 있음. Git 재설치가 필요한 상태는 아님.
- 해결/운영: 새 Codex 세션 또는 새 PowerShell 프로세스를 시작해 PATH를 다시 읽는다. 세션을 재시작하기 전에는 `C:\Program Files\Git\cmd\git.exe`를 명시해 저장소를 확인한다.

## Code Review Graph Git hook 미설치

- 조건: Windows 환경에서 `code-review-graph install --platform codex` 실행.
- 증상: `git` 실행 파일을 찾지 못해 `.git/hooks` fallback도 실패하고 Git hook 설치를 건너뜀.
- 영향: Codex MCP 연동과 수동 `code-review-graph build`는 동작하지만, Git hook 기반의 증분 그래프 갱신은 설정되지 않음.
- 현재 상태: 사용자 MCP 설정과 최초 그래프 빌드는 완료됨. Git 설치 또는 PATH 설정 후 설치 명령을 다시 실행하면 hook 설정을 재시도할 수 있음.

## PR #1 리뷰 보완 코드의 Windows 재검증

- 조건: WSL에서 PR #1 리뷰 보완 Rust 테스트를 실행할 때.
- 증상: 시스템 C linker `cc`가 없어 `cargo test --manifest-path tauri/Cargo.toml`가 컴파일 단계에서 종료된다.
- 영향: Probe·Credential cleanup·상태 전이 회귀 테스트의 WSL 실행 증거를 만들 수 없다.
- 현재 대응: 2026-08-01 Windows 폴더에서 formatter, Frontend build, 임시 `DATA_DIR`의 FastAPI health smoke(HTTP 200)가 통과했다. package sidecar 실행 파일이 없어 기본 Tauri build 단계는 외부 binary 확인에서 중단되므로, `TAURI_CONFIG`로 externalBin 요구를 비활성화한 Windows MSVC `cargo test`가 78 passed였다. Unix socket cleanup test는 Windows에서 실행하지 않았고 통과로 기록하지 않는다. 실제 OAuth·Streaming·재시작·logout 수동 확인만 남아 있다.
- 주의: WSL 테스트 차단을 통과로 기록하지 않는다.
- 추가 검증: `scripts/run-tauri-e2e.ps1`가 `tauri-driver`와 mock OAuth 환경에서 연결·Streaming·재시작 복원·logout UI 흐름을 통과했다. 이 결과는 실계정 외부 OAuth 성공을 증명하지 않는다.

## Frozen sidecar migration resource 포함 검증 필요

- 조건: PyInstaller로 패키지한 sidecar가 기존 DB를 열 때.
- 현재 상태: `prestart.py`는 frozen 상태에서도 Alembic `upgrade head`를 실행하며, invalid data path 검증에서 process exit와 bind 전 실패를 확인했다.
- 남은 영향: PyInstaller 산출물에 `alembic.ini`와 migration script가 실제 포함되는지, packaged 기존 DB upgrade와 backup/rollback을 아직 실행하지 않았다.
- 가능한 방향: frozen build 산출물에서 startup upgrade·backup·실패 복구를 검증한다.

## 목표 Learning domain 자동 테스트 부재

- 조건: backend route, SQLite schema, generated client, Tauri lifecycle을 변경할 때.
- 현재 상태: migration/provider/audit 회귀 pytest 5개와 Windows Rust 회귀 suite 83개가 존재하고 통과했다.
- 남은 영향: LearningSession·Question·Answer와 최종 Workflow는 아직 구현·자동 검증 대상이 아니다.
- 가능한 방향: 목표 domain 구현 시 migration·계약·Provider 전송 범위·sidecar lifecycle test를 확장한다.

## Provider와 학습 Workflow의 범위가 분리되어 있음

- 조건: 현재 branch의 제품 기능을 판단할 때.
- 증상: ChatGPT OAuth, OS Credential backend, Provider 선택, Model Gateway는 Spike branch에 구현되어 있고, LearningSession·Question·Answer는 아직 없다.
- 영향: Spike의 Provider 검증을 학습 제품 완성으로 오인할 수 있다.
- 지금 해결하지 않은 이유: 승인된 Spike 범위에서 SQLite metadata, 학습 schema, Agent 기능은 의도적으로 제외했다.
- 가능한 방향: Spike 완료 후 별도 범위에서 학습 schema와 Workflow를 설계한다.

## OpenAPI 산출물과 route 변경 가능성

- 조건: backend route를 추가·삭제한 뒤 생성 client를 갱신하지 않을 때.
- 증상: checked-in `frontend/openapi.json`과 실제 FastAPI route가 달라질 수 있고, generated TypeScript/Rust client가 오래된 endpoint를 계속 노출할 수 있다.
- 영향: 화면과 backend가 다른 계약을 사용하거나 제거 대상 template endpoint가 새 기능에서 재사용될 수 있다.
- 지금 해결하지 않은 이유: 이번 작업은 생성 산출물을 갱신하지 않았고, target API가 아직 구현되지 않았다.
- 가능한 방향: backend 변경을 source로 삼아 generation script를 실행하고 generated diff·lint·Rust compile을 하나의 검증 묶음으로 관리한다.

## Agent framework 채택 전 검증 필요

- 조건: Python Agent 실행 계층을 구현할 때.
- 증상: Google ADK Python은 현재 저장소에 없고, Rust Local Model Gateway용 Custom LLM Adapter·Streaming·Tool Call·PyInstaller 패키징의 호환성도 확인되지 않았다.
- 영향: ADK를 먼저 고정하면 모델 접근·패키징·실행 Context의 경계가 제품 원칙과 다르게 굳어질 수 있다.
- 지금 해결하지 않은 이유: 이번 PR #1 보완은 OAuth/Codex Spike이며, 실제 adapter와 package를 검증하는 Agent framework Spike는 별도 범위다.
- 가능한 방향: 검증된 ADK 버전을 고정한 단일 Agent 또는 결정론적 Workflow Spike를 만들고, 성공 조건을 통과한 뒤에만 의존성으로 채택한다.

## 패키지 실행에서 SQL parameter 로그가 남을 수 있음

- 조건: Tauri가 `ENVIRONMENT` 없이 production sidecar를 실행할 때.
- 증상: FastAPI 기본 환경이 `local`이어서 SQLAlchemy event logger가 parameter를 출력할 수 있다.
- 영향: 학습 원문이나 Provider 관련 값이 SQL parameter로 저장되면 로그에 노출될 수 있다.
- 지금 해결하지 않은 이유: 이번 PR #1 보완은 OAuth/Codex 경계이며, production logging 설정과 민감정보 redaction은 별도 범위다.
- 가능한 방향: production 환경값을 명시하고 SQL parameter logging을 끄거나 redaction한 뒤 packaged sidecar 로그를 검증한다.

## Tauri 종료 시 Unix socket 정리 보장 부재

- 조건: 창 닫기 또는 tray 종료로 Tauri 앱을 끝낼 때.
- 증상: 현재 종료 경로는 sidecar를 중지하지만 socket server가 자체 shutdown signal을 받을 때까지 기다릴 수 있다.
- 영향: stale socket 파일이 다음 실행을 방해하거나, 이전 프로세스가 남아 local IPC가 잘못된 대상에 연결될 수 있다.
- 지금 해결하지 않은 이유: 이번 PR #1 보완은 OAuth/Codex 경계이며, socket server의 명시적 종료 신호와 플랫폼별 lifecycle은 별도 범위다.
- 가능한 방향: Tauri 종료 경로에서 socket server shutdown을 명시적으로 전달하고 정상·강제 종료를 테스트한다.

## 현재 HTTP 계약과 OpenAPI 산출물 불일치

- 조건: `window.py`의 endpoint나 generated client를 소비할 때.
- 증상: window module의 GET health handler가 앱 health와 같은 `/api/v1/health` 경로를 사용하고, checked-in OpenAPI에는 window route가 없다.
- 영향: consumer가 존재하지 않는 `/api/v1/window/health`를 호출하거나, stale generated client로 template API를 계속 사용할 수 있다.
- 지금 해결하지 않은 이유: target API를 아직 구현하지 않았고 이번 PR #1 보완은 현재 route 코드나 generated client를 변경하지 않는다.
- 가능한 방향: target API를 정한 뒤 route prefix·operation ID를 정리하고 OpenAPI·TypeScript·Rust client를 한 번에 다시 생성한다.

## WSL Tauri native test dependency 부재

- 조건: WSL에서 `cargo test --manifest-path tauri/Cargo.toml`을 실행할 때.
- 증상: 사용자 공간 GCC/linker는 준비할 수 있었지만 `pkg-config`와 GTK/WebKit 개발 패키지가 없어 `glib-sys`, `gobject-sys`, `gdk-sys` build script가 중단된다.
- 영향: OAuth·Credential·JWT·Refresh·Gateway·AppState의 Rust 테스트 소스는 존재하지만 WSL에서 전체 실행 결과를 만들 수 없다.
- 지금 해결하지 않은 이유: 시스템 패키지 설치 권한이 없고, Linux native dependency를 Spike 범위에 추가하지 않는다. OS Credential과 최종 개발 빌드의 검증 대상은 Windows 10/11이다.
- 가능한 방향: Windows MSVC 환경에서 `cargo test`/`cargo check`를 실행하거나, 별도 권한으로 WSL native development packages를 준비한 뒤 동일 명령을 재실행한다.
