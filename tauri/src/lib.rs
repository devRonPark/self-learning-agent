pub mod app_state;
pub mod auth;
mod backend;
pub mod gateway;

#[cfg(test)]
mod app_state_tests;

mod config;
mod socket_server;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Condvar, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{ipc::Channel, AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

use tauri_plugin_shell::process::CommandEvent;
use tauri_plugin_shell::ShellExt;

use backend::sidecar_environment;
use backend::{
    AuditEventRequest, BackendAuditSink, BackendClient, BackendMetadataStore, InternalToken,
    ProviderAccountUpdateRequest,
};
use config::{Settings, SETTINGS};
use socket_server::{start_socket_server, stop_socket_server, SocketServerState};

use app_state::{AppError, AppState, AuthStatus, PromptSink, StatusEventSink};
use auth::callback_server::LoopbackCallbackListener;
use auth::oauth::{AuthErrorCode, TokenResponse};
use gateway::{GatewayEnvelope, GatewayHttpState};

// Global state to hold the sidecar process handle
struct SidecarState {
    child: Mutex<Option<tauri_plugin_shell::process::CommandChild>>,
    pid: Mutex<Option<u32>>,
    internal_token: Arc<InternalToken>,
    status: Mutex<SidecarStatusPayload>,
    stopping: AtomicBool,
    terminated: (Mutex<bool>, Condvar),
    _instance_guard: SingleInstanceGuard,
}

#[cfg(windows)]
struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

#[cfg(not(windows))]
struct SingleInstanceGuard;

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn acquire_instance_guard() -> Result<SingleInstanceGuard, String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        let name: Vec<u16> = "Local\\SelfLearningAgent"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) }
            .map_err(|_| "sidecar_duplicate_instance".to_string())?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            return Err("sidecar_duplicate_instance".into());
        }
        return Ok(SingleInstanceGuard(handle));
    }
    #[cfg(not(windows))]
    {
        Ok(SingleInstanceGuard)
    }
}

#[cfg(windows)]
fn show_duplicate_instance_error() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe {
        let _ = MessageBoxW(
            None,
            w!("sidecar_duplicate_instance: Self Learning Agent is already running."),
            w!("Self Learning Agent"),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn show_duplicate_instance_error() {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct SidecarStatusPayload {
    status: String,
    api_base_url: Option<String>,
    error_code: Option<String>,
    message: String,
}

impl SidecarStatusPayload {
    fn starting() -> Self {
        Self {
            status: "starting".into(),
            api_base_url: None,
            error_code: None,
            message: "Starting local backend".into(),
        }
    }

    fn ready(api_base_url: String) -> Self {
        Self {
            status: "ready".into(),
            api_base_url: Some(api_base_url),
            error_code: None,
            message: "Local backend ready".into(),
        }
    }

    fn failed(error_code: &str, message: &str) -> Self {
        Self {
            status: "failed".into(),
            api_base_url: None,
            error_code: Some(error_code.into()),
            message: message.into(),
        }
    }

    fn stopped() -> Self {
        Self {
            status: "stopped".into(),
            api_base_url: None,
            error_code: None,
            message: "Local backend stopped".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SidecarFailure {
    code: &'static str,
    message: &'static str,
}

impl SidecarFailure {
    const fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
}

impl std::fmt::Display for SidecarFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct BoundAnnouncement {
    event: String,
    host: String,
    port: u16,
}

impl BoundAnnouncement {
    fn api_base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }
}

enum SidecarProcessEvent {
    Stdout(Vec<u8>),
    Error,
    Terminated,
}

enum HealthProbe {
    Ready,
    Retry,
    Rejected,
}

unsafe impl Send for SidecarState {}
unsafe impl Sync for SidecarState {}

fn publish_sidecar_status(app: &tauri::AppHandle, payload: SidecarStatusPayload) {
    *app.state::<SidecarState>().status.lock().unwrap() = payload.clone();
    let _ = app.emit("sidecar-state-changed", payload);
}

fn parse_bound_message(bytes: &[u8]) -> Result<BoundAnnouncement, SidecarFailure> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        SidecarFailure::new(
            "sidecar_protocol_error",
            "Backend bound message is not valid UTF-8.",
        )
    })?;
    let announcement: BoundAnnouncement = serde_json::from_str(text).map_err(|_| {
        SidecarFailure::new(
            "sidecar_protocol_error",
            "Backend bound message is malformed.",
        )
    })?;
    if announcement.event != "bound" || announcement.host != "127.0.0.1" || announcement.port == 0 {
        return Err(SidecarFailure::new(
            "sidecar_protocol_error",
            "Backend announced an invalid loopback address.",
        ));
    }
    Ok(announcement)
}

fn remaining_wait(deadline: Instant, maximum: Duration) -> Result<Duration, SidecarFailure> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(SidecarFailure::new(
            "sidecar_start_timeout",
            "Backend did not become ready within 30 seconds.",
        ))
    } else {
        Ok(remaining.min(maximum))
    }
}

fn await_sidecar_ready(
    receiver: &mpsc::Receiver<SidecarProcessEvent>,
    deadline: Instant,
    interval: Duration,
    mut health_probe: impl FnMut(&BoundAnnouncement) -> HealthProbe,
) -> Result<BoundAnnouncement, SidecarFailure> {
    let announcement =
        match receiver.recv_timeout(remaining_wait(deadline, Duration::from_secs(30))?) {
            Ok(SidecarProcessEvent::Stdout(line)) => parse_bound_message(&line)?,
            Ok(SidecarProcessEvent::Error) => {
                return Err(SidecarFailure::new(
                    "sidecar_protocol_error",
                    "Backend output could not be read.",
                ));
            }
            Ok(SidecarProcessEvent::Terminated) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(SidecarFailure::new(
                    "sidecar_exited",
                    "Backend exited before it became ready.",
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(SidecarFailure::new(
                    "sidecar_start_timeout",
                    "Backend did not announce a port within 30 seconds.",
                ));
            }
        };

    loop {
        while let Ok(event) = receiver.try_recv() {
            match event {
                SidecarProcessEvent::Stdout(_) => {
                    return Err(SidecarFailure::new(
                        "sidecar_protocol_error",
                        "Backend sent more than one bound message.",
                    ));
                }
                SidecarProcessEvent::Error => {
                    return Err(SidecarFailure::new(
                        "sidecar_protocol_error",
                        "Backend output could not be read.",
                    ));
                }
                SidecarProcessEvent::Terminated => {
                    return Err(SidecarFailure::new(
                        "sidecar_exited",
                        "Backend exited before it became ready.",
                    ));
                }
            }
        }

        match health_probe(&announcement) {
            HealthProbe::Ready => return Ok(announcement),
            HealthProbe::Rejected => {
                return Err(SidecarFailure::new(
                    "sidecar_health_failed",
                    "Backend health check returned a non-200 response.",
                ));
            }
            HealthProbe::Retry => thread::sleep(remaining_wait(deadline, interval)?),
        }
    }
}

fn probe_backend_health(announcement: &BoundAnnouncement, token: &InternalToken) -> HealthProbe {
    let endpoint = format!("{}/api/v1/health", announcement.api_base_url());
    match ureq::get(&endpoint)
        .set("Authorization", &format!("Bearer {}", token.as_str()))
        .set("X-Internal-Token", token.as_str())
        .call()
    {
        Ok(response) if response.status() == 200 => HealthProbe::Ready,
        Ok(_) | Err(ureq::Error::Status(_, _)) => HealthProbe::Rejected,
        Err(ureq::Error::Transport(_)) => HealthProbe::Retry,
    }
}

fn development_data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("tauri directory must have a project root")
        .join(".data")
}

fn watch_running_sidecar(app: AppHandle, receiver: mpsc::Receiver<SidecarProcessEvent>) {
    thread::spawn(move || {
        if let Ok(event) = receiver.recv() {
            let state = app.state::<SidecarState>();
            match event {
                SidecarProcessEvent::Terminated => {
                    let (terminated, wake) = &state.terminated;
                    *terminated.lock().unwrap() = true;
                    wake.notify_all();
                    *state.pid.lock().unwrap() = None;
                    if !state.stopping.load(Ordering::SeqCst) {
                        publish_sidecar_status(
                            &app,
                            SidecarStatusPayload::failed(
                                "sidecar_exited",
                                "The local backend stopped unexpectedly. Restart the app.",
                            ),
                        );
                    }
                }
                SidecarProcessEvent::Stdout(_) | SidecarProcessEvent::Error => {
                    if !state.stopping.load(Ordering::SeqCst) {
                        publish_sidecar_status(
                            &app,
                            SidecarStatusPayload::failed(
                                "sidecar_protocol_error",
                                "The local backend violated its startup protocol. Restart the app.",
                            ),
                        );
                        terminate_sidecar_process(&state);
                    }
                }
            }
        }
    });
}

fn cleanup_failed_start(app: &AppHandle, failure: SidecarFailure) -> SidecarFailure {
    let state = app.state::<SidecarState>();
    state.stopping.store(true, Ordering::SeqCst);
    terminate_sidecar_process(&state);
    *state.pid.lock().unwrap() = None;
    publish_sidecar_status(
        app,
        SidecarStatusPayload::failed(failure.code, failure.message),
    );
    failure
}

fn terminate_sidecar_process(state: &SidecarState) -> bool {
    let pid = *state.pid.lock().unwrap();
    let mut terminated = pid.is_none_or(process_has_exited);
    if !terminated {
        terminated = pid.is_some_and(|pid| {
            force_kill_process_tree(pid, Duration::from_secs(1))
        });
    }
    if !terminated {
        if let Some(child) = state.child.lock().unwrap().take() {
            terminated = child.kill().is_ok();
        }
    } else {
        let _ = state.child.lock().unwrap().take();
    }
    terminated && pid.is_none_or(process_has_exited)
}

/// Start and own FastAPI in both development and packaged builds.
fn start_backend(app: &tauri::AppHandle) -> Result<(), SidecarFailure> {
    publish_sidecar_status(app, SidecarStatusPayload::starting());

    #[cfg(debug_assertions)]
    if Settings::is_e2e_mode() {
        let base_url = SETTINGS.backend_url();
        app.state::<BackendClient>().set_base_path(base_url.clone());
        publish_sidecar_status(app, SidecarStatusPayload::ready(base_url));
        return Ok(());
    }

    let startup_deadline = Instant::now() + SETTINGS.health_check_timeout();
    let state = app.state::<SidecarState>();
    let data_dir = if Settings::is_dev_mode() {
        development_data_dir()
    } else {
        app.path().app_data_dir().map_err(|_| {
            SidecarFailure::new(
                "sidecar_spawn_failed",
                "Backend data directory is unavailable.",
            )
        })?
    };
    std::fs::create_dir_all(&data_dir).map_err(|_| {
        SidecarFailure::new(
            "sidecar_spawn_failed",
            "Backend data directory could not be created.",
        )
    })?;

    let mut env = sidecar_environment(&data_dir, &state.internal_token);
    env.insert("HOST".into(), "127.0.0.1".into());
    env.insert("PORT".into(), "0".into());
    if !Settings::is_dev_mode() {
        env.insert("ENVIRONMENT".into(), "production".into());
    }
    app.state::<GatewayHttpState>().append_environment(&mut env);

    let command = if Settings::is_dev_mode() {
        app.shell()
            .command("uv")
            .args(["run", "python", "-m", "app.main"])
            .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fastapi"))
    } else {
        app.shell().sidecar("fastapi-server").map_err(|_| {
            SidecarFailure::new(
                "sidecar_binary_missing",
                "Packaged backend executable is missing.",
            )
        })?
    };
    let (mut shell_events, child) = command.envs(env).spawn().map_err(|_| {
        SidecarFailure::new(
            "sidecar_spawn_failed",
            "Backend process could not be started.",
        )
    })?;
    let pid = child.pid();
    *state.pid.lock().unwrap() = Some(pid);
    *state.child.lock().unwrap() = Some(child);
    state.stopping.store(false, Ordering::SeqCst);
    *state.terminated.0.lock().unwrap() = false;

    let (process_sender, process_receiver) = mpsc::channel();
    tauri::async_runtime::spawn(async move {
        while let Some(event) = shell_events.recv().await {
            let event = match event {
                CommandEvent::Stdout(line) => Some(SidecarProcessEvent::Stdout(line)),
                CommandEvent::Error(_) => Some(SidecarProcessEvent::Error),
                CommandEvent::Terminated(_) => Some(SidecarProcessEvent::Terminated),
                CommandEvent::Stderr(_) => None,
                _ => None,
            };
            if let Some(event) = event {
                let terminated = matches!(event, SidecarProcessEvent::Terminated);
                if process_sender.send(event).is_err() || terminated {
                    break;
                }
            }
        }
    });

    let announcement = await_sidecar_ready(
        &process_receiver,
        startup_deadline,
        SETTINGS.health_check_interval(),
        |announcement| probe_backend_health(announcement, &state.internal_token),
    )
    .map_err(|failure| cleanup_failed_start(app, failure))?;
    let base_url = announcement.api_base_url();
    app.state::<BackendClient>().set_base_path(base_url.clone());
    publish_sidecar_status(app, SidecarStatusPayload::ready(base_url));
    watch_running_sidecar(app.clone(), process_receiver);
    Ok(())
}

fn startup_backend_error(error: impl std::fmt::Display) -> std::io::Error {
    log::error!("sidecar startup failed: {error}");
    std::io::Error::other("FastAPI sidecar failed readiness")
}

fn wait_for_api_port_to_close(base_url: &str, timeout: Duration) -> bool {
    let Some(address) = base_url.strip_prefix("http://") else {
        return false;
    };
    let Ok(address) = address.parse() else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100)) {
            Err(_) => return true,
            Ok(_) if Instant::now() >= deadline => return false,
            Ok(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

#[cfg(windows)]
fn force_kill_process_tree(pid: u32, timeout: Duration) -> bool {
    use std::os::windows::process::CommandExt;
    let Ok(mut taskkill) = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(0x0800_0000)
        .spawn() else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match taskkill.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = taskkill.kill();
                let _ = taskkill.wait();
                return false;
            }
        }
    }
}

#[cfg(not(windows))]
fn force_kill_process_tree(_pid: u32, _timeout: Duration) -> bool {
    false
}

#[cfg(windows)]
fn process_has_exited(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return true;
        };
        let exited = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
        let _ = CloseHandle(process);
        exited
    }
}

#[cfg(not(windows))]
fn process_has_exited(_pid: u32) -> bool {
    true
}

/// Request graceful shutdown, then force-clean the process tree after five seconds.
fn stop_backend(app: &tauri::AppHandle) {
    let state = app.state::<SidecarState>();
    if state.stopping.swap(true, Ordering::SeqCst) {
        return;
    }
    let base_url = state.status.lock().unwrap().api_base_url.clone();
    let pid = *state.pid.lock().unwrap();
    if pid.is_none() {
        publish_sidecar_status(app, SidecarStatusPayload::stopped());
        return;
    }
    let shutdown_deadline = Instant::now() + Duration::from_secs(5);
    if let Some(base_url) = &base_url {
        let _ = ureq::AgentBuilder::new()
            .timeout(
                shutdown_deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(1)),
            )
            .build()
            .post(&format!("{base_url}/internal/shutdown"))
            .set("X-Internal-Token", state.internal_token.as_str())
            .call();
    }

    let (terminated, wake) = &state.terminated;
    let (terminated, _) = wake
        .wait_timeout_while(
            terminated.lock().unwrap(),
            shutdown_deadline.saturating_duration_since(Instant::now()),
            |value| !*value,
        )
        .unwrap();
    let exited_gracefully = *terminated;
    drop(terminated);

    let mut cleanup_ok = true;
    if !exited_gracefully {
        log::warn!("sidecar_shutdown_timeout: forcing backend process tree cleanup");
        cleanup_ok = {
            let remaining = shutdown_deadline.saturating_duration_since(Instant::now());
            pid.is_some_and(|pid| force_kill_process_tree(pid, remaining))
        };
        if !cleanup_ok {
            if let Some(child) = state.child.lock().unwrap().take() {
                cleanup_ok = child.kill().is_ok();
            }
        }
    }
    let _ = state.child.lock().unwrap().take();
    let process_exited = pid.is_none_or(process_has_exited);
    let port_closed = if process_exited {
        true
    } else {
        base_url.as_deref().is_none_or(|url| {
            let remaining = shutdown_deadline.saturating_duration_since(Instant::now());
            !remaining.is_zero()
                && wait_for_api_port_to_close(url, remaining.min(Duration::from_secs(1)))
        })
    };
    *state.pid.lock().unwrap() = None;

    if cleanup_ok && process_exited && port_closed {
        publish_sidecar_status(app, SidecarStatusPayload::stopped());
    } else {
        log::error!("sidecar_cleanup_failed: backend process or listener remains");
        publish_sidecar_status(
            app,
            SidecarStatusPayload::failed(
                "sidecar_cleanup_failed",
                "The local backend could not be cleaned up completely.",
            ),
        );
    }
}

#[tauri::command]
fn get_sidecar_status(state: State<'_, SidecarState>) -> SidecarStatusPayload {
    state.status.lock().unwrap().clone()
}

fn stop_gateway(app: &tauri::AppHandle) {
    app.state::<GatewayHttpState>().stop();
}

/// Get the app data directory path
#[tauri::command]
fn get_data_dir(app: tauri::AppHandle) -> Result<String, String> {
    app.path()
        .app_data_dir()
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string())
}

/// Check if running in development mode
#[tauri::command]
fn is_dev_mode() -> bool {
    Settings::is_dev_mode()
}

/// Toggle window maximize/restore
#[tauri::command]
fn toggle_window_maximize(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("main") {
        let is_maximized = window.is_maximized().map_err(|e| e.to_string())?;

        if is_maximized {
            window.unmaximize().map_err(|e| e.to_string())?;
        } else {
            window.maximize().map_err(|e| e.to_string())?;
        }
        Ok(())
    } else {
        Err("Main window not found".to_string())
    }
}

struct TauriStatusSink(AppHandle);

impl StatusEventSink for TauriStatusSink {
    fn status_changed(&self, status: &AuthStatus) {
        let _ = self.0.emit("provider-status-changed", status);
    }
}

struct ChannelPromptSink(Channel<GatewayEnvelope>);

impl PromptSink for ChannelPromptSink {
    fn send(&self, envelope: GatewayEnvelope) {
        let _ = self.0.send(envelope);
    }
}

#[tauri::command]
async fn start_chatgpt_oauth(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AuthStatus, AppError> {
    #[cfg(debug_assertions)]
    if std::env::var("SELF_LEARNING_E2E").as_deref() == Ok("1") {
        state.begin_oauth();
        state.complete_oauth(TokenResponse {
            id_token: "e2e-mock-id".to_string(),
            access_token: "e2e-mock-access".to_string(),
            refresh_token: "e2e-mock-refresh".to_string(),
            expires_in: 3600,
        })?;
        return Ok(state.status());
    }

    state.begin_oauth();
    let pending = state.pending_oauth();
    let generation = pending.lock().unwrap().next_generation();
    let failure_state = (*state).clone();
    let listener = match LoopbackCallbackListener::bind(
        Arc::clone(&pending),
        state.completing_exchanger(),
        generation,
        Arc::new(move || failure_state.fail_oauth_with_code("oauth_cancelled")),
    )
    .await
    {
        Ok(listener) => listener,
        Err(error) => {
            state.fail_oauth();
            return Err(map_auth_error(error.code));
        }
    };
    let attempt = pending
        .lock()
        .unwrap()
        .start_attempt(Some(Box::new(listener)));
    let authorize_url = attempt.authorize_url().map_err(|error| {
        state.fail_oauth();
        map_auth_error(error.code)
    })?;
    if app.opener().open_url(authorize_url, None::<&str>).is_err() {
        state.fail_oauth();
        return Err(AppError::from_code("oauth_browser_failed"));
    }
    Ok(state.status())
}

#[tauri::command]
fn get_auth_status(state: State<'_, AppState>) -> Result<AuthStatus, AppError> {
    state.auth_status()
}

#[tauri::command]
fn retry_provider(state: State<'_, AppState>) -> Result<AuthStatus, AppError> {
    state.restore();
    state.auth_status()
}

#[tauri::command]
fn set_default_provider(
    provider: String,
    state: State<'_, AppState>,
) -> Result<AuthStatus, AppError> {
    state.set_default_provider(&provider)
}

#[tauri::command]
fn logout(state: State<'_, AppState>) -> Result<AuthStatus, AppError> {
    state.logout()?;
    Ok(state.status())
}

#[tauri::command]
fn start_codex_prompt(
    prompt: String,
    model: Option<String>,
    on_event: Channel<GatewayEnvelope>,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    state.start_prompt_with_model(prompt, model, Arc::new(ChannelPromptSink(on_event)))
}

#[tauri::command]
fn cancel_codex_prompt(request_id: String, state: State<'_, AppState>) -> Result<(), AppError> {
    state.cancel_prompt(&request_id)
}

#[tauri::command]
async fn get_provider_account(
    provider_type: String,
    client: State<'_, BackendClient>,
) -> Result<client::models::ModelProviderAccountPublic, AppError> {
    client.get_provider_account(&provider_type).await
}

#[tauri::command]
async fn update_provider_account(
    provider_type: String,
    update: ProviderAccountUpdateRequest,
    client: State<'_, BackendClient>,
) -> Result<client::models::ModelProviderAccountPublic, AppError> {
    client
        .put_provider_account(&provider_type, update.into())
        .await
}

#[tauri::command]
async fn create_audit_event(
    event: AuditEventRequest,
    client: State<'_, BackendClient>,
) -> Result<client::models::AuditEventPublic, AppError> {
    client.create_audit_event(event.into()).await
}

fn map_auth_error(code: AuthErrorCode) -> AppError {
    let code = match code {
        AuthErrorCode::CallbackPortInUse => "callback_port_in_use",
        AuthErrorCode::OAuthStateMismatch => "oauth_state_mismatch",
        AuthErrorCode::OAuthCancelled => "oauth_cancelled",
        AuthErrorCode::TokenExchangeFailed => "token_exchange_failed",
    };
    AppError::from_code(code)
}

/// Create the system tray with menu items
fn create_system_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    // Create menu items
    let show_item = MenuItem::with_id(app, "show", "Show", true, None::<&str>)?;
    let hide_item = MenuItem::with_id(app, "hide", "Hide", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;

    // Create the menu
    let menu = Menu::with_items(app, &[&show_item, &hide_item, &quit_item])?;

    // Create the tray icon using the 32x32 icon
    let _tray = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("Tauri FastAPI Template")
        .icon(app.default_window_icon().unwrap().clone())
        .build(app)?;

    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let instance_guard = match acquire_instance_guard() {
        Ok(guard) => guard,
        Err(_) => {
            show_duplicate_instance_error();
            return;
        }
    };
    let internal_token = Arc::new(InternalToken::generate());
    let backend_client = BackendClient::new(Arc::clone(&internal_token));
    let app_state = {
        #[cfg(debug_assertions)]
        {
            if std::env::var("SELF_LEARNING_E2E").as_deref() == Ok("1") {
                AppState::e2e_mock()
            } else {
                AppState::production_with_metadata_and_audit(
                    Arc::new(BackendMetadataStore::new(backend_client.clone())),
                    Arc::new(BackendAuditSink::new(backend_client.clone())),
                )
            }
        }
        #[cfg(not(debug_assertions))]
        {
            AppState::production_with_metadata_and_audit(
                Arc::new(BackendMetadataStore::new(backend_client.clone())),
                Arc::new(BackendAuditSink::new(backend_client.clone())),
            )
        }
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .manage(SidecarState {
            child: Mutex::new(None),
            pid: Mutex::new(None),
            internal_token: Arc::clone(&internal_token),
            status: Mutex::new(SidecarStatusPayload::starting()),
            stopping: AtomicBool::new(false),
            terminated: (Mutex::new(false), Condvar::new()),
            _instance_guard: instance_guard,
        })
        .manage(backend_client)
        .manage(app_state)
        .manage(SocketServerState::default())
        .manage(GatewayHttpState::default())
        .setup(|app| {
            let app_state = (*app.state::<AppState>()).clone();
            app.state::<GatewayHttpState>()
                .start(app_state)
                .map_err(startup_backend_error)?;
            // Start backend on app setup
            if let Err(e) = start_backend(app.handle()) {
                return Err(startup_backend_error(e).into());
            }

            let state = app.state::<AppState>();
            state.bind_status_sink(Arc::new(TauriStatusSink(app.handle().clone())));
            state.restore();

            // Create system tray
            if let Err(e) = create_system_tray(app.handle()) {
                log::error!("Failed to create system tray: {}", e);
            }

            start_socket_server(app.handle().clone());

            Ok(())
        })
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            "hide" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }
            "quit" => {
                stop_gateway(app.app_handle());
                stop_backend(app.app_handle());
                stop_socket_server(app.app_handle());
                app.exit(0);
            }
            _ => {}
        })
        .on_window_event(|app, event| {
            // Handle window close event
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                log::info!("Window close requested, stopping sidecar...");
                stop_gateway(app.app_handle());
                stop_backend(app.app_handle());
                stop_socket_server(app.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_data_dir,
            is_dev_mode,
            get_sidecar_status,
            toggle_window_maximize,
            start_chatgpt_oauth,
            get_auth_status,
            retry_provider,
            set_default_provider,
            logout,
            start_codex_prompt,
            cancel_codex_prompt,
            get_provider_account,
            update_provider_account,
            create_audit_event
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn bound_message_requires_exact_utf8_json_contract() {
        let parsed =
            parse_bound_message(br#"{"event":"bound","host":"127.0.0.1","port":49152}"#).unwrap();
        assert_eq!(parsed.api_base_url(), "http://127.0.0.1:49152");

        for invalid in [
            br#"{"event":"ready","host":"127.0.0.1","port":49152}"#.as_slice(),
            br#"{"event":"bound","host":"0.0.0.0","port":49152}"#.as_slice(),
            br#"{"event":"bound","host":"127.0.0.1","port":0}"#.as_slice(),
            br#"{"event":"bound","host":"127.0.0.1","port":49152,"extra":true}"#.as_slice(),
            b"not-json".as_slice(),
            &[0xff, 0xfe],
        ] {
            assert_eq!(
                parse_bound_message(invalid).unwrap_err().code,
                "sidecar_protocol_error"
            );
        }
    }

    #[test]
    fn duplicate_bound_message_fails_before_ready() {
        let (sender, receiver) = mpsc::channel();
        let bound = br#"{"event":"bound","host":"127.0.0.1","port":49152}"#.to_vec();
        sender
            .send(SidecarProcessEvent::Stdout(bound.clone()))
            .unwrap();
        sender.send(SidecarProcessEvent::Stdout(bound)).unwrap();

        let error = await_sidecar_ready(
            &receiver,
            Instant::now() + Duration::from_secs(1),
            Duration::from_millis(1),
            |_| HealthProbe::Ready,
        )
        .unwrap_err();
        assert_eq!(error.code, "sidecar_protocol_error");
    }

    #[test]
    fn early_exit_fails_immediately() {
        let (sender, receiver) = mpsc::channel();
        sender.send(SidecarProcessEvent::Terminated).unwrap();
        let error = await_sidecar_ready(
            &receiver,
            Instant::now() + Duration::from_secs(1),
            Duration::from_millis(1),
            |_| HealthProbe::Ready,
        )
        .unwrap_err();
        assert_eq!(error.code, "sidecar_exited");
    }

    #[test]
    fn non_200_health_response_fails_without_retrying() {
        let (sender, receiver) = mpsc::channel();
        sender
            .send(SidecarProcessEvent::Stdout(
                br#"{"event":"bound","host":"127.0.0.1","port":49152}"#.to_vec(),
            ))
            .unwrap();
        let error = await_sidecar_ready(
            &receiver,
            Instant::now() + Duration::from_secs(1),
            Duration::from_millis(1),
            |_| HealthProbe::Rejected,
        )
        .unwrap_err();
        assert_eq!(error.code, "sidecar_health_failed");
    }

    #[test]
    fn health_probe_sends_bearer_and_internal_token_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = InternalToken::generate();
        let expected_token = token.as_str().to_owned();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let size = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..size]);
            assert!(request.starts_with("GET /api/v1/health HTTP/1.1"));
            assert!(request
                .to_ascii_lowercase()
                .contains(&format!("x-internal-token: {}", expected_token).to_ascii_lowercase()));
            assert!(request.to_ascii_lowercase().contains(
                &format!("authorization: bearer {}", expected_token).to_ascii_lowercase()
            ));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        let announcement = BoundAnnouncement {
            event: "bound".into(),
            host: "127.0.0.1".into(),
            port,
        };

        assert!(matches!(
            probe_backend_health(&announcement, &token),
            HealthProbe::Ready
        ));
        server.join().unwrap();
    }
}
