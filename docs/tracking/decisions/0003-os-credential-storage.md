# OS 자격 증명 저장소

## 배경

Access Token, Refresh Token, API Key를 SQLite나 설정 파일에 넣으면 로컬 DB 백업·파일 열람·Frontend 노출 경로가 비밀 유출면이 된다. Refresh Token은 특히 화면이나 sidecar에 영구 전달할 필요가 없다.

## 결정

Credential 저장·Token Refresh·Provider 연결은 Tauri/Rust가 소유한다. Credential은 OS 자격 증명 저장소에만 보관한다. Windows에서는 Windows Credential Manager를 사용한다. SQLite에는 Provider 종류, Account ID, 연결 상태, 만료 시각, 마지막 확인 시각 같은 metadata만 저장한다. Frontend에는 Refresh Token을 전달하지 않고 Python sidecar나 Python Agent에도 영구 전달하지 않는다.

## 선택하지 않은 대안

일반 설정 파일·`.env`·SQLite 저장은 구현이 쉽지만 파일 복사와 백업에 비밀이 따라간다. Frontend local storage는 화면 프로세스에 Refresh Token을 노출한다. sidecar에 Refresh Token을 영구 주입하는 방식은 backend 로그·프로세스 환경·crash dump의 범위를 넓힌다.

## 영향

Provider 연결·갱신·해제는 Tauri/Rust의 OS 저장소와 metadata를 함께 설계해야 한다. OS별 credential backend가 준비되지 않으면 연결 기능을 완료로 표시할 수 없다. Python Agent는 Rust Local Model Gateway를 통해서만 모델에 접근한다. 학습 데이터 삭제와 Credential 삭제는 별도 동작으로 유지한다.
