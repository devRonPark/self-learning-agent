# 경계가 있는 Python Agent 계층

## 배경

Self Learning Agent에는 Python에서 실행할 Agent와 Workflow orchestration이 필요할 수 있다. Google ADK Python은 후보지만, Provider Credential과 모델 연결을 Python에 두면 Refresh Token·API Key의 영구 보관과 Provider 경계가 sidecar 안으로 번질 수 있다. 또한 ADK의 Session·State·Event를 제품 데이터로 사용하면 자체 Learning domain과 실행 Context의 수명이 섞인다.

## 결정

Google ADK Python은 우선 검토하는 Agent framework 후보로 기록한다. 도입하더라도 Agent 실행과 Workflow orchestration 계층에만 사용하고, ADK는 Rust Local Model Gateway를 호출하는 Custom LLM Adapter를 통해서만 모델에 접근한다. ChatGPT OAuth·Token Refresh·Credential 저장·Provider 선택은 Tauri/Rust가 담당한다. ADK Session·State·Event는 실행 Context이며 LearningSession·LearningQuestion·LearningAnswer와 이후 Review 데이터의 Source of Truth가 아니다.

v0.1.0은 단일 Agent 또는 결정론적 Workflow만 사용한다. 다중 Agent, A2A, MCP, Vertex AI Agent Engine, Cloud Session, Cloud Memory는 범위에서 제외한다. ADK 버전은 검증된 버전으로 고정하고 자동 Major Upgrade를 허용하지 않는다. Custom LLM Adapter, Streaming, Tool Call, PyInstaller 패키징 Spike가 성공하기 전에는 최종 채택으로 표시하지 않는다.

## 선택하지 않은 대안

Python Agent가 Provider OAuth·Token Refresh·Credential을 직접 관리하는 방식은 구현 경계가 단순해 보이지만 비밀값의 영구 보관과 외부 전송 결정을 sidecar로 확장한다. ADK Session·State를 제품 DB로 사용하는 방식은 빠르게 시작할 수 있지만 영속 domain의 migration·삭제·보존 정책을 framework lifecycle에 종속시킨다. 처음부터 다중 Agent와 cloud execution을 포함하는 방식은 v0.1.0의 단일 로컬 Workflow보다 범위와 운영 표면이 크다.

## 영향

Tauri/Rust와 Python Agent 사이에 Local Model Gateway와 Custom LLM Adapter 계약이 필요하다. 채택 Spike가 실패하면 ADK를 제거하거나 다른 orchestration 구현을 검토할 수 있으며, 실패 전까지 제품 기능 완료로 보고하지 않는다. 영구 학습 데이터는 자체 SQLModel/SQLite schema와 migration에 남고 Agent 실행 Event는 필요한 최소 ExecutionRecord로 변환된다.
