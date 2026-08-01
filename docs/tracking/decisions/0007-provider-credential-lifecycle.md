# Provider Credential lifecycle

## 배경

두 Provider를 지원하면서 연결 실패와 Token 만료를 하나의 Boolean 상태로 표현하면 일시 장애와 재인증 필요를 구분할 수 없다. Credential을 너무 일찍 삭제하면 재시도가 불가능하고, 너무 오래 두면 철회된 비밀값이 남는다.

## 결정

영구 상태는 `disconnected`, `connected`, `temporarily_unavailable`, `reauth_required` 네 가지로 제한한다. 실행 중인 `connecting`과 `refreshing`은 UI 상태다. 일시 오류는 Credential을 보존하고, 영구 인증 실패·사용자 연결 해제·로그아웃은 해당 Credential을 즉시 삭제한다. Access Token은 만료 120초 전부터 Refresh하고 401 후 같은 요청을 한 번만 재시도한다. 감사 기록은 명시된 이벤트의 metadata만 30일 보존한다.

## 선택하지 않은 대안

모든 실패에서 즉시 `disconnected`로 바꾸면 네트워크 장애가 불필요한 재연결을 요구한다. 단일 `connected/disconnected`만 사용하면 재인증 필요와 일시 장애를 UI와 실행 정책이 구분하지 못한다. Credential을 일정 기간 무조건 보존하면 Provider 철회 후에도 사용할 수 없는 비밀값이 남는다.

## 영향

Tauri/Rust가 상태 전이, Refresh, OS 저장소, 폐기를 소유해야 하며 Python Agent·ADK는 비밀값을 보유하지 않는다. SQLite metadata와 감사 기록에는 원문 Credential·Prompt·응답을 넣을 수 없다. 현재 ChatGPT OAuth Spike는 복원 후 models 인증 Probe를 수행하고, Probe 401·손상·읽기 불가 Credential을 정리한다. 정리 실패는 `credential_delete_failed`로 보존해 다음 `get_auth_status` 호출에서 반환하며, `AuthStatus` schema에 비밀값이나 별도 영구 오류 필드를 추가하지 않는다.
