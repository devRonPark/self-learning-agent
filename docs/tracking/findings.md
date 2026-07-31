# 해결되지 않은 문제

## Frozen sidecar의 schema upgrade 보장 부재

- 조건: PyInstaller로 패키지한 sidecar가 기존 DB를 열 때.
- 증상: `prestart.py`는 frozen 상태에서 Alembic upgrade 대신 `SQLModel.metadata.create_all`을 실행한다.
- 영향: 기존 사용자의 schema 변경이 migration history에 따라 적용되지 않아 새 기능이 실패하거나 데이터 변환이 누락될 수 있다.
- 지금 해결하지 않은 이유: 이번 작업은 코드 변경 없는 구조 전환이며, production migration 정책과 rollback 전략을 아직 구현·검증하지 않았다.
- 가능한 방향: frozen build에도 versioned migration을 포함하고 startup upgrade·backup·실패 복구를 검증한다.

## 애플리케이션 자동 테스트 부재

- 조건: backend route, SQLite schema, generated client, Tauri lifecycle을 변경할 때.
- 증상: 저장소에서 애플리케이션 test를 찾을 수 없고 PyInstaller spec만 존재한다.
- 영향: 인증 제거, Provider payload 제한, migration, sidecar 종료 같은 고위험 변경이 실행 확인만으로 통과할 수 있다.
- 지금 해결하지 않은 이유: 테스트 전략과 첫 제품 domain이 아직 구현되지 않았으며 이번 범위는 문서 작성이다.
- 가능한 방향: migration·계약·Provider 전송 범위·sidecar lifecycle을 우선하는 자동 test를 추가한다.

## Provider와 학습 Workflow가 아직 구현되지 않음

- 조건: 현재 branch의 제품 기능을 판단할 때.
- 증상: ChatGPT OAuth, OS Credential backend, Provider 선택, Model Gateway, LearningSession·Question·Answer가 코드에 없다.
- 영향: 현재 template 화면을 제품 완성으로 오인하거나, 인증·Provider·학습 data 경계를 구현 근거 없이 확정할 수 있다.
- 지금 해결하지 않은 이유: migration은 코드를 바꾸지 않으며, 이후 구현 순서와 세부 API 계약이 남아 있다.
- 가능한 방향: 먼저 Credential 저장·Provider 선택·최소 학습 schema의 세 경계를 설계한 뒤 단계별 migration과 test를 추가한다.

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
- 지금 해결하지 않은 이유: 이번 작업은 코드 변경 없는 문서 전환이며, 실제 adapter와 package를 검증하는 Spike가 별도 작업이다.
- 가능한 방향: 검증된 ADK 버전을 고정한 단일 Agent 또는 결정론적 Workflow Spike를 만들고, 성공 조건을 통과한 뒤에만 의존성으로 채택한다.

## 패키지 실행에서 SQL parameter 로그가 남을 수 있음

- 조건: Tauri가 `ENVIRONMENT` 없이 production sidecar를 실행할 때.
- 증상: FastAPI 기본 환경이 `local`이어서 SQLAlchemy event logger가 parameter를 출력할 수 있다.
- 영향: 학습 원문이나 Provider 관련 값이 SQL parameter로 저장되면 로그에 노출될 수 있다.
- 지금 해결하지 않은 이유: 이번 작업은 코드 변경 없는 문서 전환이며, production logging 설정과 민감정보 redaction을 아직 구현하지 않았다.
- 가능한 방향: production 환경값을 명시하고 SQL parameter logging을 끄거나 redaction한 뒤 packaged sidecar 로그를 검증한다.

## Tauri 종료 시 Unix socket 정리 보장 부재

- 조건: 창 닫기 또는 tray 종료로 Tauri 앱을 끝낼 때.
- 증상: 현재 종료 경로는 sidecar를 중지하지만 socket server가 자체 shutdown signal을 받을 때까지 기다릴 수 있다.
- 영향: stale socket 파일이 다음 실행을 방해하거나, 이전 프로세스가 남아 local IPC가 잘못된 대상에 연결될 수 있다.
- 지금 해결하지 않은 이유: 이번 작업은 코드 변경 없는 문서 전환이며, socket server의 명시적 종료 신호와 플랫폼별 lifecycle을 아직 구현하지 않았다.
- 가능한 방향: Tauri 종료 경로에서 socket server shutdown을 명시적으로 전달하고 정상·강제 종료를 테스트한다.

## 현재 HTTP 계약과 OpenAPI 산출물 불일치

- 조건: `window.py`의 endpoint나 generated client를 소비할 때.
- 증상: window module의 GET health handler가 앱 health와 같은 `/api/v1/health` 경로를 사용하고, checked-in OpenAPI에는 window route가 없다.
- 영향: consumer가 존재하지 않는 `/api/v1/window/health`를 호출하거나, stale generated client로 template API를 계속 사용할 수 있다.
- 지금 해결하지 않은 이유: target API를 아직 구현하지 않았고 이번 작업은 현재 route 코드를 수정하거나 generated client를 재생성하지 않는다.
- 가능한 방향: target API를 정한 뒤 route prefix·operation ID를 정리하고 OpenAPI·TypeScript·Rust client를 한 번에 다시 생성한다.

## WSL Tauri native test dependency 부재

- 조건: WSL에서 `cargo test --manifest-path tauri/Cargo.toml`을 실행할 때.
- 증상: 사용자 공간 GCC/linker는 준비할 수 있었지만 `pkg-config`와 GTK/WebKit 개발 패키지가 없어 `glib-sys`, `gobject-sys`, `gdk-sys` build script가 중단된다.
- 영향: OAuth·Credential·JWT·Refresh·Gateway·AppState의 Rust 테스트 소스는 존재하지만 WSL에서 전체 실행 결과를 만들 수 없다.
- 지금 해결하지 않은 이유: 시스템 패키지 설치 권한이 없고, Linux native dependency를 Spike 범위에 추가하지 않는다. OS Credential과 최종 개발 빌드의 검증 대상은 Windows 10/11이다.
- 가능한 방향: Windows MSVC 환경에서 `cargo test`/`cargo check`를 실행하거나, 별도 권한으로 WSL native development packages를 준비한 뒤 동일 명령을 재실행한다.

## Windows 실제 계정 증거 미수집

- 조건: WSL 작업 환경에서 Spike를 검증할 때.
- 증상: Windows Credential Manager, 브라우저 OAuth callback, 앱 재시작 복원, 실제 Codex Streaming, logout 후 Credential 제거를 실행할 수 없다.
- 영향: Windows Rust 자동 테스트 65개는 통과했지만, 코드·Mock·프런트엔드 build 증거만으로는 승인된 실제 계정 완료 증거 전체를 충족하지 못한다.
- 지금 해결하지 않은 이유: 현재 세션은 WSL 우선 검증 단계이며 Windows 10/11 native 환경이 필요하다.
- 가능한 방향: Windows에서 FastAPI health prerequisite와 Tauri dev build를 실행하고 수동 증거를 첨부한다.
