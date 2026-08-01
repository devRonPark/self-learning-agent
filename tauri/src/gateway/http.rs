use super::GatewayEnvelope;
use crate::app_state::{AppError, AppState, PromptSink};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{sse::Event, sse::KeepAlive, sse::Sse, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    convert::Infallible,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};
use tokio::sync::{mpsc as tokio_mpsc, oneshot};
use tokio_stream::{wrappers::ReceiverStream, StreamExt};
use uuid::Uuid;

const DEFAULT_MODEL: &str = "gpt-5.4";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct HttpState {
    app: AppState,
    token: Arc<GatewayToken>,
    requests: Arc<Mutex<RequestRegistry>>,
}

#[derive(Default)]
struct RequestRegistry {
    active: Option<String>,
    completed: HashSet<String>,
}

#[derive(Clone)]
struct GatewayToken(String);

impl GatewayToken {
    fn generate() -> Self {
        let mut bytes = [0u8; 48];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
        Self(base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            bytes,
        ))
    }

    fn matches(&self, candidate: &str) -> bool {
        constant_time_equal(self.0.as_bytes(), candidate.as_bytes())
    }
}

impl std::fmt::Debug for GatewayToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("GatewayToken([redacted])")
    }
}

impl Drop for GatewayToken {
    fn drop(&mut self) {
        self.0.clear();
    }
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        difference |= usize::from(
            left.get(index).copied().unwrap_or_default()
                ^ right.get(index).copied().unwrap_or_default(),
        );
    }
    difference == 0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponsesRequest {
    request_id: String,
    input: String,
    model: Option<String>,
    stream: bool,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: ErrorData,
}

#[derive(Debug, Serialize)]
struct ErrorData {
    code: String,
    message: String,
    request_id: Option<String>,
}

#[derive(Clone)]
struct HttpPromptSink(tokio_mpsc::Sender<GatewayEnvelope>);

impl PromptSink for HttpPromptSink {
    fn send(&self, envelope: GatewayEnvelope) {
        let _ = self.0.try_send(envelope);
    }
}

struct RequestGuard {
    app: AppState,
    requests: Arc<Mutex<RequestRegistry>>,
    request_id: String,
    finished: AtomicBool,
}

impl RequestGuard {
    fn finish(&self) {
        if !self.finished.swap(true, Ordering::SeqCst) {
            complete_request(&self.requests, &self.request_id);
        }
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if !self.finished.swap(true, Ordering::SeqCst) {
            let _ = self.app.cancel_prompt(&self.request_id);
            complete_request(&self.requests, &self.request_id);
        }
    }
}

pub struct GatewayHttpHandle {
    endpoint: String,
    token: Arc<GatewayToken>,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl GatewayHttpHandle {
    pub fn start(app: AppState) -> Result<Self, String> {
        let token = Arc::new(GatewayToken::generate());
        let state = HttpState {
            app,
            token: Arc::clone(&token),
            requests: Arc::new(Mutex::new(RequestRegistry::default())),
        };
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let thread = thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(_) => {
                    let _ = ready_tx.send(Err("Gateway runtime could not start".to_string()));
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
                    Ok(listener) => listener,
                    Err(_) => {
                        let _ = ready_tx.send(Err("Gateway listener could not bind".to_string()));
                        return;
                    }
                };
                let address = match listener.local_addr() {
                    Ok(address) => address,
                    Err(_) => {
                        let _ =
                            ready_tx.send(Err("Gateway listener address unavailable".to_string()));
                        return;
                    }
                };
                let router = Router::new()
                    .route("/health", get(health))
                    .route("/v1/responses", post(responses))
                    .route("/v1/responses/{request_id}/cancel", post(cancel))
                    .with_state(state);
                let _ = ready_tx.send(Ok(address));
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = shutdown_rx.await;
                    })
                    .await;
            });
        });
        let address = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "Gateway startup timed out".to_string())??;
        Ok(Self {
            endpoint: format!("http://{address}"),
            token,
            shutdown: Some(shutdown_tx),
            thread: Some(thread),
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn token(&self) -> &str {
        &self.token.0
    }

    pub fn stop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let (joined_tx, joined_rx) = mpsc::sync_channel(1);
            thread::spawn(move || {
                let _ = thread.join();
                let _ = joined_tx.send(());
            });
            if joined_rx.recv_timeout(SHUTDOWN_TIMEOUT).is_err() {
                log::warn!("Local model Gateway shutdown exceeded its deadline");
            }
        }
    }
}

impl Drop for GatewayHttpHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct GatewayHttpState {
    handle: Mutex<Option<GatewayHttpHandle>>,
}

impl Default for GatewayHttpState {
    fn default() -> Self {
        Self {
            handle: Mutex::new(None),
        }
    }
}

impl GatewayHttpState {
    pub fn start(&self, app: AppState) -> Result<(), String> {
        let mut guard = self.handle.lock().unwrap();
        if guard.is_some() {
            return Ok(());
        }
        *guard = Some(GatewayHttpHandle::start(app)?);
        Ok(())
    }

    pub fn endpoint(&self) -> Option<String> {
        self.handle
            .lock()
            .unwrap()
            .as_ref()
            .map(|handle| handle.endpoint().to_string())
    }

    pub fn token(&self) -> Option<String> {
        self.handle
            .lock()
            .unwrap()
            .as_ref()
            .map(|handle| handle.token().to_string())
    }

    pub fn append_environment(&self, env: &mut std::collections::HashMap<String, String>) {
        if let Some(endpoint) = self.endpoint() {
            env.insert("LOCAL_MODEL_GATEWAY_URL".to_string(), endpoint);
        }
        if let Some(token) = self.token() {
            env.insert("LOCAL_MODEL_GATEWAY_TOKEN".to_string(), token);
        }
    }

    pub fn stop(&self) {
        if let Some(mut handle) = self.handle.lock().unwrap().take() {
            handle.stop();
        }
    }
}

async fn health(State(state): State<HttpState>, headers: HeaderMap) -> Response {
    if !authorized(&headers, &state.token) {
        return error_response(StatusCode::UNAUTHORIZED, "unauthorized", None);
    }
    (StatusCode::OK, Json(serde_json::json!({ "status": "ok" }))).into_response()
}

async fn responses(
    State(state): State<HttpState>,
    headers: HeaderMap,
    body: Result<Json<ResponsesRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if !authorized(&headers, &state.token) {
        return error_response(StatusCode::UNAUTHORIZED, "unauthorized", None);
    }
    let Json(request) = match body {
        Ok(body) => body,
        Err(_) => return error_response(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", None),
    };
    let request_id = match Uuid::parse_str(&request.request_id) {
        Ok(value) => value.to_string(),
        Err(_) => {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_request_id",
                Some(request.request_id),
            )
        }
    };
    if !request.stream {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "stream_required",
            Some(request_id),
        );
    }
    if let Some(model) = request.model.as_deref() {
        if model != DEFAULT_MODEL {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "model_not_allowed",
                Some(request_id),
            );
        }
    }
    if !claim_request(&state.requests, &request_id) {
        return error_response(StatusCode::CONFLICT, "busy", Some(request_id));
    }

    let (sender, receiver) = tokio_mpsc::channel(32);
    let sink = Arc::new(HttpPromptSink(sender));
    if let Err(error) = state.app.start_prompt_with_request_id(
        request_id.clone(),
        request.input,
        request.model,
        sink,
    ) {
        complete_request(&state.requests, &request_id);
        return app_error_response(error, &request_id);
    }

    let guard = Arc::new(RequestGuard {
        app: state.app.clone(),
        requests: Arc::clone(&state.requests),
        request_id: request_id.clone(),
        finished: AtomicBool::new(false),
    });
    let mut receiver = ReceiverStream::new(receiver);
    let first = match tokio::time::timeout(Duration::from_secs(30), receiver.next()).await {
        Ok(Some(event)) => event,
        Ok(None) => {
            guard.finish();
            return error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                Some(request_id),
            );
        }
        Err(_) => {
            guard.finish();
            return error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                Some(request_id),
            );
        }
    };

    if let GatewayEnvelope::Failed { code, .. } = &first {
        guard.finish();
        return error_response(status_for_code(code), code, Some(request_id));
    }
    if let GatewayEnvelope::Cancelled { .. } = first {
        guard.finish();
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "cancelled",
            Some(request_id),
        );
    }

    let first_stream = tokio_stream::once(first);
    let stream = first_stream.chain(receiver).map(move |envelope| {
        let terminal = envelope.is_terminal();
        let event = envelope_to_sse(&envelope);
        if terminal {
            guard.finish();
        }
        Ok::<Event, Infallible>(event)
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn cancel(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
) -> Response {
    if !authorized(&headers, &state.token) {
        return error_response(StatusCode::UNAUTHORIZED, "unauthorized", Some(request_id));
    }
    let request_id = match Uuid::parse_str(&request_id) {
        Ok(value) => value.to_string(),
        Err(_) => return (StatusCode::NOT_FOUND, Json(serde_json::json!({}))).into_response(),
    };
    let active = state
        .requests
        .lock()
        .unwrap()
        .active
        .as_deref()
        .map(|value| value == request_id)
        .unwrap_or(false);
    if active {
        match state.app.cancel_prompt(&request_id) {
            Ok(()) => {
                return (
                    StatusCode::ACCEPTED,
                    Json(serde_json::json!({ "status": "cancelling", "request_id": request_id })),
                )
                    .into_response()
            }
            Err(error) => return app_error_response(error, &request_id),
        }
    }
    if state
        .requests
        .lock()
        .unwrap()
        .completed
        .contains(&request_id)
    {
        return (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "completed", "request_id": request_id })),
        )
            .into_response();
    }
    (StatusCode::NOT_FOUND, Json(serde_json::json!({}))).into_response()
}

fn authorized(headers: &HeaderMap, token: &GatewayToken) -> bool {
    let Some(value) = headers.get(axum::http::header::AUTHORIZATION) else {
        return false;
    };
    let Ok(value) = value.to_str() else {
        return false;
    };
    let Some(candidate) = value.strip_prefix("Bearer ") else {
        return false;
    };
    token.matches(candidate)
}

fn claim_request(requests: &Arc<Mutex<RequestRegistry>>, request_id: &str) -> bool {
    let mut guard = requests.lock().unwrap();
    if guard.active.is_some() || guard.completed.contains(request_id) {
        return false;
    }
    guard.active = Some(request_id.to_string());
    true
}

fn complete_request(requests: &Arc<Mutex<RequestRegistry>>, request_id: &str) {
    let mut guard = requests.lock().unwrap();
    if guard.active.as_deref() == Some(request_id) {
        guard.active = None;
    }
    guard.completed.insert(request_id.to_string());
}

fn envelope_to_sse(envelope: &GatewayEnvelope) -> Event {
    match envelope {
        GatewayEnvelope::Started { request_id, .. } => Event::default()
            .event("response.created")
            .data(serde_json::json!({ "type": "response.created", "request_id": request_id }).to_string()),
        GatewayEnvelope::Delta { request_id, text, .. } => Event::default()
            .event("response.output_text.delta")
            .data(serde_json::json!({ "type": "response.output_text.delta", "request_id": request_id, "delta": text }).to_string()),
        GatewayEnvelope::Completed { request_id, .. } => Event::default()
            .event("response.completed")
            .data(serde_json::json!({ "type": "response.completed", "request_id": request_id }).to_string()),
        GatewayEnvelope::Cancelled { request_id, .. } => Event::default()
            .event("error")
            .data(serde_json::json!({ "code": "cancelled", "message": "The response was cancelled.", "request_id": request_id }).to_string()),
        GatewayEnvelope::Failed { request_id, code, .. } => Event::default()
            .event("error")
            .data(serde_json::json!({ "code": code, "message": safe_message(code), "request_id": request_id }).to_string()),
    }
}

fn safe_message(code: &str) -> &'static str {
    match code {
        "busy" => "Another response is already running.",
        "reauth_required" => "ChatGPT authentication is required.",
        "provider_disconnected" => "The selected provider is not connected.",
        "temporarily_unavailable" => "The selected provider is temporarily unavailable.",
        "cancelled" => "The response was cancelled.",
        "invalid_request" | "invalid_request_id" | "stream_required" | "model_not_allowed" => {
            "The response request is invalid."
        }
        _ => "The response failed.",
    }
}

fn status_for_code(code: &str) -> StatusCode {
    match code {
        "busy" => StatusCode::CONFLICT,
        "reauth_required" | "provider_disconnected" | "temporarily_unavailable" => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn error_response(status: StatusCode, code: &str, request_id: Option<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: ErrorData {
                code: code.to_string(),
                message: safe_message(code).to_string(),
                request_id,
            },
        }),
    )
        .into_response()
}

fn app_error_response(error: AppError, request_id: &str) -> Response {
    error_response(
        status_for_code(&error.code),
        &error.code,
        Some(request_id.to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::{constant_time_equal, safe_message, GatewayHttpState, GatewayToken};
    use crate::app_state::{AppState, AuthRuntime, PromptBackend, RestoreResult};
    use crate::auth::oauth::TokenResponse;
    use crate::gateway::{GatewayCancel, GatewayEnvelope, GatewayRequest, GatewayRun};
    use std::{
        io::Read,
        net::{SocketAddr, TcpListener},
        sync::mpsc,
        thread,
        time::Duration,
    };

    struct TestAuth;

    impl AuthRuntime for TestAuth {
        fn restore(&self) -> Result<RestoreResult, crate::app_state::AppError> {
            Ok(RestoreResult::Disconnected)
        }

        fn store_oauth(
            &self,
            _tokens: TokenResponse,
        ) -> Result<crate::app_state::ConnectedAuth, crate::app_state::AppError> {
            Err(crate::app_state::AppError::from_code("reauth_required"))
        }

        fn logout(&self) -> Result<(), crate::app_state::AppError> {
            Ok(())
        }
    }

    struct SlowBackend;

    impl PromptBackend for SlowBackend {
        fn start(&self, request: GatewayRequest) -> GatewayRun {
            let (sender, receiver) = mpsc::channel();
            let cancel = GatewayCancel::new();
            let worker_cancel = cancel.clone();
            thread::spawn(move || {
                let _ = sender.send(GatewayEnvelope::Started {
                    request_id: request.request_id,
                    generation: 1,
                });
                while !worker_cancel.is_cancelled() {
                    thread::sleep(Duration::from_millis(10));
                }
            });
            GatewayRun {
                generation: 1,
                cancel,
                receiver,
            }
        }
    }

    #[test]
    fn token_comparison_is_length_safe_and_debug_redacted() {
        let token = GatewayToken::generate();
        assert!(token.matches(&token.0));
        assert!(!token.matches("wrong"));
        assert!(!format!("{token:?}").contains(&token.0));
        assert!(constant_time_equal(b"same", b"same"));
        assert!(!constant_time_equal(b"same", b"different"));
    }

    #[test]
    fn provider_errors_have_safe_messages() {
        assert!(!safe_message("provider_secret").contains("provider_secret"));
        assert_eq!(
            safe_message("reauth_required"),
            "ChatGPT authentication is required."
        );
    }

    #[test]
    fn gateway_rejects_missing_token_streams_mock_response_and_releases_port() {
        let state = GatewayHttpState::default();
        state.start(AppState::e2e_mock()).unwrap();
        let endpoint = state.endpoint().unwrap();
        let token = state.token().unwrap();

        let unauthorized = ureq::get(&format!("{endpoint}/health")).call();
        assert!(matches!(unauthorized, Err(ureq::Error::Status(401, _))));

        let health = ureq::get(&format!("{endpoint}/health"))
            .set("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        assert_eq!(health.status(), 200);

        let request_id = "00000000-0000-0000-0000-000000000001";
        let response = ureq::post(&format!("{endpoint}/v1/responses"))
            .set("Authorization", &format!("Bearer {token}"))
            .set("Content-Type", "application/json")
            .send_string(&format!(
                r#"{{"request_id":"{request_id}","input":"hello","stream":true}}"#
            ))
            .unwrap();
        let mut body = String::new();
        response.into_reader().read_to_string(&mut body).unwrap();
        assert!(body.contains("response.created"));
        assert!(body.contains("response.output_text.delta"));
        assert!(body.contains("response.completed"));

        let address: SocketAddr = endpoint.strip_prefix("http://").unwrap().parse().unwrap();
        state.stop();
        let rebound = TcpListener::bind(address).unwrap();
        drop(rebound);
        assert!(ureq::get(&format!("{endpoint}/health"))
            .timeout(Duration::from_millis(100))
            .call()
            .is_err());
    }

    #[test]
    fn active_cancel_returns_202_and_closes_the_stream() {
        let state = GatewayHttpState::default();
        state
            .start(AppState::with_dependencies(
                std::sync::Arc::new(TestAuth),
                std::sync::Arc::new(SlowBackend),
            ))
            .unwrap();
        let endpoint = state.endpoint().unwrap();
        let token = state.token().unwrap();
        let request_id = "00000000-0000-0000-0000-000000000002";
        let response = ureq::post(&format!("{endpoint}/v1/responses"))
            .set("Authorization", &format!("Bearer {token}"))
            .set("Content-Type", "application/json")
            .send_string(&format!(
                r#"{{"request_id":"{request_id}","input":"hello","stream":true}}"#
            ))
            .unwrap();
        assert_eq!(response.status(), 200);

        let cancelled = ureq::post(&format!("{endpoint}/v1/responses/{request_id}/cancel"))
            .set("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        assert_eq!(cancelled.status(), 202);

        let mut body = String::new();
        response.into_reader().read_to_string(&mut body).unwrap();
        assert!(body.contains("\"code\":\"cancelled\""));
        state.stop();
    }
}
