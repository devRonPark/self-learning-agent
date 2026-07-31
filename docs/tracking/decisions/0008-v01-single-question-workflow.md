# v0.1 단일 질문 Workflow

## 배경

초기 학습 기능을 일반 Chat으로 모델링하면 질문 생성·답변 제출·평가 완료의 경계와 중복 요청 처리가 불명확해진다. 제품은 첫 버전에서 짧고 검증 가능한 한 번의 학습 흐름을 제공해야 한다.

## 결정

v0.1.0은 LearningSession당 질문 1개와 답변 1개만 허용한다. Session 상태는 `draft`, `source_ready`, `question_generating`, `question_ready`, `answer_submitted`, `evaluating`, `completed`, `cancelled`로 제한한다. Question은 `ready → answered → evaluated`, Answer는 `submitted → evaluating → evaluated`로 전이한다. 완료는 schema 검증, 0~100 점수, 비어 있지 않은 feedback, 정확히 하나의 질문·답변, transaction commit을 모두 요구한다.

점수는 정확성 70점·완전성 20점·명확성 10점의 합이며 오개념은 별도 값이다. Session 삭제는 연결된 학습 데이터와 실행 metadata를 하나의 transaction으로 hard delete하지만 Provider 연결·감사 기록과 다른 Session은 삭제하지 않는다. ADK 실행 Context는 이 상태의 Source of Truth가 아니다.

## 선택하지 않은 대안

여러 질문을 첫 버전에 허용하면 진행·재시도·완료 조건과 schema가 커진다. 일반 Chat message를 Source of Truth로 쓰면 평가 상태와 삭제 범위가 불명확해진다. 모델 응답 성공만으로 완료하면 schema 검증·transaction 실패를 놓친다.

## 영향

Application Service가 상태 전이를 검증하고 SQLite transaction으로 영속화해야 한다. Idempotency Key 또는 상태 검증으로 중복 Question·Answer 평가를 막는다. 이후 Review와 Source를 추가할 때도 v0.1 Session의 terminal 상태와 삭제 원칙을 깨지 않는 migration이 필요하다.
