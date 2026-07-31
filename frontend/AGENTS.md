# React 화면 작업 규칙

## 범위

`frontend/`는 Tauri WebView에서 실행되는 React/TypeScript 화면, route, UI component, local backend API 호출, OpenAPI에서 생성된 TypeScript client를 소유한다. 현재 로그인·관리자·Item 화면은 template 상태이고, 목표는 학습 세션·질문·답변·Provider 설정 화면이다.

## 경계

이 영역은 SQLite, Alembic, Python migration, Tauri child process, OS Credential 저장소를 직접 다루지 않는다. Refresh Token을 화면으로 가져오거나 local storage에 저장하지 않는다. Provider 선택 UI는 Tauri/Rust 경계에 명시적으로 전달하며, Provider 자동 fallback을 화면의 암묵적 동작으로 만들지 않는다.

## 지켜야 하는 상태

사용자가 선택한 Provider와 학습 범위가 화면 상태에 명시적으로 드러나야 한다. Provider 실패를 다른 endpoint의 성공처럼 표시하지 않는다. 모델 호출 요청은 현재 질문·답변과 선택된 자료 범위만 포함해야 하며 전체 database나 History를 화면에서 한 번에 전달하지 않는다.

## 구현 방식

route는 `src/routes`의 TanStack Router file-based convention을 따르고, 재사용 화면은 `src/components`, API 호출은 `src/client`, 반복 상태 처리는 `src/hooks`에 둔다. `src/client`의 `sdk.gen.ts`, `types.gen.ts`, `schemas.gen.ts`와 core 파일은 generated 결과이므로 수동으로 endpoint나 domain 규칙을 추가하지 않는다. backend 계약이 바뀌면 OpenAPI를 다시 생성한 뒤 화면을 맞춘다.

## 테스트

새 화면은 loading·empty·validation·backend error·Provider failure·재시도 상태를 확인해야 한다. 특히 Credential 값이 DOM·local storage·error toast에 나타나지 않는지, 선택되지 않은 자료가 요청 payload에 포함되지 않는지 확인한다. 현재 저장소에는 Frontend 자동 test가 없으므로 lint와 실제 API 실행은 서로 다른 검증으로 기록한다.
