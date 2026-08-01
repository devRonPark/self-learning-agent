$ErrorActionPreference = "Stop"

$projectRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\")).Path
$runRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("self-learning-agent-e2e-" + [guid]::NewGuid().ToString())
$statePath = Join-Path $runRoot "mock-auth.state"
$driverProcess = $null
$frontendProcess = $null
$previousE2e = $env:SELF_LEARNING_E2E
$previousE2eState = $env:SELF_LEARNING_E2E_STATE
$previousE2eApp = $env:SELF_LEARNING_E2E_APP
$previousTauriConfig = $env:TAURI_CONFIG
$existingAppProcessIds = @(
    Get-CimInstance Win32_Process -Filter "Name='tauri-fastapi-full-stack-template.exe'" -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty ProcessId
)
$appPath = $null

function Stop-TrackedProcessTree([int] $rootProcessId) {
    $snapshot = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    $tracked = [System.Collections.Generic.HashSet[int]]::new()
    [void]$tracked.Add($rootProcessId)
    $changed = $true
    while ($changed) {
        $changed = $false
        foreach ($process in $snapshot) {
            if ($tracked.Contains([int]$process.ParentProcessId) -and $tracked.Add([int]$process.ProcessId)) {
                $changed = $true
            }
        }
    }
    $currentProcessIds = @(
        Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty ProcessId
    )
    foreach ($processId in $tracked) {
        if ($processId -in $currentProcessIds) {
            try {
                & taskkill.exe /PID $processId /T /F 2>$null | Out-Null
            }
            catch {
                # The process may exit between the snapshot and taskkill call.
            }
        }
    }
}

New-Item -ItemType Directory -Path $runRoot | Out-Null

try {
    $env:SELF_LEARNING_E2E = "1"
    $env:SELF_LEARNING_E2E_STATE = $statePath
    $env:TAURI_CONFIG = '{"bundle":{"externalBin":[]}}'

    Push-Location (Join-Path $projectRoot "frontend")
    try {
        bun run build
    }
    finally {
        Pop-Location
    }

    $frontendProcess = Start-Process -FilePath "bun.exe" -ArgumentList "run", "preview", "--host", "127.0.0.1", "--port", "1420" -WorkingDirectory (Join-Path $projectRoot "frontend") -PassThru -WindowStyle Hidden
    $frontendReady = $false
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        $client = New-Object System.Net.Sockets.TcpClient
        try {
            $client.Connect("127.0.0.1", 1420)
            $frontendReady = $true
            break
        }
        catch {
            Start-Sleep -Milliseconds 250
        }
        finally {
            $client.Dispose()
        }
    }
    if (-not $frontendReady) {
        throw "Vite preview did not listen on 127.0.0.1:1420"
    }

    cargo build --manifest-path (Join-Path $projectRoot "tauri\Cargo.toml")

    $appPath = Join-Path $projectRoot "tauri\target\debug\tauri-fastapi-full-stack-template.exe"
    if (-not (Test-Path -LiteralPath $appPath)) {
        throw "Tauri debug binary was not produced: $appPath"
    }

    $nativeDriver = (Get-Command msedgedriver.exe -ErrorAction SilentlyContinue).Source
    if (-not $nativeDriver) {
        $nativeDriver = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Recurse -Filter msedgedriver.exe -ErrorAction SilentlyContinue |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if (-not $nativeDriver) {
        throw "msedgedriver.exe is required. Install Microsoft Edge WebDriver with winget."
    }

    $driverProcess = Start-Process -FilePath "tauri-driver.exe" -ArgumentList "--port", "4444", "--native-driver", $nativeDriver -PassThru -WindowStyle Hidden
    $driverReady = $false
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        $client = New-Object System.Net.Sockets.TcpClient
        try {
            $client.Connect("127.0.0.1", 4444)
            $driverReady = $true
            break
        }
        catch {
            Start-Sleep -Milliseconds 250
        }
        finally {
            $client.Dispose()
        }
    }
    if (-not $driverReady) {
        throw "tauri-driver did not listen on 127.0.0.1:4444"
    }

    $env:SELF_LEARNING_E2E_APP = $appPath
    Push-Location (Join-Path $projectRoot "frontend")
    try {
        bun run e2e:mock-ui
    }
    finally {
        Pop-Location
    }
}
finally {
    if ($null -ne $frontendProcess) {
        Stop-TrackedProcessTree $frontendProcess.Id
        $frontendProcess.WaitForExit()
    }
    if ($null -ne $driverProcess) {
        Stop-TrackedProcessTree $driverProcess.Id
        $driverProcess.WaitForExit()
    }

    if ($null -ne $appPath) {
        $newAppProcesses = @(
            Get-CimInstance Win32_Process -Filter "Name='tauri-fastapi-full-stack-template.exe'" -ErrorAction SilentlyContinue |
                Where-Object {
                    $_.ProcessId -notin $existingAppProcessIds -and $_.ExecutablePath -eq $appPath
                }
        )
        foreach ($appProcess in $newAppProcesses) {
            & taskkill.exe /PID $appProcess.ProcessId /T /F | Out-Null
        }
    }
    if ($null -eq $previousE2e) { Remove-Item Env:SELF_LEARNING_E2E -ErrorAction SilentlyContinue } else { $env:SELF_LEARNING_E2E = $previousE2e }
    if ($null -eq $previousE2eState) { Remove-Item Env:SELF_LEARNING_E2E_STATE -ErrorAction SilentlyContinue } else { $env:SELF_LEARNING_E2E_STATE = $previousE2eState }
    if ($null -eq $previousE2eApp) { Remove-Item Env:SELF_LEARNING_E2E_APP -ErrorAction SilentlyContinue } else { $env:SELF_LEARNING_E2E_APP = $previousE2eApp }
    if ($null -eq $previousTauriConfig) { Remove-Item Env:TAURI_CONFIG -ErrorAction SilentlyContinue } else { $env:TAURI_CONFIG = $previousTauriConfig }
    if (Test-Path -LiteralPath $runRoot) {
        Remove-Item -LiteralPath $runRoot -Recurse -Force -ErrorAction Stop
        if (Test-Path -LiteralPath $runRoot) {
            throw "E2E temporary directory was not removed: $runRoot"
        }
    }
}
