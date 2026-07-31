# 결정 목록

- [개인 로컬 사용자 모델](0001-single-local-user.md) — 앱 계정과 다중 사용자 구조를 제거한다.
- [명시적 Provider 선택](0002-explicit-provider-selection.md) — Provider 장애 시 자동 fallback하지 않는다.
- [OS 자격 증명 저장소](0003-os-credential-storage.md) — 비밀값과 SQLite metadata를 분리한다.
- [최소 Context 전송과 무 Telemetry](0004-minimal-context-no-telemetry.md) — 외부 전송 범위와 원격 수집을 제한한다.
- [Workflow 중심 v0.1 학습 모델](0005-workflow-centered-learning-model.md) — 일반 Chat보다 세션·질문·답변을 초기 핵심으로 삼는다.
- [경계가 있는 Python Agent 계층](0006-bounded-python-agent-layer.md) — Google ADK 후보의 역할을 orchestration으로 제한하고 채택을 Spike 뒤로 미룬다.
- [Provider Credential lifecycle](0007-provider-credential-lifecycle.md) — 영구 연결 상태·Refresh·폐기·감사 범위를 고정한다.
- [v0.1 단일 질문 Workflow](0008-v01-single-question-workflow.md) — Session당 질문과 답변 하나의 상태 전이·평가·삭제 규칙을 고정한다.
