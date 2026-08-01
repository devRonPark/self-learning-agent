use crate::auth::token_lifecycle::RefreshObserver;
use serde::{
    ser::{SerializeStruct, Serializer},
    Deserialize, Serialize,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

pub const CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";
pub const DEFAULT_MODEL: &str = "gpt-5.4";
const CODEX_INSTRUCTIONS: &str = "You are Codex.";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayRequest {
    pub request_id: String,
    pub prompt: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayCredential {
    pub access_token: String,
    pub account_id: String,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayAuthError {
    code: &'static str,
}

impl GatewayAuthError {
    pub fn new(code: &'static str) -> Self {
        Self { code }
    }

    fn code(&self) -> &'static str {
        self.code
    }
}

pub trait GatewayAuth: Send + Sync {
    fn refresh_if_needed(&self) -> Result<GatewayCredential, GatewayAuthError>;
    fn force_refresh(&self) -> Result<GatewayCredential, GatewayAuthError>;
    fn invalidate(&self) -> Result<(), GatewayAuthError>;

    fn refresh_if_needed_with_observer(
        &self,
        observer: &dyn RefreshObserver,
    ) -> Result<GatewayCredential, GatewayAuthError> {
        observer.started();
        let result = self.refresh_if_needed();
        match &result {
            Ok(_) => observer.succeeded(),
            Err(error) => observer.failed(error.code()),
        }
        observer.finished();
        result
    }

    fn force_refresh_with_observer(
        &self,
        observer: &dyn RefreshObserver,
    ) -> Result<GatewayCredential, GatewayAuthError> {
        observer.started();
        let result = self.force_refresh();
        match &result {
            Ok(_) => observer.succeeded(),
            Err(error) => observer.failed(error.code()),
        }
        observer.finished();
        result
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HttpRequest {
    pub url: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

pub struct HttpResponse {
    pub status: u16,
    pub stream: Box<dyn SseStream + Send>,
    pub abort: Arc<dyn StreamAbort>,
}

pub trait SseStream {
    fn next_line(&mut self) -> Result<Option<String>, TransportError>;
}

pub trait StreamAbort: Send + Sync {
    fn abort(&self);
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransportError {
    Timeout,
    Temporary,
    Cancelled,
}

pub trait HttpTransport: Send + Sync {
    fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError>;
}

pub struct UreqHttpTransport;

impl HttpTransport for UreqHttpTransport {
    fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(CONNECT_TIMEOUT)
            .timeout_read(STREAM_READ_TIMEOUT)
            .build();
        let mut call = agent.post(request.url);
        for (name, value) in &request.headers {
            call = call.set(name, value);
        }

        match call.send_string(&request.body.to_string()) {
            Ok(response) => Ok(line_response(response.status(), response.into_reader())),
            Err(ureq::Error::Status(status, response)) => {
                Ok(line_response(status, response.into_reader()))
            }
            Err(ureq::Error::Transport(error)) => {
                log::warn!(
                    "Codex transport error kind={} message={:?}",
                    error.kind(),
                    error.message()
                );
                Err(TransportError::Temporary)
            }
        }
    }
}

fn line_response(status: u16, reader: Box<dyn Read + Send + Sync + 'static>) -> HttpResponse {
    let abort = Arc::new(LineStreamAbort::default());
    HttpResponse {
        status,
        stream: Box::new(LineSseStream::new(reader, Arc::clone(&abort))),
        abort,
    }
}

#[derive(Default)]
struct LineStreamAbort {
    aborted: AtomicBool,
}

impl StreamAbort for LineStreamAbort {
    fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
    }
}

struct LineSseStream {
    reader: BufReader<Box<dyn Read + Send + Sync + 'static>>,
    abort: Arc<LineStreamAbort>,
}

impl LineSseStream {
    fn new(reader: Box<dyn Read + Send + Sync + 'static>, abort: Arc<LineStreamAbort>) -> Self {
        Self {
            reader: BufReader::new(reader),
            abort,
        }
    }
}

impl SseStream for LineSseStream {
    fn next_line(&mut self) -> Result<Option<String>, TransportError> {
        loop {
            if self.abort.aborted.load(Ordering::SeqCst) {
                return Err(TransportError::Cancelled);
            }

            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => return Ok(None),
                Ok(_) => return Ok(Some(line.trim_end_matches(['\r', '\n']).to_string())),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(_) => return Err(TransportError::Temporary),
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GatewayEnvelope {
    Started {
        request_id: String,
        generation: u64,
    },
    Delta {
        request_id: String,
        generation: u64,
        text: String,
    },
    Completed {
        request_id: String,
        generation: u64,
    },
    Cancelled {
        request_id: String,
        generation: u64,
    },
    Failed {
        request_id: String,
        generation: u64,
        code: String,
        message: String,
    },
}

impl Serialize for GatewayEnvelope {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let (request_id, generation, kind, extra_fields) = match self {
            Self::Started {
                request_id,
                generation,
            } => (request_id, generation, "started", 0),
            Self::Delta {
                request_id,
                generation,
                ..
            } => (request_id, generation, "delta", 1),
            Self::Completed {
                request_id,
                generation,
            } => (request_id, generation, "completed", 0),
            Self::Cancelled {
                request_id,
                generation,
            } => (request_id, generation, "cancelled", 0),
            Self::Failed {
                request_id,
                generation,
                ..
            } => (request_id, generation, "failed", 2),
        };
        let mut envelope = serializer.serialize_struct("GatewayEnvelope", 3 + extra_fields)?;
        envelope.serialize_field("request_id", request_id)?;
        envelope.serialize_field("generation", generation)?;
        envelope.serialize_field("kind", kind)?;
        match self {
            Self::Delta { text, .. } => envelope.serialize_field("text", text)?,
            Self::Failed { code, message, .. } => {
                envelope.serialize_field("code", code)?;
                envelope.serialize_field("message", message)?;
            }
            _ => {}
        }
        envelope.end()
    }
}

impl GatewayEnvelope {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            GatewayEnvelope::Completed { .. }
                | GatewayEnvelope::Cancelled { .. }
                | GatewayEnvelope::Failed { .. }
        )
    }
}

#[derive(Clone)]
pub struct GatewayCancel {
    cancelled: Arc<AtomicBool>,
    stream_abort: Arc<Mutex<Option<Arc<dyn StreamAbort>>>>,
}

impl GatewayCancel {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            stream_abort: Arc::new(Mutex::new(None)),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(abort) = self.stream_abort.lock().unwrap().as_ref() {
            abort.abort();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn attach_stream(&self, abort: Arc<dyn StreamAbort>) {
        *self.stream_abort.lock().unwrap() = Some(Arc::clone(&abort));
        if self.is_cancelled() {
            abort.abort();
        }
    }
}

pub struct GatewayRun {
    pub generation: u64,
    pub cancel: GatewayCancel,
    pub receiver: Receiver<GatewayEnvelope>,
}

#[derive(Clone)]
struct GatewayEmitter {
    sender: Sender<GatewayEnvelope>,
    state: Arc<Mutex<GatewayState>>,
}

impl GatewayEmitter {
    fn send(&self, envelope: GatewayEnvelope) {
        if envelope.is_terminal() {
            self.state.lock().unwrap().busy = false;
        }
        let _ = self.sender.send(envelope);
    }
}

#[derive(Clone)]
pub struct CodexGateway<A, H> {
    auth: Arc<A>,
    http: Arc<H>,
    state: Arc<Mutex<GatewayState>>,
}

#[derive(Default)]
struct GatewayState {
    busy: bool,
    generation: u64,
}

impl<A, H> CodexGateway<A, H> {
    pub fn new(auth: A, http: H) -> Self {
        Self {
            auth: Arc::new(auth),
            http: Arc::new(http),
            state: Arc::new(Mutex::new(GatewayState::default())),
        }
    }
}

impl<A, H> CodexGateway<A, H>
where
    A: GatewayAuth + 'static,
    H: HttpTransport + 'static,
{
    pub fn start(&self, request: GatewayRequest) -> GatewayRun {
        self.start_with_observer(request, Arc::new(NoopRefreshObserver))
    }

    pub fn start_with_observer(
        &self,
        request: GatewayRequest,
        refresh_observer: Arc<dyn RefreshObserver>,
    ) -> GatewayRun {
        let (sender, receiver) = mpsc::channel();
        let cancel = GatewayCancel::new();

        let generation = {
            let mut state = self.state.lock().unwrap();
            if state.busy {
                let _ = sender.send(failed(&request.request_id, state.generation, "busy"));
                return GatewayRun {
                    generation: state.generation,
                    cancel,
                    receiver,
                };
            }
            state.busy = true;
            state.generation += 1;
            state.generation
        };

        let auth = Arc::clone(&self.auth);
        let http = Arc::clone(&self.http);
        let emitter = GatewayEmitter {
            sender,
            state: Arc::clone(&self.state),
        };
        let worker_cancel = cancel.clone();
        thread::spawn(move || {
            run_generation(
                auth.as_ref(),
                http.as_ref(),
                request,
                generation,
                worker_cancel,
                emitter,
                refresh_observer,
            );
        });

        GatewayRun {
            generation,
            cancel,
            receiver,
        }
    }
}

struct NoopRefreshObserver;

impl RefreshObserver for NoopRefreshObserver {
    fn started(&self) {}

    fn finished(&self) {}
}

fn run_generation<A, H>(
    auth: &A,
    http: &H,
    request: GatewayRequest,
    generation: u64,
    cancel: GatewayCancel,
    emitter: GatewayEmitter,
    refresh_observer: Arc<dyn RefreshObserver>,
) where
    A: GatewayAuth,
    H: HttpTransport,
{
    if cancel.is_cancelled() {
        emitter.send(cancelled(&request.request_id, generation));
        return;
    }

    let first_credential = match auth.refresh_if_needed_with_observer(refresh_observer.as_ref()) {
        Ok(credential) => credential,
        Err(error) => {
            emitter.send(failed(&request.request_id, generation, error.code()));
            return;
        }
    };
    let http_request = build_http_request(&request, &first_credential);

    match http.post(http_request.clone()) {
        Ok(response) if response.status == 401 => {
            let refreshed = match auth.force_refresh_with_observer(refresh_observer.as_ref()) {
                Ok(credential) => credential,
                Err(error) => {
                    emitter.send(failed(&request.request_id, generation, error.code()));
                    return;
                }
            };
            let retry = build_http_request(&request, &refreshed);
            match http.post(retry) {
                Ok(response) if response.status == 401 => {
                    let code = match auth.invalidate() {
                        Ok(()) => "reauth_required",
                        Err(_) => "credential_delete_failed",
                    };
                    emitter.send(failed(&request.request_id, generation, code));
                }
                result => handle_http_result(result, request, generation, cancel, emitter),
            }
        }
        result => handle_http_result(result, request, generation, cancel, emitter),
    }
}

fn build_http_request(request: &GatewayRequest, credential: &GatewayCredential) -> HttpRequest {
    HttpRequest {
        url: CODEX_RESPONSES_URL,
        headers: vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", credential.access_token),
            ),
            (
                "ChatGPT-Account-Id".to_string(),
                credential.account_id.clone(),
            ),
            ("Accept".to_string(), "text/event-stream".to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "OpenAI-Beta".to_string(),
                "responses=experimental".to_string(),
            ),
            ("Originator".to_string(), "codex_cli_rs".to_string()),
            ("Session-Id".to_string(), request.request_id.clone()),
        ],
        body: json!({
            "model": request.model.as_deref().unwrap_or(DEFAULT_MODEL),
            "instructions": CODEX_INSTRUCTIONS,
            "input": [{
                "role": "user",
                "content": [{
                    "type": "input_text",
                    "text": &request.prompt
                }]
            }],
            "stream": true,
            "store": false
        }),
    }
}

fn handle_http_result(
    result: Result<HttpResponse, TransportError>,
    request: GatewayRequest,
    generation: u64,
    cancel: GatewayCancel,
    emitter: GatewayEmitter,
) {
    match result {
        Err(TransportError::Timeout | TransportError::Temporary) => {
            log::warn!("Codex request transport failed before response");
            emitter.send(failed_with_message(
                &request.request_id,
                generation,
                "temporarily_unavailable",
                "Could not reach ChatGPT before streaming started. Check the network connection and retry.",
            ));
        }
        Err(TransportError::Cancelled) => {
            emitter.send(cancelled(&request.request_id, generation));
        }
        Ok(response) if response.status == 429 || response.status >= 500 => {
            log::warn!("Codex request returned HTTP {}", response.status);
            let message = if response.status == 429 {
                "ChatGPT rate limit reached (HTTP 429). Please retry later."
            } else {
                "ChatGPT server error. Please retry later."
            };
            emitter.send(failed_with_message(
                &request.request_id,
                generation,
                "temporarily_unavailable",
                message,
            ));
        }
        Ok(response) if (400..500).contains(&response.status) => {
            log::warn!("Codex request returned HTTP {}", response.status);
            emitter.send(failed_with_message(
                &request.request_id,
                generation,
                "provider_request_failed",
                "ChatGPT rejected the request. Check the selected model and account access.",
            ));
        }
        Ok(response) => stream_response(response, request, generation, cancel, emitter),
    }
}

fn stream_response(
    mut response: HttpResponse,
    request: GatewayRequest,
    generation: u64,
    cancel: GatewayCancel,
    emitter: GatewayEmitter,
) {
    cancel.attach_stream(Arc::clone(&response.abort));
    if cancel.is_cancelled() {
        emitter.send(cancelled(&request.request_id, generation));
        return;
    }
    emitter.send(GatewayEnvelope::Started {
        request_id: request.request_id.clone(),
        generation,
    });

    let mut frame = SseFrame::default();
    loop {
        if cancel.is_cancelled() {
            emitter.send(cancelled(&request.request_id, generation));
            return;
        }

        let line = match response.stream.next_line() {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(TransportError::Timeout | TransportError::Temporary) => {
                log::warn!("Codex response stream interrupted");
                emitter.send(failed_with_message(
                    &request.request_id,
                    generation,
                    "temporarily_unavailable",
                    "ChatGPT response streaming was interrupted. Please retry.",
                ));
                return;
            }
            Err(TransportError::Cancelled) => {
                emitter.send(cancelled(&request.request_id, generation));
                return;
            }
        };

        if cancel.is_cancelled() {
            emitter.send(cancelled(&request.request_id, generation));
            return;
        }

        if line.is_empty() {
            if !frame.is_empty()
                && handle_frame(&frame, &request.request_id, generation, &emitter).is_terminal()
            {
                return;
            }
            frame = SseFrame::default();
            continue;
        }

        if let Some(rest) = line.strip_prefix("event:") {
            frame.event = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("data:") {
            frame.data.push(rest.trim_start().to_string());
        }
    }

    if !frame.is_empty()
        && handle_frame(&frame, &request.request_id, generation, &emitter).is_terminal()
    {
        return;
    }
    emitter.send(failed(&request.request_id, generation, "stream_incomplete"));
}

#[derive(Default)]
struct SseFrame {
    event: Option<String>,
    data: Vec<String>,
}

impl SseFrame {
    fn is_empty(&self) -> bool {
        self.event.is_none() && self.data.is_empty()
    }
}

enum FrameOutcome {
    Continue,
    Terminal,
}

impl FrameOutcome {
    fn is_terminal(&self) -> bool {
        matches!(self, FrameOutcome::Terminal)
    }
}

fn handle_frame(
    frame: &SseFrame,
    request_id: &str,
    generation: u64,
    emitter: &GatewayEmitter,
) -> FrameOutcome {
    let data = frame.data.join("\n");
    if data == "[DONE]" {
        emitter.send(failed(request_id, generation, "stream_incomplete"));
        return FrameOutcome::Terminal;
    }
    if data.is_empty() {
        return FrameOutcome::Continue;
    }

    let parsed: Value = match serde_json::from_str(&data) {
        Ok(parsed) => parsed,
        Err(_) => {
            emitter.send(failed(request_id, generation, "malformed"));
            return FrameOutcome::Terminal;
        }
    };
    let event_type = frame
        .event
        .as_deref()
        .or_else(|| parsed.get("type").and_then(Value::as_str))
        .unwrap_or("");

    match event_type {
        "response.output_text.delta" => {
            let Some(delta) = parsed.get("delta").and_then(Value::as_str) else {
                emitter.send(failed(request_id, generation, "malformed"));
                return FrameOutcome::Terminal;
            };
            emitter.send(GatewayEnvelope::Delta {
                request_id: request_id.to_string(),
                generation,
                text: delta.to_string(),
            });
            FrameOutcome::Continue
        }
        "response.completed" => {
            emitter.send(GatewayEnvelope::Completed {
                request_id: request_id.to_string(),
                generation,
            });
            FrameOutcome::Terminal
        }
        "error" | "response.failed" => {
            emitter.send(failed(request_id, generation, error_code(&parsed)));
            FrameOutcome::Terminal
        }
        _ => FrameOutcome::Continue,
    }
}

fn error_code(value: &Value) -> &str {
    value
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .or_else(|| value.get("code").and_then(Value::as_str))
        .unwrap_or("provider_request_failed")
}

pub(crate) fn failed(request_id: &str, generation: u64, code: &str) -> GatewayEnvelope {
    failed_with_message(request_id, generation, code, error_message(code))
}

fn failed_with_message(
    request_id: &str,
    generation: u64,
    code: &str,
    message: &str,
) -> GatewayEnvelope {
    GatewayEnvelope::Failed {
        request_id: request_id.to_string(),
        generation,
        code: code.to_string(),
        message: message.to_string(),
    }
}

pub(crate) fn error_message(code: &str) -> &str {
    match code {
        "busy" => "Another prompt is already running.",
        "reauth_required" => "Sign in to ChatGPT again.",
        "credential_delete_failed" => "ChatGPT credentials could not be fully removed.",
        "temporarily_unavailable" => "ChatGPT is temporarily unavailable.",
        "provider_request_failed" => "ChatGPT rejected the request.",
        "stream_incomplete" => "The response stream ended before completion.",
        "malformed" => "The response stream was malformed.",
        _ => "The Codex request failed.",
    }
}

fn cancelled(request_id: &str, generation: u64) -> GatewayEnvelope {
    GatewayEnvelope::Cancelled {
        request_id: request_id.to_string(),
        generation,
    }
}
