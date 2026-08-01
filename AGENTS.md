# Self Learning Agent

이 저장소는 Tauri 2 데스크톱 셸, React/TypeScript 화면, Python/FastAPI sidecar를 묶은 개인 설치형 Self Learning Agent의 기반이다. 한 기기에서 한 명이 사용하며, 로컬 SQLite에 학습 세션과 실행 메타데이터를 저장한다. 현재 코드는 FastAPI 템플릿의 사용자 인증·아이템 예제를 포함하지만, 제품 방향은 이를 학습 기능으로 대체하는 것이다.

## 프로젝트 구조

```text
├── CLAUDE.md                  → Claude 작업 진입점
├── AGENTS.md                  → Codex 작업 진입점
├── docs/
│   ├── architecture.md        → 프로세스 구성과 데이터 흐름
│   ├── business-rules.md      → 학습 도메인의 확정 규칙과 계획 경계
│   ├── security.md            → 로컬 앱·Provider Credential·외부 전송 정책
│   ├── standards.md           → 반드시 지켜야 하는 구현·검증 규칙
│   ├── engineering-notes.md   → 현재 코드의 함정과 작업 시 확인점
│   ├── operations.md          → 설치·실행·생성·패키징 절차
│   ├── contracts.md           → 현재 API와 향후 소비자 계약
│   └── tracking/
│       ├── status.md          → 현재 구현 상태와 전체 범위 대비 잔여 작업
│       ├── decisions/
│       │   ├── index.md       → 기술·제품 결정 목록
│       │   └── NNNN-*.md      → 결정별 배경·대안·영향
│       └── findings.md        → 지금 해결하지 못한 문제와 영향
├── fastapi/AGENTS.md          → Python sidecar 작업 규칙
├── frontend/AGENTS.md         → React 화면과 생성 클라이언트 작업 규칙
└── tauri/AGENTS.md            → 데스크톱 셸·sidecar lifecycle 작업 규칙
```

## 반드시 지킬 것

- 이 프로젝트의 작업 상태·계획·인계는 `.dryforge/`만 사용한다. `superpowers` plugin은 이 프로젝트 스코프에서 사용하거나 활성화하지 않는다.
- 앱 자체의 회원가입·로그인·JWT·관리자·다중 사용자 구조를 새 기능으로 되살리지 않는다.
- Access Token, Refresh Token, API Key를 SQLite·일반 설정 파일·Frontend·로그에 원문으로 남기지 않는다.
- 사용자가 선택한 Provider가 실패해도 다른 Provider로 자동 전환하지 않는다. 재시도·인증 갱신·사용자 선택만 허용한다.
- Python Agent는 실행·Workflow orchestration만 담당하고, 모델 접근은 Rust Local Model Gateway의 Custom LLM Adapter를 통해서만 한다. Refresh Token과 API Key는 Python Agent에 두지 않는다.
- SQLite 스키마 변경은 재현 가능한 migration으로 남기고, OpenAPI에서 파생되는 생성 클라이언트와 실제 API 계약을 함께 검증한다.
- 모델 호출에는 사용자가 선택한 자료와 최소 Context만 보내며 전체 데이터베이스·전체 History·Credential·로그를 보내지 않는다.

## 작업 전 확인

모든 작업은 `docs/standards.md`, `docs/engineering-notes.md`, 변경 대상 영역의 `AGENTS.md`를 먼저 읽는다. 인증이나 Provider 연결을 건드리면 Credential 저장·외부 전송·자동 전환 금지 규칙을 먼저 확인한다. Schema나 migration을 건드리면 개발 DB와 배포 DB의 경로 차이, sidecar 시작 시 migration 동작, rollback 가능성을 확인한다. API 모델을 바꾸면 `scripts/generate-client.sh`의 OpenAPI → TypeScript → Rust 순서를 확인하고 생성 결과를 직접 수정하지 않는다. Tauri lifecycle을 바꾸면 sidecar health check, 종료 순서, Unix socket 정리, Windows 동작을 함께 확인한다.

## 문제 보고 기준

Credential 노출, 선택하지 않은 Provider로의 데이터 전송, migration으로 인한 기존 학습 데이터 손실, sidecar가 종료되지 않아 프로세스·포트·소켓이 남는 문제는 즉시 사용자에게 보고한다. 그 밖의 재현 가능한 결함, 테스트 부재, 템플릿 잔재, 문서와 코드의 불일치는 `docs/tracking/findings.md`에 기록한다.
