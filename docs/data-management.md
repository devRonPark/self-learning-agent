# 데이터 관리

## 저장 경계

개발 DB는 프로젝트 `.data/app.db`에 둔다. production에서는 Tauri가 OS별 app data directory를 sidecar의 `DATA_DIR`로 전달하고 FastAPI가 그 경로의 `app.db`를 연다. Frontend와 외부 Provider는 SQLite 파일에 직접 접근하지 않는다.

현재 SQLModel schema는 template의 `User`와 `Item`을 중심으로 한다. 최종 v0.1.0 schema는 AppSetting, ModelProviderAccount, LearningSession, LearningQuestion, LearningAnswer, ExecutionRecord를 중심으로 교체한다. Provider Credential 원문은 schema에 포함하지 않는다.

## SQLite 동작

FastAPI는 SQLModel engine을 사용하고 SQLite foreign key, WAL, busy timeout, synchronous 설정을 적용한다. local 환경에서는 SQL query logging이 켜질 수 있고 현재 Tauri production이 `ENVIRONMENT`를 명시하지 않으면 기본 local 설정이 남을 수 있으므로 packaged 로그를 별도로 검증해야 한다.

## Migration

개발 startup은 Alembic `upgrade head`를 실행한 뒤 초기 데이터를 처리한다.

```bash
make init-db
```

frozen sidecar도 Alembic `upgrade head`를 사용하므로 versioned upgrade 경로를 공유한다. startup migration이 실패하면 health bind 전에 process가 종료된다. 새 schema는 migration 파일, 빈 DB 적용, 기존 DB upgrade, 실패 시 데이터 보존을 함께 검증해야 하며, PyInstaller 산출물에는 `alembic.ini`와 migration script가 포함되어야 한다.

## OpenAPI client

FastAPI model과 route가 OpenAPI schema의 source다. `make generate-client`는 schema를 만들고 Frontend TypeScript client와 Tauri Rust client를 차례로 생성한다. generated file을 직접 수정하면 다음 생성에서 사라지므로 source 변경 후 전체 생성 절차를 다시 실행한다.

## 삭제와 export

학습 데이터는 로컬에 유지하고 사용자가 명시적으로 삭제할 수 있어야 한다. Credential 삭제와 학습 데이터 삭제는 별도 동작이다. v0.1.0 데이터 export는 제공하지 않으며, retention 기간과 앱 제거 후 data 보존은 아직 정하지 않았다.
