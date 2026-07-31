# 향후 검토 항목

이 파일은 현재 제품 기능의 권위 있는 명세가 아니다. 구현 상태와 확정된 범위는 `docs/tracking/status.md`에 기록한다.

## 우선 구현

- User/JWT/signup/admin/Item template 제거
- AppSetting, ModelProviderAccount, LearningSession, LearningQuestion, LearningAnswer, ExecutionRecord migration
- Tauri/Rust의 ChatGPT OAuth·Token Refresh·OS Credential 저장·Provider 선택
- Rust Local Model Gateway와 Python Agent의 Custom LLM Adapter
- Google ADK Python의 단일 Agent/결정론적 Workflow Spike
- Provider payload 최소화와 민감정보 비기록 검증

## ADK 채택 조건

Google ADK는 현재 기능이 아니라 후보다. 검증된 버전 고정, Custom LLM Adapter, Streaming, Tool Call, PyInstaller 패키징이 모두 성공한 뒤에만 채택을 결정한다. 다중 Agent, A2A, MCP, Vertex AI Agent Engine, Cloud Session, Cloud Memory는 초기 범위에서 제외한다.

## 이후 schema 후보

- v0.2.0: LearningSource, Concept, Mastery, ReviewItem, ReviewAttempt
- v0.3.0: SourceChunk, SourceImportAttempt, SourceSelection, YouTube/PDF metadata

보존 기간, 앱 제거 후 사용자 데이터 보존, export 정책의 세부 내용은 별도 제품 결정이 필요하다.
