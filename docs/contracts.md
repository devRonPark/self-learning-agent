# 외부 인터페이스 계약

## 공통 규칙

FastAPI는 `http://127.0.0.1:1430`에 bind하고 `/api/v1`를 API prefix로 사용한다. JSON body는 `Content-Type: application/json`, login은 OAuth2 form 형식이다. 성공 응답은 JSON이며, 입력 schema 오류는 422와 validation detail을 반환한다. 현재 `AUTH_REQUIRED=false`이면 bearer token 유무와 관계없이 default local user를 사용한다. `AUTH_REQUIRED=true`이면 token 누락은 401, token 검증 실패는 403, token의 사용자가 없으면 404, inactive user는 400이다. 이 문서에 명시된 legacy endpoint는 현재 코드 계약이며 최종 제품 계약이 아니다.

## 기본·readiness endpoint

| Method와 경로 | 입력 | 성공 출력 | 오류 |
|---|---|---|---|
| `GET /` | 없음 | 현재 project name, version `0.1.0`, `auth_required`를 가진 JSON | 현재 명시된 application error 없음 |
| `GET /api/v1/health` | 없음 | `{"status":"healthy"}` | 정상 처리 시 200 |

Tauri readiness는 두 번째 endpoint의 HTTP 200과 body를 사용한다. `window.py`에 선언된 GET handler도 같은 `/api/v1/health` 경로를 사용하므로 `/api/v1/window/health`라는 별도 계약은 없다.

## 현재 인증 endpoint

| Method와 경로 | 입력 | 성공 출력 | 오류 |
|---|---|---|---|
| `POST /api/v1/login/access-token` | form `username`, `password` | `access_token`, `token_type=bearer` | 잘못된 credential 또는 inactive user는 400, form validation은 422 |
| `POST /api/v1/login/test-token` | bearer token 또는 auth disabled 상태 | 현재 `UserPublic` (`id`, email, active/superuser, full name, created time) | auth required에서 bearer 누락 401, 만료·잘못된 token 403, unknown user 404, inactive user 400 |

회원가입·JWT·관리자·다중 사용자 기능은 최종 제품에서 제거 대상이다. 아래 사용자·아이템 endpoint는 현재 template과의 호환을 설명하기 위한 것이며 새 기능이 의존해서는 안 된다.

## 현재 사용자 endpoint

| Method와 경로 | 입력 | 성공 출력 | 오류 |
|---|---|---|---|
| `GET /api/v1/users/?skip=&limit=` | bearer token 또는 auth disabled, 선택 query `skip` 기본 0·`limit` 기본 100 | `data: UserPublic[]`, `count` | auth required 공통 오류, resolved user가 superuser가 아니면 403, query validation 422 |
| `POST /api/v1/users/` | superuser bearer 또는 auth disabled의 default superuser, `email`, `password`, optional `full_name`, active/superuser flags | 생성된 `UserPublic` | auth required 공통 오류, resolved user가 superuser가 아니면 403, 중복 email 400, body validation 422 |
| `GET /api/v1/users/me` | bearer token 또는 auth disabled | 현재 `UserPublic` | auth required 공통 오류 |
| `PATCH /api/v1/users/me` | bearer token 또는 auth disabled, optional `email`, `full_name` | 갱신된 `UserPublic` | auth required 공통 오류, 중복 email 409, body validation 422 |
| `DELETE /api/v1/users/me` | bearer token 또는 auth disabled | `{"message":"User deleted successfully"}` | auth required 공통 오류, auth disabled 또는 superuser self-delete는 400/403 |
| `PATCH /api/v1/users/me/password` | bearer token 또는 auth disabled, `current_password`, `new_password` | `{"message":"Password updated successfully"}` | auth required 공통 오류, auth disabled·잘못된 password·동일 password는 400, body validation 422 |
| `POST /api/v1/users/signup` | `email`, `password`, optional `full_name` | 생성된 `UserPublic` | auth disabled는 400, 중복 email 400, body validation 422 |
| `GET /api/v1/users/{user_id}` | UUID path와 bearer token 또는 auth disabled | 허용된 `UserPublic` | auth required 공통 오류, non-superuser가 자기 자신이 아닌 대상을 요청하면 대상 존재 여부와 관계없이 403, superuser의 미존재 대상은 404, UUID validation 422 |
| `PATCH /api/v1/users/{user_id}` | superuser bearer 또는 auth disabled의 default superuser, optional UserUpdate fields | 갱신된 `UserPublic` | auth required 공통 오류, resolved user가 superuser가 아니면 403, 미존재 404, 중복 email 409, body/path validation 422 |
| `DELETE /api/v1/users/{user_id}` | superuser bearer 또는 auth disabled의 default superuser와 UUID path | `{"message":"User deleted successfully"}` | auth required 공통 오류, resolved user가 superuser가 아니면 403, 대상이 자기 자신이면 403, 미존재 404, UUID validation 422 |

## 현재 Item endpoint

`ItemPublic`은 `id`, `title`, optional `description`, `owner_id`, `created_at`을 가진다. `ItemsPublic`은 `data: ItemPublic[]`와 `count`를 가진다.

| Method와 경로 | 입력 | 성공 출력 | 오류 |
|---|---|---|---|
| `GET /api/v1/items/?skip=&limit=` | bearer token 또는 auth disabled, 선택 query `skip` 기본 0·`limit` 기본 100 | `ItemsPublic` | auth required 공통 오류, query validation 422 |
| `POST /api/v1/items/` | bearer token 또는 auth disabled, `title`(1~255자), optional `description`(최대 255자) | 생성된 `ItemPublic` | auth required 공통 오류, body validation 422 |
| `GET /api/v1/items/{id}` | bearer token 또는 auth disabled와 UUID path | `ItemPublic` | auth required 공통 오류, 소유자가 아니면 403, 미존재 404, UUID validation 422 |
| `PUT /api/v1/items/{id}` | bearer token 또는 auth disabled, optional `title`·`description`과 UUID path | 갱신된 `ItemPublic` | auth required 공통 오류, 소유자가 아니면 403, 미존재 404, body/path validation 422 |
| `DELETE /api/v1/items/{id}` | bearer token 또는 auth disabled와 UUID path | `{"message":"Item deleted successfully"}` | auth required 공통 오류, 소유자가 아니면 403, 미존재 404, UUID validation 422 |

## Tauri local IPC endpoint

`POST /api/v1/window`은 `{ "action": "toggle" | "maximize" | "restore" | "unmaximize" }` 형태의 JSON을 받아 runtime directory의 `tauri-fastapi.sock`으로 Tauri에 창 상태를 요청한다. 현재 input schema는 action을 일반 문자열로 받으므로 허용 값 검증은 socket 응답에서 일어난다. 성공 시 200과 `status/message` JSON을 반환한다. socket 파일 부재나 연결 거부는 503, timeout은 504, 성공이 아닌 socket 응답은 현재 500으로 변환된다. 이 endpoint는 local window control용이며 학습 domain 계약으로 사용하지 않는다.

## Tauri Provider command 계약

`get_auth_status`는 비밀값 없는 `AuthStatus`를 반환한다. `persistent_state`는 `disconnected`, `connected`, `temporarily_unavailable`, `reauth_required` 중 하나이며 `execution_state`는 `idle`, `connecting`, `restoring`, `refreshing`, `streaming`, `cancelling` 중 하나다. Access Token·Refresh Token·Authorization Code·PKCE verifier는 이 응답과 `provider-status-changed` Event에 포함되지 않는다.

앱 복원은 Credential 존재나 Refresh 성공만으로 connected가 되지 않고 ChatGPT models 인증 Probe 성공을 요구한다. Probe 401 또는 Credential cleanup이 실패하면 `get_auth_status`가 한 번 `AppError`를 반환하며, cleanup 실패 code는 `credential_delete_failed`다. React는 Tauri command 오류를 사용자에게 표시하고 Credential 원문을 저장하지 않는다. `sidecar-error` Event는 setup 이후 lifecycle 오류에 사용하며 startup health 실패에는 발행하지 않는다.

## 향후 제품 계약의 경계

학습 Session·Question·Answer와 최종 Workflow endpoint는 아직 구현되지 않았으므로 현재 계약이 아니다. Provider 연결 metadata와 audit event의 현재 endpoint는 `provider_accounts.py`와 `audit_events.py`가 소유하며, `event_id` 및 `(request_id, sequence)` 재전송은 기존 record를 반환한다. 화면은 local API 소비자이고, 원문 Credential과 SQLite 파일은 소비자 계약에 포함하지 않는다. Provider 호출 실패는 선택된 Provider의 실패로 반환하고 다른 Provider의 성공 응답으로 바꾸지 않는다.

## Rust Local Model Gateway 계약

Gateway는 `127.0.0.1`의 실행 단위 port에서만 제공되며 모든 경로에 `Authorization: Bearer <execution-token>`이 필요하다. Token 누락·불일치는 `401`이다. 성공한 `GET /health`는 `{"status":"ok"}`를 반환하고 Provider 연결을 검사하지 않는다.

`POST /v1/responses`는 `request_id` UUID 문자열, `input` 문자열, 선택 `model`, `stream=true`만 받는다. 알 수 없는 필드, UUID 오류, `stream` 누락·false, allowlist 밖 model은 `422`이며 Provider를 호출하지 않는다. 초기 model allowlist와 기본값은 `gpt-5.4`다. 진행 중인 요청이 있거나 request ID를 재사용하면 `409 busy`다.

Streaming 성공은 `text/event-stream`으로 `response.created`, `response.output_text.delta`, `response.completed`, `error` 이벤트를 사용한다. 각 data에는 필요한 `request_id`만 포함하고 error에는 `code`, 안전한 `message`, `request_id`만 포함한다. 스트림 시작 전 오류는 JSON과 `401`, `409`, `422`, `503` 상태로 반환한다. Credential 없음·재인증·일시 장애는 `provider_disconnected`, `reauth_required`, `temporarily_unavailable` 같은 안전한 코드와 `503`으로 반환하며 자동 fallback은 없다.

`POST /v1/responses/{request_id}/cancel`은 동일 Token과 UUID를 사용한다. 진행 중이면 `202`, 이미 종료된 ID면 `200`, 존재한 적 없는 ID면 `404`다. Streaming 연결 종료도 같은 요청을 자동 취소하며 Gateway는 한 번에 하나의 모델 요청만 실행한다.
