use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};

pub const CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";
pub const DEFAULT_MODEL: &str = "gpt-5.4";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayRequest {
    pub request_id: String,
    pub instructions: String,
    pub input_text: String,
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
}

pub trait SseStream {
    fn next_line(&mut self) -> Result<Option<String>, TransportError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransportError {
    Timeout,
    Temporary,
}

pub trait HttpTransport: Send + Sync {
    fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError>;
}

pub struct UreqHttpTransport;

impl HttpTransport for UreqHttpTransport {
    fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let mut call = ureq::post(request.url);
        for (name, value) in &request.headers {
            call = call.set(name, value);
        }

        match call.send_string(&request.body.to_string()) {
            Ok(response) => Ok(HttpResponse {
                status: response.status(),
                stream: Box::new(LineSseStream::new(response.into_reader())),
            }),
            Err(ureq::Error::Status(status, response)) => Ok(HttpResponse {
                status,
                stream: Box::new(LineSseStream::new(response.into_reader())),
            }),
            Err(ureq::Error::Transport(_)) => Err(TransportError::Temporary),
        }
    }
}

struct LineSseStream {
    reader: BufReader<Box<dyn Read + Send + Sync + 'static>>,
}

impl LineSseStream {
    fn new(reader: Box<dyn Read + Send + Sync + 'static>) -> Self {
        Self {
            reader: BufReader::new(reader),
        }
    }
}

impl SseStream for LineSseStream {
    fn next_line(&mut self) -> Result<Option<String>, TransportError> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Ok(None),
            Ok(_) => Ok(Some(line.trim_end_matches(['\r', '\n']).to_string())),
            Err(_) => Err(TransportError::Temporary),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum GatewayEnvelope {
    Started {
        request_id: String,
        generation: u64,
    },
    Delta {
        request_id: String,
        generation: u64,
        delta: String,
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
    },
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
}

impl GatewayCancel {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

pub struct GatewayRun {
    pub cancel: GatewayCancel,
    pub receiver: Receiver<GatewayEnvelope>,
}

#[derive(Clone)]
pub struct CodexGateway<A, H> {
    auth: Arc<A>,
    http: Arc<H>,
    busy: Arc<AtomicBool>,
}

impl<A, H> CodexGateway<A, H> {
    pub fn new(auth: A, http: H) -> Self {
        Self {
            auth: Arc::new(auth),
            http: Arc::new(http),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl<A, H> CodexGateway<A, H>
where
    A: GatewayAuth + 'static,
    H: HttpTransport + 'static,
{
    pub fn start(&self, request: GatewayRequest) -> GatewayRun {
        let (sender, receiver) = mpsc::channel();
        let cancel = GatewayCancel {
            cancelled: Arc::new(AtomicBool::new(false)),
        };

        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            let _ = sender.send(failed(&request.request_id, 0, "busy"));
            return GatewayRun { cancel, receiver };
        }

        let auth = Arc::clone(&self.auth);
        let http = Arc::clone(&self.http);
        let busy = Arc::clone(&self.busy);
        let worker_cancel = cancel.clone();
        thread::spawn(move || {
            run_generation(auth.as_ref(), http.as_ref(), request, worker_cancel, sender);
            busy.store(false, Ordering::SeqCst);
        });

        GatewayRun { cancel, receiver }
    }
}

fn run_generation<A, H>(
    auth: &A,
    http: &H,
    request: GatewayRequest,
    cancel: GatewayCancel,
    sender: Sender<GatewayEnvelope>,
) where
    A: GatewayAuth,
    H: HttpTransport,
{
    if cancel.is_cancelled() {
        let _ = sender.send(cancelled(&request.request_id, 0));
        return;
    }

    let first_credential = match auth.refresh_if_needed() {
        Ok(credential) => credential,
        Err(error) => {
            let _ = sender.send(failed(&request.request_id, 0, error.code()));
            return;
        }
    };
    let http_request = build_http_request(&request, &first_credential);

    match http.post(http_request.clone()) {
        Ok(response) if response.status == 401 => {
            let refreshed = match auth.force_refresh() {
                Ok(credential) => credential,
                Err(error) => {
                    let _ = sender.send(failed(
                        &request.request_id,
                        first_credential.generation,
                        error.code(),
                    ));
                    return;
                }
            };
            let retry = build_http_request(&request, &refreshed);
            match http.post(retry) {
                Ok(response) if response.status == 401 => {
                    let _ = auth.invalidate();
                    let _ = sender.send(failed(
                        &request.request_id,
                        refreshed.generation,
                        "reauth_required",
                    ));
                }
                result => handle_http_result(result, request, refreshed, cancel, sender),
            }
        }
        result => handle_http_result(result, request, first_credential, cancel, sender),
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
            "instructions": &request.instructions,
            "input": [{
                "role": "user",
                "content": [{
                    "type": "input_text",
                    "text": &request.input_text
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
    credential: GatewayCredential,
    cancel: GatewayCancel,
    sender: Sender<GatewayEnvelope>,
) {
    match result {
        Err(TransportError::Timeout | TransportError::Temporary) => {
            let _ = sender.send(failed(
                &request.request_id,
                credential.generation,
                "temporarily_unavailable",
            ));
        }
        Ok(response) if response.status == 429 || response.status >= 500 => {
            let _ = sender.send(failed(
                &request.request_id,
                credential.generation,
                "temporarily_unavailable",
            ));
        }
        Ok(response) if (400..500).contains(&response.status) => {
            let _ = sender.send(failed(
                &request.request_id,
                credential.generation,
                "provider_request_failed",
            ));
        }
        Ok(response) => stream_response(response, request, credential, cancel, sender),
    }
}

fn stream_response(
    mut response: HttpResponse,
    request: GatewayRequest,
    credential: GatewayCredential,
    cancel: GatewayCancel,
    sender: Sender<GatewayEnvelope>,
) {
    let _ = sender.send(GatewayEnvelope::Started {
        request_id: request.request_id.clone(),
        generation: credential.generation,
    });

    let mut frame = SseFrame::default();
    loop {
        if cancel.is_cancelled() {
            let _ = sender.send(cancelled(&request.request_id, credential.generation));
            return;
        }

        let line = match response.stream.next_line() {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(TransportError::Timeout | TransportError::Temporary) => {
                let _ = sender.send(failed(
                    &request.request_id,
                    credential.generation,
                    "temporarily_unavailable",
                ));
                return;
            }
        };

        if cancel.is_cancelled() {
            let _ = sender.send(cancelled(&request.request_id, credential.generation));
            return;
        }

        if line.is_empty() {
            if !frame.is_empty()
                && handle_frame(&frame, &request.request_id, credential.generation, &sender)
                    .is_terminal()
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
        && handle_frame(&frame, &request.request_id, credential.generation, &sender).is_terminal()
    {
        return;
    }
    let _ = sender.send(failed(
        &request.request_id,
        credential.generation,
        "stream_incomplete",
    ));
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
    sender: &Sender<GatewayEnvelope>,
) -> FrameOutcome {
    let data = frame.data.join("\n");
    if data == "[DONE]" {
        let _ = sender.send(failed(request_id, generation, "stream_incomplete"));
        return FrameOutcome::Terminal;
    }
    if data.is_empty() {
        return FrameOutcome::Continue;
    }

    let parsed: Value = match serde_json::from_str(&data) {
        Ok(parsed) => parsed,
        Err(_) => {
            let _ = sender.send(failed(request_id, generation, "malformed"));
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
                let _ = sender.send(failed(request_id, generation, "malformed"));
                return FrameOutcome::Terminal;
            };
            let _ = sender.send(GatewayEnvelope::Delta {
                request_id: request_id.to_string(),
                generation,
                delta: delta.to_string(),
            });
            FrameOutcome::Continue
        }
        "response.completed" => {
            let _ = sender.send(GatewayEnvelope::Completed {
                request_id: request_id.to_string(),
                generation,
            });
            FrameOutcome::Terminal
        }
        "error" | "response.failed" => {
            let _ = sender.send(failed(request_id, generation, error_code(&parsed)));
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

fn failed(request_id: &str, generation: u64, code: &str) -> GatewayEnvelope {
    GatewayEnvelope::Failed {
        request_id: request_id.to_string(),
        generation,
        code: code.to_string(),
    }
}

fn cancelled(request_id: &str, generation: u64) -> GatewayEnvelope {
    GatewayEnvelope::Cancelled {
        request_id: request_id.to_string(),
        generation,
    }
}
