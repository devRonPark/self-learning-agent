# E2E 검증

## Mock OAuth UI E2E

Windows에서 실계정과 원문 Credential 없이 Tauri WebView의 핵심 흐름을 자동 검증한다. `SELF_LEARNING_E2E=1`일 때만 debug build가 mock OAuth, mock Streaming, 임시 상태 marker를 사용한다. production build와 일반 개발 실행은 이 경로를 사용하지 않는다.

사전 조건:

- Windows WebView2 Runtime
- Rust toolchain
- Bun
- `tauri-driver` (`cargo install tauri-driver`)
- Microsoft Edge WebDriver (`winget install --id Microsoft.EdgeDriver`)
- `frontend`의 `selenium-webdriver` dependency

실행:

```powershell
.\scripts\run-tauri-e2e.ps1
```

### Windows WebView2와 EdgeDriver 버전 맞추기

`tauri-driver`는 Tauri WebView2 Runtime과 동일한 EdgeDriver major 버전이 필요하다. 먼저 WebView2 버전을 확인한다.

```powershell
Get-ChildItem 'C:\Program Files (x86)\Microsoft\EdgeWebView\Application' -Directory |
    Sort-Object Name -Descending |
    Select-Object -First 1 Name
```

`winget install Microsoft.EdgeDriver`가 최신 드라이버를 설치해 WebView2보다 앞선 버전이 될 수 있다. 이 경우 WebView2 버전에 맞는 공식 드라이버를 임시 디렉터리에 받아 PATH 우선순위로 실행한다. 예시는 WebView2 `150.0.4078.105` 기준이다.

```powershell
$driverRoot = Join-Path $env:TEMP 'self-learning-agent-msedgedriver-150'
New-Item -ItemType Directory -Path $driverRoot -Force | Out-Null
curl.exe -L --fail `
  --output (Join-Path $driverRoot 'driver.zip') `
  'https://msedgedriver.microsoft.com/150.0.4078.105/edgedriver_win64.zip'
Expand-Archive -LiteralPath (Join-Path $driverRoot 'driver.zip') -DestinationPath $driverRoot -Force
$env:PATH = "$driverRoot;$env:PATH"
.\scripts\run-tauri-e2e.ps1
```

드라이버 URL의 버전은 설치된 WebView2의 버전으로 바꾼다. 성공 기준은 마지막에 다음 문장이 출력되는 것이다.

```text
Mock OAuth E2E passed: connect, streaming, restart restore, logout
```

`session not created`와 함께 `only supports Microsoft Edge version X`가 나오면 코드 문제가 아니라 WebView2와 EdgeDriver 버전 불일치다.

검증 범위:

1. ChatGPT 로그인 버튼으로 mock OAuth 연결
2. mock Streaming 응답 표시
3. 앱 종료·재실행 뒤 marker 기반 연결 복원
4. 로그아웃 뒤 `disconnected` 표시와 marker 삭제

marker는 OS Credential Manager, SQLite, `.data`, 로그에 저장되지 않으며 실행 종료 때 임시 경로와 함께 삭제된다. 테스트가 실제 OAuth endpoint나 실계정 Credential을 호출하지 않는지 유지해야 한다.

## 실계정 검증의 경계

실제 OAuth callback, MFA, 외부 ChatGPT endpoint는 이 자동화에 포함하지 않는다. 외부 IdP 정책과 사용자 Credential을 CI에 넣지 않기 위해 Windows 격리 계정에서 별도 수동 smoke로 수행한다. 자동화 결과는 실계정 연결 성공의 증거로 간주하지 않는다.

## 실패 시 확인

- `tauri-driver`가 PATH에 있는지 확인한다.
- `SELF_LEARNING_E2E_APP`로 지정된 debug executable이 생성됐는지 확인한다.
- WebView2 Runtime이 설치되어 있는지 확인한다.
- 실패 후에도 앱·preview·driver가 남으면 테스트가 기록한 PID 트리를 종료하고, `.data`와 기존 Windows Credential은 삭제하지 않는다.

현재 검증 환경에서는 WebView2 `150.0.4078.105`와 동일 버전의 EdgeDriver를 임시 PATH로 사용해 위 E2E를 통과했다. 이 기록은 테스트 실행 방법의 재현을 위한 것이며, 실제 OAuth 계정이나 Credential 값을 포함하지 않는다.
