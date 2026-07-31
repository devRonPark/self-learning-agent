# Workflow 중심 v0.1 학습 모델

## 배경

현재 template은 일반적인 Item CRUD와 화면을 제공하지만 Self Learning Agent의 첫 기능은 사용자가 입력한 학습 텍스트를 질문·답변·평가로 처리하는 것이다. 일반 Chat 중심 schema는 학습 상태와 평가 결과를 분리하기 어렵고, 아직 필요하지 않은 대화 보존 범위를 만든다.

## 결정

v0.1.0의 핵심은 AppSetting, ModelProviderAccount, LearningSession, LearningQuestion, LearningAnswer, 최소 ExecutionRecord다. 일반 Chat 중심 구조와 전체 Prompt/응답 보존은 초기 schema에 포함하지 않는다. Source·Concept·Mastery·Review는 v0.2.0, import·chunk 계열은 v0.3.0의 별도 migration 후보로 둔다.

## 선택하지 않은 대안

Chat message를 먼저 저장하면 범용 대화에는 편하지만 질문 생성·답변 평가·오개념·Workflow 상태가 별도 규칙 없이 묻힌다. 모든 이후 개념을 처음부터 넣으면 초기 migration과 화면이 실제 v0.1 사용 흐름보다 커진다.

## 영향

질문 생성과 답변 평가 상태, 실행 성공·실패, retry를 명시적으로 저장해야 한다. 이후 Source나 Review를 추가할 때 기존 Session·Question·Answer를 깨지 않는 migration과 관계를 별도로 설계해야 한다.
