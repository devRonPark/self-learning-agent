# 명시적 Provider 선택

## 배경

ChatGPT OAuth와 OpenAI-compatible endpoint는 비용, 개인정보 정책, 모델 동작이 다르다. 한 Provider 장애 때 자동 fallback하면 사용자가 의도하지 않은 endpoint로 학습 데이터가 전송될 수 있고 장애와 품질 차이도 숨겨진다.

## 결정

사용자가 설정에서 Provider를 명시적으로 선택하고 Tauri/Rust가 그 선택과 Token Refresh를 소유한다. ChatGPT OAuth를 기본 권장 Provider로 표시할 수 있지만, 선택된 Provider가 실패해도 다른 Provider로 자동 전환하지 않는다. 동일 Provider 재시도, 인증 갱신, 사용자가 직접 Provider 변경만 허용한다. Python Agent와 Google ADK 후보는 Rust Local Model Gateway를 통해서만 선택된 Provider에 접근한다.

## 선택하지 않은 대안

장애 시 보조 Provider로 자동 전환하는 방식은 UX는 단순하지만 데이터 이동과 비용을 사용자 선택 밖에서 바꾼다. 항상 ChatGPT만 허용하는 방식은 OpenAI-compatible endpoint를 사용할 수 있다는 제품 방향을 버린다.

## 영향

Provider 오류는 성공한 다른 Provider 응답으로 숨기지 않고 사용자에게 선택된 Provider의 실패로 보여야 한다. 실행 metadata에 실제 Provider와 model을 남겨야 하며, 재시도 정책은 Provider 경계를 넘지 않는다.
