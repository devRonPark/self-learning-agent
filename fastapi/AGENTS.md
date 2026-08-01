# Python sidecar 작업 규칙

## 범위

`fastapi/`는 local HTTP API, startup preparation, SQLite/SQLModel 접근, Alembic migration, 향후 Python Agent 실행과 Workflow orchestration을 소유한다. Google ADK를 채택하더라도 이 영역의 Agent 실행 계층에만 둔다. 현재 `User`·`Item`·JWT route는 template 잔재이며 Self Learning 제품의 최종 domain이 아니다.

## 경계

이 영역은 React 화면과 Tauri native window API를 소유하지 않는다. Frontend에 SQLite 파일을 노출하지 않고, Tauri 기능은 Unix socket 같은 명시된 local IPC로만 요청한다. ChatGPT OAuth·Token Refresh·Credential 저장·Provider 선택은 Tauri/Rust 소유이며, Python Agent는 Rust Local Model Gateway용 Custom LLM Adapter를 통해서만 모델에 접근한다. Provider Credential 원문을 일반 환경변수·SQLite·HTTP 응답에 저장하지 않으며, Prompt 전체를 일반 실행 로그에 기록하지 않는다.

## 지켜야 하는 상태

서버는 loopback bind를 기본으로 하고, Tauri가 준 `DATA_DIR`에서만 해당 실행의 SQLite를 연다. 서비스가 요청을 받기 전에 schema 준비 절차가 끝나야 한다. ADK Session·State·Event는 실행 Context로만 취급하고 제품 데이터의 Source of Truth로 사용하지 않는다. 학습 domain이 구현되면 사용자·역할·소유권을 전제로 하지 않고, Provider 실패를 다른 Provider 성공으로 바꾸지 않는다.

## 구현 방식

현재 route는 `app/api/routes`, 설정·DB·logging은 `app/core`, SQLModel은 `app/models.py`, DB 동작은 `app/crud.py`에 있다. startup은 `app.main` lifespan에서 `app.prestart`를 호출한다. API 모델이나 route를 변경하면 OpenAPI 생성의 source가 이 영역이므로 generated client와 함께 검증한다.

## 테스트

새 기능은 빈 DB migration, 기존 DB upgrade, SQLite lock·WAL, loopback health, 잘못된 입력, Provider 실패·재시도·민감정보 비기록을 검증해야 한다. Agent framework Spike를 추가하면 Custom LLM Adapter, Streaming, Tool Call, PyInstaller 패키징을 함께 확인한다. frozen sidecar와 개발 uvicorn은 같은 Alembic schema 준비 경로를 사용하지만 packaged resource 포함 여부는 별도로 확인한다. 현재 migration/provider/audit 회귀 test가 있으나 목표 Learning domain 자동 test는 아직 없다.
Rust Local Model Gateway를 소비하는 Python Test Client는 `tests/gateway_client.py`에 둔다. Client는 실행 환경의 Gateway URL과 Token을 사용해 health·Responses SSE·cancel을 검증하지만 Credential·Provider 분기·Refresh를 소유하지 않는다. Token과 Prompt/Response 전문은 테스트 출력에 남기지 않는다. Python Agent와 Google ADK Workflow는 이 모듈의 범위가 아니다.
