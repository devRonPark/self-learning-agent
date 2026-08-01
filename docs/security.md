# 보안 정책

## 보호 대상

보호 대상은 OS에 보관된 Provider Credential, 로컬 SQLite의 학습 텍스트·질문·답변·feedback, 사용자가 선택한 외부 전송 범위다. 앱은 로컬 개인용이지만, local backend와 Tauri 사이의 경계가 Credential이나 전체 학습 데이터를 노출해도 된다는 뜻은 아니다.

## 앱 사용자와 Provider 연결

앱 자체 사용자 인증은 사용하지 않는다. 회원가입, 앱 로그인, JWT, 관리자 권한, 사용자 역할, 다중 사용자 격리를 새 구조에 포함하지 않는다.

ChatGPT OAuth는 앱 사용자 인증이 아니라 Provider 연결 절차다. 사용자가 연결을 시작하면 Tauri/Rust가 인증 결과에서 사용할 Credential과 비밀이 아닌 연결 metadata를 분리한다. Access Token, Refresh Token, API Key는 Tauri/Rust가 OS 자격 증명 저장소에만 보관한다. Windows에서는 Windows Credential Manager를 사용한다. 다른 운영체제의 구체 저장소 선택은 아직 구현 전이며 이 문서에서 임의로 확정하지 않는다.

연결이 실패하거나 Credential이 만료되면 선택된 Provider의 연결 실패로 처리한다. Tauri/Rust가 Token Refresh를 수행하며, 다른 Provider로 자동 전환하지 않는다. 동일 Provider 재시도·인증 갱신·사용자에게 Provider 변경 요청만 허용한다. 연결 해제는 OS Credential과 metadata를 제거하는 동작이고, 학습 데이터 삭제는 별도로 수행한다.

연결 흐름은 사용자가 Tauri 화면에서 Provider 연결을 시작하고, Tauri/Rust가 해당 Provider의 OAuth 또는 Endpoint 검증을 수행하며, 성공한 경우 OS 자격 증명 저장소에 Credential을 원자적으로 저장한 뒤 SQLite에 metadata를 저장하는 순서다. 저장소 쓰기나 metadata 저장이 실패하면 부분 저장 값을 제거하고 `disconnected`로 끝낸다. 사용자가 OAuth를 취소하거나 인증에 실패해도 Credential을 저장하지 않는다. 이후 만료·401·Refresh 실패 처리는 영구 상태와 폐기 규칙을 따른다.

## 주체·행위·조건

| 주체 | 허용 행위 | 조건 | 금지 행위 |
|---|---|---|---|
| 사용자 | Provider 연결·재인증·재시도·연결 해제·기본 Provider 선택, 학습 범위 선택 | 명시적인 UI 동작 | 선택하지 않은 Provider로 자동 전환을 요구받지 않음 |
| Tauri/Rust | OAuth·Endpoint 검증, Token Refresh, OS Credential 읽기·쓰기·삭제, Provider 선택 적용, Rust Local Model Gateway 호출 | 사용자의 명시적 Provider 선택과 상태 전이 검증 | Credential 원문을 Frontend·Python Agent·ADK·SQLite·일반 로그로 반환하지 않음 |
| Frontend | 연결 상태·오류 metadata 표시, Tauri 연결 명령 요청, 학습 범위·질문·답변 제출 | 비밀값 없는 응답과 사용자의 명시적 동작 | Refresh Token/API Key 접근, local storage 저장, 전체 DB 전송 |
| Python Agent 또는 ADK | 단일 Agent/결정론적 Workflow 실행, Rust Gateway 호출, 평가 결과를 domain service에 전달 | Custom LLM Adapter를 통한 Gateway 호출만 허용 | OAuth·Refresh·Credential 저장·Provider 선택, 제품 Source of Truth 역할 |
| SQLite | Provider metadata, 감사 metadata, Learning domain과 실행 metadata 저장 | migration과 transaction 성공 | Credential 원문, Authorization Code, PKCE Verifier, 전체 Prompt·응답 저장 |
| 선택된 외부 Provider | 필요한 모델 요청 처리 | 사용자가 선택한 자료·현재 질문/답변·최소 Context만 전송 | 전체 DB·History·관련 없는 Source·로그·Credential 수신 |
| 로컬 감사 기록 | 정의된 Provider·Credential·모델 이벤트의 metadata 기록 | Event Type·Provider·시각·결과·오류 코드·Request ID·retry만 기록, 30일 보존 | Token·API Key·전체 원문·전체 응답 기록 |

## Credential 취급 금지

Refresh Token은 Frontend로 전달하지 않는다. Refresh Token을 Python sidecar나 Google ADK/Python Agent에 영구 전달하지 않는다. SQLite나 일반 설정 파일에 Access Token, Refresh Token, API Key 원문을 저장하지 않는다. Provider SDK·HTTP 요청·오류 처리·로그에 비밀값을 포함하지 않으며, 로그에는 Token·API Key를 남기지 않는다.

`ModelProviderAccount`에는 Provider 종류, ChatGPT Account ID, endpoint 이름, 연결 상태, 만료 시각, 마지막 연결 확인 시각 같은 metadata만 저장한다. 이 metadata를 저장했다고 해서 Credential 자체를 복구할 수 있어서는 안 된다.

## 외부 전송

모델 호출에는 사용자가 선택한 학습자료 또는 범위, 현재 질문과 답변, 평가에 필요한 최소 구조화 Context, 시스템 지침과 Workflow 정보만 보낸다. 전체 SQLite, 전체 학습 History, 관련 없는 Source, 전체 로컬 파일 경로, 애플리케이션 로그, 사용자가 선택하지 않은 원문 전체, OS Credential은 보내지 않는다.

Provider는 Tauri/Rust가 관리하고 사용자가 설정에서 명시적으로 선택한다. Python Agent와 Google ADK 후보는 Rust Local Model Gateway를 호출하는 Custom LLM Adapter를 통해서만 모델에 접근한다. 선택된 Provider가 실패해도 다른 endpoint로 전송하지 않는다. 이 규칙은 비용·개인정보 정책·모델 품질 차이를 사용자가 인지하지 못한 채 데이터가 이동하는 것을 막는다.

기본 Telemetry와 원격 분석은 수집하지 않는다. 실패 분석을 위해 필요한 local 로그도 Token, API Key, 전체 학습 원문, 전체 모델 응답을 기록하지 않는다.

## Credential lifecycle

Provider의 영구 연결 상태는 `disconnected`, `connected`, `temporarily_unavailable`, `reauth_required`뿐이다. `connecting`과 `refreshing`은 UI 실행 상태다. 최초 연결 실패나 OAuth 취소는 Credential을 저장하지 않고 `disconnected`로 끝내며, 부분 저장 값도 제거한다.

네트워크 오류·일시 장애·timeout·429·재시도 가능한 5xx·일시적 Refresh 통신 실패는 Credential을 지우지 않고 `temporarily_unavailable`로 전환한다. 동일 Provider 재호출·Refresh·연결 테스트가 성공하면 `connected`로 돌아간다. Refresh Token 거부, `invalid_grant`, 철회, 반복 401, Credential 손상·읽기 불가는 `reauth_required`로 전환하고 사용할 수 없는 Access Token과 Refresh Token을 즉시 삭제한다. 사용자의 연결 해제 또는 로그아웃은 어떤 상태에서도 `disconnected`로 전환하고 해당 Credential을 즉시 삭제한다.

Access Token은 만료 120초 전부터 Refresh 대상이며, 요청 중 401이 나면 강제 Refresh 후 동일 요청을 최대 한 번만 재시도한다. Refresh 성공 시 새 Credential을 원자적으로 저장하고 이전 Access Token과 교체된 Refresh Token을 폐기한다. 일시적 네트워크 실패에는 기존 Refresh Token을 유지한다. Refresh Token은 연결 해제나 Provider 철회·거부·교체 전까지 보존하며 v0.1.0에서는 임의의 로컬 보존 기간을 두지 않는다. API Key는 Endpoint 삭제·연결 해제·새 Key 저장 시 이전 값을 즉시 폐기한다.

## 감사 기록

로컬 감사 기록에는 Provider 연결 성공·실패, OAuth 취소, Token Refresh 성공·실패, `reauth_required` 전환, Provider 연결 해제, Credential 저장소 읽기·쓰기 실패, 기본 Provider 변경, 모델 호출 성공·실패·취소를 기록한다. 각 기록은 Event Type, Provider, 발생 시각, 성공·실패, 오류 코드, Request ID, retry 횟수만 가진다.

감사 기록에는 Access Token, Refresh Token, API Key, Authorization Code, PKCE Verifier, 전체 Prompt, 전체 모델 응답, 전체 학습 원문을 넣지 않는다. 기본 보존 기간은 최근 30일이며, 앱 시작 또는 정리 작업에서 만료 기록을 삭제한다. 감사 기록 삭제는 Provider Credential이나 학습 데이터를 삭제하지 않는다.

## 구현 상태

현재 코드에는 `AUTH_REQUIRED` 설정, JWT login route, 사용자 CRUD, 기본 local user 생성이 남아 있다. 이는 현재 템플릿 코드 사실이며 최종 제품 정책의 구현이 아니다. ChatGPT OAuth, Windows Credential Manager 저장·Token Refresh·명시적 Provider 선택, Codex Gateway와 Tauri Channel, Provider metadata·audit event API는 Spike/기반 구현 범위로 존재한다. 앱 재시작 복원은 `https://chatgpt.com/backend-api/models` Probe 성공 뒤에만 connected로 전환하며, Probe 401 또는 손상·읽기 불가 Credential은 삭제를 시도한다. 삭제 확인 실패는 `credential_delete_failed`로 유지해 숨기지 않는다. Python Agent, Google ADK Custom LLM Adapter, 최종 Learning domain은 아직 구현되어 있지 않으므로 현재 기능처럼 호출하거나 완료로 취급하지 않는다.

## Local Model Gateway 인증

Gateway는 앱 실행마다 별도의 임의 Bearer Token과 ephemeral port를 생성하고 `127.0.0.1`에만 bind한다. `/health`, `/v1/responses`, cancel 모두 같은 Token을 요구하며 누락·불일치는 `401`이다. 비교는 길이 차이도 일정한 비교 경로를 거치며 Token 자체는 로그·오류 응답·SQLite·Frontend에 남기지 않는다. `/health`는 Gateway process와 인증 경로만 검사하고 Provider 연결을 호출하지 않는다.

Gateway Token은 Rust 메모리와 sidecar 실행 환경 경계에서만 존재한다. Python Test Client는 이를 환경변수에서 읽어 HTTP Header에 넣지만 저장·출력하지 않는다. Provider Credential과 Provider 전용 Header는 Rust Adapter 내부에만 있으며 선택된 Provider가 실패해도 다른 Provider를 시도하지 않는다. Prompt·응답 전문과 내부 Rust 오류 전문은 Gateway 응답·SSE error·로그에 기록하지 않는다.
