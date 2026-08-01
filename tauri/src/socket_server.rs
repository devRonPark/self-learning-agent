use tauri::AppHandle;

#[cfg(unix)]
use crate::app_state::AppError;
#[cfg(unix)]
use axum::{
    extract::State,
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
#[cfg(unix)]
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
};
#[cfg(unix)]
use tauri::{Emitter, Manager};
#[cfg(unix)]
use tokio::{net::UnixListener, sync::oneshot};

#[derive(Default)]
pub struct SocketServerState {
    #[cfg(unix)]
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
}

#[cfg(unix)]
#[derive(Debug, Deserialize, Serialize)]
struct WindowStateRequest {
    action: String,
}

#[cfg(unix)]
#[derive(Debug, Serialize)]
struct SocketResponse {
    success: bool,
    message: String,
}

#[cfg(unix)]
#[derive(Clone)]
struct WindowAppState {
    app_handle: Arc<Mutex<Option<AppHandle>>>,
}

#[cfg(unix)]
async fn health() -> &'static str {
    "OK"
}

#[cfg(unix)]
async fn toggle_window_state(
    State(state): State<WindowAppState>,
    Json(req): Json<WindowStateRequest>,
) -> Result<Json<SocketResponse>, StatusCode> {
    let handle_guard = state.app_handle.lock().unwrap();
    let app_handle = handle_guard
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let window = app_handle
        .get_webview_window("main")
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;

    let message = match req.action.as_str() {
        "toggle" => {
            if window.is_maximized().unwrap_or(false) {
                window
                    .unmaximize()
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                "Window restored"
            } else {
                window
                    .maximize()
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                "Window maximized"
            }
        }
        "maximize" => {
            window
                .maximize()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            "Window maximized"
        }
        "restore" | "unmaximize" => {
            window
                .unmaximize()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            "Window restored"
        }
        _ => return Err(StatusCode::BAD_REQUEST),
    };

    Ok(Json(SocketResponse {
        success: true,
        message: message.to_string(),
    }))
}

#[cfg(unix)]
fn create_router(state: WindowAppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/window", post(toggle_window_state))
        .with_state(state)
}

#[cfg(unix)]
pub fn get_socket_path() -> PathBuf {
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR")
        .or_else(|_| std::env::var("TMP"))
        .or_else(|_| std::env::var("TEMP"))
        .unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(runtime_dir).join("tauri-fastapi.sock")
}

#[cfg(unix)]
pub fn start_socket_server(app_handle: AppHandle) {
    let (shutdown, shutdown_rx) = oneshot::channel();
    *app_handle
        .state::<SocketServerState>()
        .shutdown
        .lock()
        .unwrap() = Some(shutdown);

    thread::spawn(move || {
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(_) => {
                emit_socket_error(&app_handle);
                return;
            }
        };
        if runtime
            .block_on(run_socket_server(app_handle.clone(), shutdown_rx))
            .is_err()
        {
            emit_socket_error(&app_handle);
        }
    });
}

#[cfg(not(unix))]
pub fn start_socket_server(_app_handle: AppHandle) {
    log::debug!("Unix socket server is disabled on this platform");
}

#[cfg(unix)]
pub fn stop_socket_server(app_handle: &AppHandle) {
    if let Some(shutdown) = app_handle
        .state::<SocketServerState>()
        .shutdown
        .lock()
        .unwrap()
        .take()
    {
        let _ = shutdown.send(());
    }
    remove_socket_path();
}

#[cfg(not(unix))]
pub fn stop_socket_server(_app_handle: &AppHandle) {}

#[cfg(unix)]
pub fn remove_socket_path() {
    let _ = fs::remove_file(get_socket_path());
}

#[cfg(all(not(unix), not(debug_assertions)))]
pub fn remove_socket_path() {}

#[cfg(unix)]
async fn run_socket_server(
    app_handle: AppHandle,
    shutdown: oneshot::Receiver<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let socket_path = get_socket_path();
    if socket_path.exists() {
        fs::remove_file(&socket_path)?;
    }
    let listener = UnixListener::bind(&socket_path)?;
    let _cleanup = SocketPathCleanup::new(socket_path);
    let app = create_router(WindowAppState {
        app_handle: Arc::new(Mutex::new(Some(app_handle))),
    });

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown.await;
        })
        .await?;
    Ok(())
}

#[cfg(unix)]
fn emit_socket_error(app_handle: &AppHandle) {
    let _ = app_handle.emit("sidecar-error", AppError::from_code("socket_server_failed"));
}

#[cfg(unix)]
struct SocketPathCleanup {
    path: PathBuf,
}

#[cfg(unix)]
impl SocketPathCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

#[cfg(unix)]
impl Drop for SocketPathCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::SocketPathCleanup;
    use std::fs;

    #[test]
    fn socket_path_cleanup_removes_the_runtime_file_on_drop() {
        let path = std::env::temp_dir().join(format!(
            "self-learning-agent-socket-cleanup-{}",
            std::process::id()
        ));
        fs::write(&path, b"socket placeholder").unwrap();

        {
            let _cleanup = SocketPathCleanup::new(path.clone());
        }

        assert!(!path.exists());
    }
}
