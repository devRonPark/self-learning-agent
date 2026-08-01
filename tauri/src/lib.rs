pub mod app_state;
pub mod auth;
mod backend;
pub mod gateway;

#[cfg(test)]
mod app_state_tests;

mod config;
mod socket_server;

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{ipc::Channel, AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

#[cfg(not(debug_assertions))]
use std::collections::HashMap;
#[cfg(not(debug_assertions))]
use tauri_plugin_shell::ShellExt;

#[cfg(not(debug_assertions))]
use socket_server::remove_socket_path;

#[cfg(not(debug_assertions))]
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
    #[allow(dead_code)] // Only used in non-debug builds
    child: Mutex<Option<tauri_plugin_shell::process::CommandChild>>,
    #[allow(dead_code)]
    internal_token: Arc<InternalToken>,
}

unsafe impl Send for SidecarState {}
unsafe impl Sync for SidecarState {}

/// Wait for the backend to be ready by polling the health endpoint.
/// Returns Ok(()) when backend is ready, Err after timeout.
fn wait_for_backend() -> Result<(), String> {
    let backend_url = SETTINGS.backend_url();
    let health_endpoint = SETTINGS.health_endpoint();
    let timeout = SETTINGS.health_check_timeout();
    let interval = SETTINGS.health_check_interval();

    log::info!("Waiting for backend at {}...", backend_url);
    let start = Instant::now();

    while start.elapsed() < timeout {
        match ureq::get(&health_endpoint).call() {
            Ok(response) if response.status() == 200 => {
                log::info!("Backend is ready (took {:?})", start.elapsed());
                return Ok(());
            }
            Ok(response) => {
                log::debug!("Health check returned status {}", response.status());
            }
            Err(e) => {
                log::debug!("Health check failed: {}", e);
            }
        }
        thread::sleep(interval);
    }

    Err(format!(
        "Backend not ready after {:?}. Is it running? Try: make fastapi",
        timeout
    ))
}

#[cfg(any(test, not(debug_assertions)))]
fn run_production_backend_startup<C>(
    child: &mut Option<C>,
    wait_for_ready: impl FnOnce() -> Result<(), String>,
    terminate_child: impl FnOnce(C),
    cleanup_socket_path: impl FnOnce(),
) -> Result<(), String> {
    match wait_for_ready() {
        Ok(()) => Ok(()),
        Err(error) => {
            if let Some(child) = child.take() {
                terminate_child(child);
            }
            cleanup_socket_path();
            Err(error)
        }
    }
}

/// Start the FastAPI backend.
/// - In development: assumes backend is running separately (uvicorn --reload)
/// - In production: spawns the bundled sidecar binary
#[allow(unused_variables)]
fn start_backend(app: &tauri::AppHandle) -> Result<(), String> {
    if Settings::is_dev_mode() {
        log::info!(
            "Dev mode: expecting FastAPI backend at {}",
            SETTINGS.backend_url()
        );
        log::info!("Run: make fastapi");
        #[cfg(debug_assertions)]
        if Settings::is_e2e_mode() {
            log::info!("E2E mode: skipping external FastAPI readiness");
            return Ok(());
        }
    } else {
        #[cfg(not(debug_assertions))]
        {
            // Get app data directory
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("Failed to get app data dir: {}", e))?;

            // Ensure directory exists
            std::fs::create_dir_all(&data_dir)
                .map_err(|e| format!("Failed to create data dir: {}", e))?;

            log::info!("Starting FastAPI sidecar with DATA_DIR={:?}", data_dir);

            // Set environment variables for the sidecar
            let state = app.state::<SidecarState>();
            let mut env: HashMap<String, String> =
                sidecar_environment(&data_dir, &state.internal_token);
            app.state::<GatewayHttpState>().append_environment(&mut env);

            // Spawn the sidecar
            let (_rx, child) = app
                .shell()
                .sidecar("fastapi-server")
                .map_err(|e| format!("Failed to create sidecar command: {}", e))?
                .envs(env)
                .spawn()
                .map_err(|e| format!("Failed to spawn sidecar: {}", e))?;

            // Store the child handle for cleanup
            let state = app.state::<SidecarState>();
            *state.child.lock().unwrap() = Some(child);

            log::info!("FastAPI sidecar spawned");

            let state = app.state::<SidecarState>();
            let mut child = state.child.lock().unwrap();
            return run_production_backend_startup(
                &mut child,
                wait_for_backend,
                terminate_sidecar_child,
                remove_socket_path,
            );
        }
    }

    // Wait for backend to be ready (both dev and prod)
    wait_for_backend()
}

fn startup_backend_error(error: String) -> std::io::Error {
    log::error!("Failed to start backend: {}", error);
    std::io::Error::other("FastAPI sidecar failed readiness")
}

#[cfg(not(debug_assertions))]
fn terminate_sidecar_child(child: tauri_plugin_shell::process::CommandChild) {
    if let Err(error) = child.kill() {
        log::warn!("Failed to stop FastAPI sidecar: {}", error);
    } else {
        log::info!("FastAPI sidecar stopped");
    }
}

/// Stop the FastAPI sidecar gracefully.
#[allow(unused_variables)]
fn stop_backend(app: &tauri::AppHandle) {
    if Settings::is_dev_mode() {
        log::info!("Dev mode: no sidecar to stop");
        return;
    }

    #[cfg(not(debug_assertions))]
    {
        let state = app.state::<SidecarState>();
        let mut child_guard = state.child.lock().unwrap();

        if let Some(child) = child_guard.take() {
            log::info!("Stopping FastAPI sidecar...");
            terminate_sidecar_child(child);
        }
    }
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
    let internal_token = Arc::new(InternalToken::generate());
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .manage(SidecarState {
            child: Mutex::new(None),
            internal_token: Arc::clone(&internal_token),
        })
        .manage(BackendClient::new(Arc::clone(&internal_token)))
        .manage({
            #[cfg(debug_assertions)]
            {
                if std::env::var("SELF_LEARNING_E2E").as_deref() == Ok("1") {
                    AppState::e2e_mock()
                } else {
                    {
                        let client = BackendClient::new(Arc::clone(&internal_token));
                        AppState::production_with_metadata_and_audit(
                            Arc::new(BackendMetadataStore::new(client.clone())),
                            Arc::new(BackendAuditSink::new(client)),
                        )
                    }
                }
            }
            #[cfg(not(debug_assertions))]
            {
                let client = BackendClient::new(Arc::clone(&internal_token));
                AppState::production_with_metadata_and_audit(
                    Arc::new(BackendMetadataStore::new(client.clone())),
                    Arc::new(BackendAuditSink::new(client)),
                )
            }
        })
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
    use super::{run_production_backend_startup, startup_backend_error};
    use std::fs;
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct FakeSidecarChild {
        terminated: Arc<Mutex<bool>>,
    }

    #[test]
    fn startup_readiness_failure_returns_error_without_lifecycle_event_and_cleans_up() {
        let terminated = Arc::new(Mutex::new(false));
        let child_terminated = Arc::clone(&terminated);
        let socket_path = std::env::temp_dir().join(format!(
            "self-learning-agent-startup-cleanup-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&socket_path, b"socket placeholder").unwrap();
        let cleanup_path = socket_path.clone();
        let mut child = Some(FakeSidecarChild { terminated });
        let lifecycle_events: Vec<&str> = Vec::new();

        let readiness_error = run_production_backend_startup(
            &mut child,
            || Err("health check failed".to_string()),
            move |child| *child.terminated.lock().unwrap() = true,
            move || fs::remove_file(cleanup_path).unwrap(),
        )
        .unwrap_err();
        let error = startup_backend_error(readiness_error);

        assert_eq!(error.to_string(), "FastAPI sidecar failed readiness");
        assert!(child.is_none());
        assert!(*child_terminated.lock().unwrap());
        assert!(!socket_path.exists());
        assert!(lifecycle_events.is_empty());
    }
}
