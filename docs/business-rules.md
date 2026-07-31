# 학습 도메인 규칙

## 제품 범위

이 앱은 한 기기에서 한 명이 사용하는 개인 학습 도구다. 앱 사용자 계정, 역할, 관리자, 다중 사용자 소유권은 제품 개념이 아니다. ChatGPT Account ID와 Endpoint ID는 앱 사용자가 아니라 Provider 연결 metadata다.

v0.1.0은 LearningSession당 질문 1개와 답변 1개만 지원한다. 일반적인 대화 기록을 중심으로 모델링하지 않고, 사용자가 입력한 주제·학습자료를 질문·답변·평가로 처리하는 흐름을 중심에 둔다.

## 영구 데이터

- `AppSetting`은 기본 Provider, 언어·UI, 알림과 일반 사용자 설정을 표현한다. Credential 원문은 포함하지 않는다.
- `ModelProviderAccount`는 Provider 종류, Account ID 또는 Endpoint ID, 표시 이름, 연결 상태, Access Token 만료 시각, 마지막 연결 성공 시각, 마지막 오류 코드·시각을 표현한다. 연결 상태는 `disconnected`, `connected`, `temporarily_unavailable`, `reauth_required` 중 하나다.
- `LearningSession`은 주제, 사용자가 직접 입력한 학습 텍스트, 상태, 생성·완료 시각을 가진다.
- `LearningQuestion`은 세션에 속하며 질문, 기대 개념, 상태를 가진다. 상태는 `ready`, `answered`, `evaluated`다.
- `LearningAnswer`는 질문에 속하며 사용자 답변, 점수, feedback, 오개념, 상태를 가진다. 상태는 `submitted`, `evaluating`, `evaluated`다.
- 실행 metadata는 Session ID, Workflow 단계, Provider, Model, 시작·종료 시각, 성공·실패·취소, 오류 유형, 재시도 횟수만 저장한다. 전체 Prompt·모델 응답·Credential은 저장하지 않는다.

ADK Session·State·Event는 Agent 실행 Context일 뿐 제품 데이터가 아니다. LearningSession·LearningQuestion·LearningAnswer와 이후 Review 데이터는 자체 Domain Model과 SQLite가 Source of Truth다.

## Provider 연결 상태

사용자는 ChatGPT OAuth와 OpenAI-compatible Endpoint를 각각 명시적으로 연결·선택한다. Provider 실패 시 다른 Provider로 자동 전환하지 않는다. `connecting`, `refreshing`은 실행 중 UI 상태로만 사용하고 SQLite에 영구 저장하지 않는다.

영구 상태 전이는 다음과 같다.

- `disconnected → connected`: OAuth 또는 Endpoint 검증 성공, 필요한 Credential 저장 성공, Provider Account metadata 저장 성공.
- `connected → temporarily_unavailable`: 네트워크 오류, Provider 일시 장애, timeout, 429, 재시도 가능한 5xx, Token Refresh 중 일시 통신 실패. 이때 Credential을 삭제하지 않는다.
- `temporarily_unavailable → connected`: 동일 Provider 호출 성공, Token Refresh 성공, 연결 테스트 성공.
- `connected 또는 temporarily_unavailable → reauth_required`: Refresh Token 거부, `invalid_grant`, Credential 철회, Refresh 후 반복되는 인증 401, Credential 손상·읽기 불가. 이때 사용할 수 없는 Access Token과 Refresh Token을 즉시 삭제한다.
- `reauth_required → connected`: 사용자가 다시 인증해 새 Credential 발급과 저장에 성공.
- 모든 상태 `→ disconnected`: 사용자가 명시적으로 연결 해제 또는 로그아웃. 해당 Provider Credential을 즉시 삭제한다.

최초 연결이 실패하거나 OAuth가 취소되면 Credential을 저장하지 않고 상태를 `disconnected`로 유지한다. 부분 저장된 Credential은 즉시 제거하고 오류 유형과 발생 시각만 남긴다.

## Token Refresh

Access Token은 만료 120초 전부터 갱신 대상이다. 요청 중 401이 발생하면 강제 Refresh 후 같은 요청을 최대 1회만 재시도한다. 무한 재시도는 금지한다. Refresh 성공 시 새 Credential을 원자적으로 저장하고 이전 Access Token 및 교체된 Refresh Token을 즉시 폐기한다. 일시적인 네트워크 실패에는 기존 Refresh Token을 유지한다. 영구 인증 실패에는 두 Token을 삭제하고 `reauth_required`로 전환한다.

Refresh Token은 사용자가 연결을 해제할 때까지 보존하며 v0.1.0에서는 임의의 로컬 보존 기간을 두지 않는다. Provider가 철회·거부하거나 새 값으로 교체하면 이전 값을 즉시 폐기한다. API Key는 Endpoint 삭제·연결 해제 또는 새 Key 저장 시 이전 값을 즉시 폐기한다.

## LearningSession 상태

상태는 `draft`, `source_ready`, `question_generating`, `question_ready`, `answer_submitted`, `evaluating`, `completed`, `cancelled`다.

- `draft → source_ready`: 주제 존재, 공백이 아닌 학습자료 존재, 입력 길이 제한 통과.
- `source_ready → question_generating`: 질문 생성 요청을 시작.
- `question_generating → question_ready`: 질문 생성 성공, 결과 schema 검증 성공, 질문과 기대 개념 저장 성공. 실패하면 `source_ready`로 돌아가고 오류와 retry 횟수만 실행 기록에 남긴다.
- `question_ready → answer_submitted`: 공백이 아닌 사용자 답변 제출과 `LearningAnswer` 저장 성공.
- `answer_submitted → evaluating`: 평가 요청을 시작.
- `evaluating → completed`: 평가 schema 검증 성공, Score·Feedback·Misconception 저장 성공, 관련 transaction commit 성공. 실패하면 기존 답변을 유지한 채 `answer_submitted`로 돌아간다.
- `draft`, `source_ready`, `question_ready`, `answer_submitted → cancelled`: 사용자가 명시적으로 취소.

`completed`와 `cancelled`는 terminal 상태다. 두 상태에서 이전 상태로 돌아가거나 새 질문·답변을 추가하면 안 된다. 질문 생성 중에는 Question 레코드를 미리 만들지 않고, 검증된 결과를 받은 뒤 생성한다.

명시된 전이 외의 모든 Session 전이는 거부한다. 특히 `question_generating → question_ready`에서 검증되지 않은 결과를 저장하지 않고, `evaluating → completed`에서 일부 결과만 저장하지 않으며, `completed`나 `cancelled`에서 재평가·재질문·재개를 허용하지 않는다. 실행 중인 `question_generating`과 `evaluating`은 사용자가 취소할 수 있는 상태가 아니며, 취소 요청은 현재 실행이 끝난 뒤 허용된 복귀 상태를 적용한다.

## 질문·답변 상태

질문은 `ready → answered → evaluated` 순서로만 전이한다. 답변은 `submitted → evaluating → evaluated` 순서로 전이하며 평가 실패 시 `submitted`로 돌아간다. 질문 생성 실패는 Question 레코드를 만들지 않으며, 평가 실패는 기존 답변을 삭제하지 않는다.

세션을 `completed`로 만들려면 유효한 Session, 정확히 하나의 Question과 Answer, 두 레코드의 `evaluated` 상태, 0~100 Score, 공백이 아닌 Feedback, 평가 schema 검증 성공, 전체 transaction 성공을 모두 만족해야 한다. 모델이 성공했다고 응답한 사실만으로 완료할 수 없다.

## 점수와 오개념

점수는 0~100 정수이며 다음 합으로 계산한다.

```text
최종 점수 = 정확성(0~70) + 완전성(0~20) + 명확성(0~10)
```

85~100은 핵심 개념을 정확하고 충분히 설명한 경우, 70~84는 핵심은 이해했으나 일부 설명이 부족한 경우, 50~69는 부분 이해와 중요한 누락·혼동이 함께 있는 경우, 0~49는 핵심 미이해 또는 주요 오개념이 있는 경우다. 오개념은 점수와 별도로 저장하고, 명확한 사실 오류나 개념 혼동일 때만 기록한다. 오개념이 없으면 `null`이며 낮은 점수만으로 임의 생성하지 않는다.

## 중복 요청

동일 Session에 Question을 두 개 생성하거나 동일 Answer에 평가 결과를 두 번 저장하지 않는다. 요청별 Idempotency Key 또는 transaction과 함께 원자적으로 수행되는 상태 검증을 적용하며, 이미 완료된 Session의 재평가 요청은 거부한다. 둘 중 어떤 구현을 선택하더라도 동시 중복 요청이 하나의 결과만 남기는지 검증해야 한다.

## 삭제

사용자가 Session 삭제를 확인하면 하나의 transaction으로 Session, 연결된 Question·Answer, 해당 Session의 Source Text·Feedback·Misconception, 직접 연결된 실행 metadata를 hard delete한다. Credential 감사 기록, Provider 연결 metadata, 다른 Session, 애플리케이션 전역 오류 기록은 삭제하지 않는다. 휴지통과 삭제 복구는 v0.1.0에 없다. 삭제 실패 시 rollback하여 일부만 지워진 상태를 남기지 않는다.

## 이후 범위

v0.2.0에서 `LearningSource`, `Concept`, `Mastery`, `ReviewItem`, `ReviewAttempt`를 별도 migration으로 추가할 수 있다. v0.3.0에서는 `SourceChunk`, `SourceImportAttempt`, `SourceSelection`, YouTube/PDF metadata를 추가할 수 있다. 이 항목들은 현재 schema나 현재 동작이 아니다.

현재 SQLModel에는 template의 `User`와 `Item` 및 관계·CRUD가 있고 화면에도 그 흐름이 있다. 이는 현재 코드 사실이지만 위 학습 규칙을 구현한 것이 아니며, 기존 User/Item 데이터를 새 Session으로 자동 변환하는 규칙은 확정하지 않았다.
