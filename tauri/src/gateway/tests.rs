use super::*;
use crate::auth::token_lifecycle::RefreshObserver;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc::Receiver,
    Arc, Condvar, Mutex,
};
use std::time::Duration;

#[derive(Default)]
struct RecordingRefreshObserver {
    phases: Mutex<Vec<&'static str>>,
}

impl RefreshObserver for RecordingRefreshObserver {
    fn started(&self) {
        self.phases.lock().unwrap().push("started");
    }

    fn finished(&self) {
        self.phases.lock().unwrap().push("finished");
    }
}

#[derive(Clone)]
struct MockAuth {
    calls: Arc<Mutex<Vec<&'static str>>>,
    refresh_if_needed: Arc<Mutex<VecDeque<Result<GatewayCredential, GatewayAuthError>>>>,
    force_refresh: Arc<Mutex<VecDeque<Result<GatewayCredential, GatewayAuthError>>>>,
    invalidate_result: Arc<Mutex<Result<(), GatewayAuthError>>>,
    invalidations: Arc<AtomicUsize>,
}

impl MockAuth {
    fn new(
        refresh_if_needed: Vec<GatewayCredential>,
        force_refresh: Vec<GatewayCredential>,
    ) -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            refresh_if_needed: Arc::new(Mutex::new(
                refresh_if_needed.into_iter().map(Ok).collect(),
            )),
            force_refresh: Arc::new(Mutex::new(force_refresh.into_iter().map(Ok).collect())),
            invalidate_result: Arc::new(Mutex::new(Ok(()))),
            invalidations: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn with_refresh_error(error: GatewayAuthError) -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            refresh_if_needed: Arc::new(Mutex::new(VecDeque::from([Err(error)]))),
            force_refresh: Arc::new(Mutex::new(VecDeque::new())),
            invalidate_result: Arc::new(Mutex::new(Ok(()))),
            invalidations: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn with_invalidate_error(error: GatewayAuthError) -> Self {
        let auth = Self::new(
            vec![cred("expired", 1), cred("next", 3)],
            vec![cred("still-bad", 2)],
        );
        *auth.invalidate_result.lock().unwrap() = Err(error);
        auth
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

impl GatewayAuth for MockAuth {
    fn refresh_if_needed(&self) -> Result<GatewayCredential, GatewayAuthError> {
        self.calls.lock().unwrap().push("refresh_if_needed");
        self.refresh_if_needed
            .lock()
            .unwrap()
            .pop_front()
            .expect("mock refresh_if_needed response")
    }

    fn force_refresh(&self) -> Result<GatewayCredential, GatewayAuthError> {
        self.calls.lock().unwrap().push("force_refresh");
        self.force_refresh
            .lock()
            .unwrap()
            .pop_front()
            .expect("mock force_refresh response")
    }

    fn invalidate(&self) -> Result<(), GatewayAuthError> {
        self.calls.lock().unwrap().push("invalidate");
        self.invalidations.fetch_add(1, Ordering::SeqCst);
        self.invalidate_result.lock().unwrap().clone()
    }
}

#[derive(Clone)]
struct MockHttp {
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    responses: Arc<Mutex<VecDeque<Result<HttpResponse, TransportError>>>>,
}

impl MockHttp {
    fn new(responses: Vec<Result<HttpResponse, TransportError>>) -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            responses: Arc::new(Mutex::new(responses.into())),
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl HttpTransport for MockHttp {
    fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests.lock().unwrap().push(request);
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("mock http response")
    }
}

struct VecSse {
    lines: VecDeque<Result<String, TransportError>>,
}

struct NoopAbort;

impl StreamAbort for NoopAbort {
    fn abort(&self) {}
}

impl SseStream for VecSse {
    fn next_line(&mut self) -> Result<Option<String>, TransportError> {
        self.lines.pop_front().transpose()
    }
}

#[derive(Clone, Default)]
struct StreamGate {
    paused: Arc<(Mutex<bool>, Condvar)>,
    release: Arc<(Mutex<bool>, Condvar)>,
}

impl StreamGate {
    fn wait_until_paused(&self) {
        let (lock, cv) = &*self.paused;
        let mut paused = lock.lock().unwrap();
        while !*paused {
            paused = cv.wait(paused).unwrap();
        }
    }

    fn release(&self) {
        let (lock, cv) = &*self.release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
}

impl StreamAbort for StreamGate {
    fn abort(&self) {
        self.release();
    }
}

struct PausingSse {
    lines: VecDeque<Result<String, TransportError>>,
    yielded: usize,
    pause_before_line: usize,
    gate: StreamGate,
}

impl SseStream for PausingSse {
    fn next_line(&mut self) -> Result<Option<String>, TransportError> {
        if self.yielded == self.pause_before_line {
            let (paused_lock, paused_cv) = &*self.gate.paused;
            *paused_lock.lock().unwrap() = true;
            paused_cv.notify_all();

            let (release_lock, release_cv) = &*self.gate.release;
            let mut released = release_lock.lock().unwrap();
            while !*released {
                released = release_cv.wait(released).unwrap();
            }
        }
        self.yielded += 1;
        self.lines.pop_front().transpose()
    }
}

fn response(status: u16, lines: &[&str]) -> HttpResponse {
    HttpResponse {
        status,
        stream: Box::new(VecSse {
            lines: lines.iter().map(|line| Ok((*line).to_string())).collect(),
        }),
        abort: Arc::new(NoopAbort),
    }
}

fn pausing_response(
    status: u16,
    pause_before_line: usize,
    lines: &[&str],
) -> (HttpResponse, StreamGate) {
    let gate = StreamGate::default();
    (
        HttpResponse {
            status,
            stream: Box::new(PausingSse {
                lines: lines.iter().map(|line| Ok((*line).to_string())).collect(),
                yielded: 0,
                pause_before_line,
                gate: gate.clone(),
            }),
            abort: Arc::new(gate.clone()),
        },
        gate,
    )
}

fn cred(token: &str, generation: u64) -> GatewayCredential {
    GatewayCredential {
        access_token: token.to_string(),
        account_id: "acct_123".to_string(),
        generation,
    }
}

fn request() -> GatewayRequest {
    GatewayRequest {
        request_id: "req_abc".to_string(),
        prompt: "explain rust ownership".to_string(),
        model: None,
    }
}

fn collect(run: GatewayRun) -> Vec<GatewayEnvelope> {
    collect_receiver(&run.receiver)
}

fn collect_receiver(receiver: &Receiver<GatewayEnvelope>) -> Vec<GatewayEnvelope> {
    let mut got = Vec::new();
    loop {
        let envelope = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("gateway envelope");
        let terminal = envelope.is_terminal();
        got.push(envelope);
        if terminal {
            return got;
        }
    }
}

#[test]
fn sends_exact_codex_headers_and_minimal_body_without_credentials() {
    let auth = MockAuth::new(vec![cred("access-secret", 7)], vec![]);
    let http = MockHttp::new(vec![Ok(response(
        200,
        &[
            "event: response.completed",
            "data: {}",
            "",
            "data: [DONE]",
            "",
        ],
    ))]);
    let gateway = CodexGateway::new(auth.clone(), http.clone());

    let got = collect(gateway.start(request()));

    assert_eq!(
        got,
        vec![
            GatewayEnvelope::Started {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
            GatewayEnvelope::Completed {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
        ]
    );
    let sent = http.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, CODEX_RESPONSES_URL);
    assert_eq!(
        sent[0].headers,
        vec![
            (
                "Authorization".to_string(),
                "Bearer access-secret".to_string()
            ),
            ("ChatGPT-Account-Id".to_string(), "acct_123".to_string()),
            ("Accept".to_string(), "text/event-stream".to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "OpenAI-Beta".to_string(),
                "responses=experimental".to_string()
            ),
            ("Originator".to_string(), "codex_cli_rs".to_string()),
            ("Session-Id".to_string(), "req_abc".to_string()),
        ]
    );
    assert_eq!(
        sent[0].body,
        json!({
            "model": DEFAULT_MODEL,
            "instructions": "You are Codex.",
            "input": [{
                "role": "user",
                "content": [{
                    "type": "input_text",
                    "text": "explain rust ownership"
                }]
            }],
            "stream": true,
            "store": false
        })
    );
    assert!(!sent[0].body.to_string().contains("access-secret"));
    assert_eq!(auth.calls(), vec!["refresh_if_needed"]);
}

#[test]
fn reports_refresh_boundaries_to_the_app_state_observer() {
    let auth = MockAuth::new(vec![cred("access-secret", 7)], vec![]);
    let http = MockHttp::new(vec![Ok(response(200, &[]))]);
    let gateway = CodexGateway::new(auth, http);
    let observer = Arc::new(RecordingRefreshObserver::default());

    let _ = collect(gateway.start_with_observer(request(), observer.clone()));

    assert_eq!(*observer.phases.lock().unwrap(), ["started", "finished"]);
}

#[test]
fn uses_request_model_when_present() {
    let auth = MockAuth::new(vec![cred("token", 3)], vec![]);
    let http = MockHttp::new(vec![Ok(response(
        200,
        &["event: response.completed", "data: {}", ""],
    ))]);
    let gateway = CodexGateway::new(auth, http.clone());

    let _ = collect(gateway.start(GatewayRequest {
        model: Some("gpt-custom".to_string()),
        ..request()
    }));

    assert_eq!(http.requests()[0].body["model"], "gpt-custom");
}

#[test]
fn accepted_prompts_get_monotonic_generations_independent_of_credentials() {
    let auth = MockAuth::new(vec![cred("token", 77), cred("token", 77)], vec![]);
    let http = MockHttp::new(vec![
        Ok(response(
            200,
            &["event: response.completed", "data: {}", ""],
        )),
        Ok(response(
            200,
            &["event: response.completed", "data: {}", ""],
        )),
    ]);
    let gateway = CodexGateway::new(auth, http);

    let first = collect(gateway.start(request()));
    let second = collect(gateway.start(GatewayRequest {
        request_id: "req_second".to_string(),
        ..request()
    }));

    assert_eq!(
        first,
        vec![
            GatewayEnvelope::Started {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
            GatewayEnvelope::Completed {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
        ]
    );
    assert_eq!(
        second,
        vec![
            GatewayEnvelope::Started {
                request_id: "req_second".to_string(),
                generation: 2,
            },
            GatewayEnvelope::Completed {
                request_id: "req_second".to_string(),
                generation: 2,
            },
        ]
    );
}

#[test]
fn serializes_channel_envelopes_with_exact_contract_fields_and_order() {
    assert_eq!(
        serde_json::to_string(&GatewayEnvelope::Delta {
            request_id: "req_abc".to_string(),
            generation: 3,
            text: "hello".to_string(),
        })
        .unwrap(),
        r#"{"request_id":"req_abc","generation":3,"kind":"delta","text":"hello"}"#
    );
    assert_eq!(
        serde_json::to_string(&failed("req_abc", 3, "stream_incomplete")).unwrap(),
        r#"{"request_id":"req_abc","generation":3,"kind":"failed","code":"stream_incomplete","message":"The response stream ended before completion."}"#
    );
}

#[test]
fn retries_once_after_first_401_with_forced_refresh_then_preserves_request_body() {
    let auth = MockAuth::new(vec![cred("expired", 1)], vec![cred("fresh", 2)]);
    let http = MockHttp::new(vec![
        Ok(response(401, &[])),
        Ok(response(
            200,
            &["event: response.completed", "data: {}", ""],
        )),
    ]);
    let gateway = CodexGateway::new(auth.clone(), http.clone());

    let got = collect(gateway.start(request()));

    assert_eq!(
        got,
        vec![
            GatewayEnvelope::Started {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
            GatewayEnvelope::Completed {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
        ]
    );
    let sent = http.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body, sent[1].body);
    assert_eq!(
        sent[0]
            .headers
            .iter()
            .find(|(name, _)| name == "Authorization")
            .unwrap()
            .1,
        "Bearer expired"
    );
    assert_eq!(
        sent[1]
            .headers
            .iter()
            .find(|(name, _)| name == "Authorization")
            .unwrap()
            .1,
        "Bearer fresh"
    );
    assert_eq!(
        sent[1]
            .headers
            .iter()
            .find(|(name, _)| name == "Session-Id")
            .unwrap()
            .1,
        "req_abc"
    );
    assert_eq!(auth.calls(), vec!["refresh_if_needed", "force_refresh"]);
}

#[test]
fn second_401_invalidates_credentials_and_requires_reauth_without_more_retries() {
    let auth = MockAuth::new(vec![cred("expired", 1)], vec![cred("still-bad", 2)]);
    let http = MockHttp::new(vec![Ok(response(401, &[])), Ok(response(401, &[]))]);
    let gateway = CodexGateway::new(auth.clone(), http.clone());

    let got = collect(gateway.start(request()));

    assert_eq!(
        got,
        vec![GatewayEnvelope::Failed {
            request_id: "req_abc".to_string(),
            generation: 1,
            code: "reauth_required".to_string(),
            message: "Sign in to ChatGPT again.".to_string(),
        }]
    );
    assert_eq!(http.requests().len(), 2);
    assert_eq!(
        auth.calls(),
        vec!["refresh_if_needed", "force_refresh", "invalidate"]
    );
    assert_eq!(auth.invalidations.load(Ordering::SeqCst), 1);
}

#[test]
fn second_401_propagates_invalidate_failure_and_releases_generation_once() {
    let auth = MockAuth::with_invalidate_error(GatewayAuthError::new("credential_delete_failed"));
    let http = MockHttp::new(vec![
        Ok(response(401, &[])),
        Ok(response(401, &[])),
        Ok(response(
            200,
            &["event: response.completed", "data: {}", ""],
        )),
    ]);
    let gateway = CodexGateway::new(auth.clone(), http.clone());

    let run = gateway.start(request());
    let got = collect_receiver(&run.receiver);

    assert_eq!(
        got,
        vec![GatewayEnvelope::Failed {
            request_id: "req_abc".to_string(),
            generation: 1,
            code: "credential_delete_failed".to_string(),
            message: "ChatGPT credentials could not be fully removed.".to_string(),
        }]
    );
    assert_eq!(http.requests().len(), 2);
    assert_eq!(auth.invalidations.load(Ordering::SeqCst), 1);
    assert!(!serde_json::to_string(&got).unwrap().contains("expired"));
    assert!(!serde_json::to_string(&got).unwrap().contains("still-bad"));
    assert!(run
        .receiver
        .recv_timeout(Duration::from_millis(100))
        .is_err());

    let next = collect(gateway.start(GatewayRequest {
        request_id: "req_next".to_string(),
        ..request()
    }));
    assert_eq!(
        next,
        vec![
            GatewayEnvelope::Started {
                request_id: "req_next".to_string(),
                generation: 2,
            },
            GatewayEnvelope::Completed {
                request_id: "req_next".to_string(),
                generation: 2,
            },
        ]
    );
    assert_eq!(http.requests().len(), 3);
}

#[test]
fn maps_status_and_timeout_failures_without_provider_fallback_or_retry() {
    for (case, http_result, want_code) in [
        ("429", Ok(response(429, &[])), "temporarily_unavailable"),
        ("400", Ok(response(400, &[])), "provider_request_failed"),
        ("500", Ok(response(500, &[])), "temporarily_unavailable"),
        (
            "timeout",
            Err(TransportError::Timeout),
            "temporarily_unavailable",
        ),
    ] {
        let auth = MockAuth::new(vec![cred("token", 5)], vec![]);
        let http = MockHttp::new(vec![http_result]);
        let gateway = CodexGateway::new(auth, http.clone());

        let got = collect(gateway.start(request()));
        let want_message = match case {
            "429" => "ChatGPT rate limit reached (HTTP 429). Please retry later.",
            "500" => "ChatGPT server error. Please retry later.",
            "timeout" => {
                "Could not reach ChatGPT before streaming started. Check the network connection and retry."
            }
            _ => "ChatGPT rejected the request. Check the selected model and account access.",
        };

        assert_eq!(
            got,
            vec![GatewayEnvelope::Failed {
                request_id: "req_abc".to_string(),
                generation: 1,
                code: want_code.to_string(),
                message: want_message.to_string(),
            }],
            "{case}"
        );
        assert_eq!(http.requests().len(), 1, "{case}");
    }
}

#[test]
fn parses_sse_delta_completed_error_failed_malformed_and_incomplete() {
    let cases = [
        (
            "delta completed",
            vec![
                "event: response.output_text.delta",
                "data: {\"delta\":\"hi\"}",
                "",
                "event: response.completed",
                "data: {}",
                "",
                "data: [DONE]",
                "",
            ],
            vec![
                GatewayEnvelope::Started {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
                GatewayEnvelope::Delta {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    text: "hi".to_string(),
                },
                GatewayEnvelope::Completed {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
            ],
        ),
        (
            "json type delta",
            vec![
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}",
                "",
                "data: {\"type\":\"response.completed\"}",
                "",
            ],
            vec![
                GatewayEnvelope::Started {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
                GatewayEnvelope::Delta {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    text: "hello".to_string(),
                },
                GatewayEnvelope::Completed {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
            ],
        ),
        (
            "error",
            vec!["event: error", "data: {\"code\":\"bad_gateway\"}", ""],
            vec![
                GatewayEnvelope::Started {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
                GatewayEnvelope::Failed {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    code: "bad_gateway".to_string(),
                    message: "The Codex request failed.".to_string(),
                },
            ],
        ),
        (
            "response failed",
            vec![
                "data: {\"type\":\"response.failed\",\"error\":{\"code\":\"provider_down\"}}",
                "",
            ],
            vec![
                GatewayEnvelope::Started {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
                GatewayEnvelope::Failed {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    code: "provider_down".to_string(),
                    message: "The Codex request failed.".to_string(),
                },
            ],
        ),
        (
            "malformed",
            vec!["event: response.output_text.delta", "data: not-json", ""],
            vec![
                GatewayEnvelope::Started {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
                GatewayEnvelope::Failed {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    code: "malformed".to_string(),
                    message: "The response stream was malformed.".to_string(),
                },
            ],
        ),
        (
            "done before completed",
            vec!["data: [DONE]", ""],
            vec![
                GatewayEnvelope::Started {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
                GatewayEnvelope::Failed {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    code: "stream_incomplete".to_string(),
                    message: "The response stream ended before completion.".to_string(),
                },
            ],
        ),
        (
            "eof before completed",
            vec![
                "event: response.output_text.delta",
                "data: {\"delta\":\"hi\"}",
                "",
            ],
            vec![
                GatewayEnvelope::Started {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                },
                GatewayEnvelope::Delta {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    text: "hi".to_string(),
                },
                GatewayEnvelope::Failed {
                    request_id: "req_abc".to_string(),
                    generation: 1,
                    code: "stream_incomplete".to_string(),
                    message: "The response stream ended before completion.".to_string(),
                },
            ],
        ),
    ];

    for (case, lines, want) in cases {
        let auth = MockAuth::new(vec![cred("token", 4)], vec![]);
        let http = MockHttp::new(vec![Ok(response(200, &lines))]);
        let gateway = CodexGateway::new(auth, http);

        assert_eq!(collect(gateway.start(request())), want, "{case}");
    }
}

#[test]
fn second_prompt_gets_busy_while_first_generation_is_preserved() {
    let auth = MockAuth::new(vec![cred("token", 9)], vec![]);
    let http = BlockingHttp::new(response(
        200,
        &["event: response.completed", "data: {}", ""],
    ));
    let gateway = CodexGateway::new(auth, http.clone());

    let first = gateway.start(request());
    http.wait_until_post_started();
    let second = gateway.start(GatewayRequest {
        request_id: "req_second".to_string(),
        ..request()
    });

    let busy = collect(second);
    assert_eq!(
        busy,
        vec![GatewayEnvelope::Failed {
            request_id: "req_second".to_string(),
            generation: 1,
            code: "busy".to_string(),
            message: "Another prompt is already running.".to_string(),
        }]
    );

    http.release();
    assert_eq!(
        collect(first),
        vec![
            GatewayEnvelope::Started {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
            GatewayEnvelope::Completed {
                request_id: "req_abc".to_string(),
                generation: 1,
            },
        ]
    );
}

#[test]
fn cancellation_aborts_the_stream_and_emits_exactly_one_cancelled_terminal() {
    let auth = MockAuth::new(vec![cred("token", 11)], vec![]);
    let (response, gate) = pausing_response(
        200,
        3,
        &[
            "event: response.output_text.delta",
            "data: {\"delta\":\"first\"}",
            "",
            "event: response.output_text.delta",
            "data: {\"delta\":\"second\"}",
            "",
            "event: response.completed",
            "data: {}",
            "",
        ],
    );
    let http = MockHttp::new(vec![Ok(response)]);
    let gateway = CodexGateway::new(auth, http);

    let run = gateway.start(request());
    assert_eq!(
        run.receiver.recv_timeout(Duration::from_secs(2)).unwrap(),
        GatewayEnvelope::Started {
            request_id: "req_abc".to_string(),
            generation: 1,
        }
    );
    assert_eq!(
        run.receiver.recv_timeout(Duration::from_secs(2)).unwrap(),
        GatewayEnvelope::Delta {
            request_id: "req_abc".to_string(),
            generation: 1,
            text: "first".to_string(),
        }
    );
    gate.wait_until_paused();
    run.cancel.cancel();
    let cancelled = run.receiver.recv_timeout(Duration::from_millis(100));
    gate.release();
    assert_eq!(
        cancelled.unwrap(),
        GatewayEnvelope::Cancelled {
            request_id: "req_abc".to_string(),
            generation: 1,
        }
    );
    assert!(run
        .receiver
        .recv_timeout(Duration::from_millis(100))
        .is_err());
}

#[test]
fn auth_error_and_envelopes_never_leak_raw_credentials() {
    let auth = MockAuth::with_refresh_error(GatewayAuthError::new("reauth_required"));
    let http = MockHttp::new(vec![]);
    let gateway = CodexGateway::new(auth, http);

    let got = collect(gateway.start(request()));
    let json = serde_json::to_string(&got).unwrap();

    assert_eq!(
        got,
        vec![GatewayEnvelope::Failed {
            request_id: "req_abc".to_string(),
            generation: 1,
            code: "reauth_required".to_string(),
            message: "Sign in to ChatGPT again.".to_string(),
        }]
    );
    assert!(!json.contains("access"));
    assert!(!json.contains("refresh"));
    assert!(!json.contains("secret"));
    assert!(!json.contains("acct_123"));
}

#[derive(Clone)]
struct BlockingHttp {
    response: Arc<Mutex<Option<HttpResponse>>>,
    started: Arc<(Mutex<bool>, Condvar)>,
    release: Arc<(Mutex<bool>, Condvar)>,
}

impl BlockingHttp {
    fn new(response: HttpResponse) -> Self {
        Self {
            response: Arc::new(Mutex::new(Some(response))),
            started: Arc::new((Mutex::new(false), Condvar::new())),
            release: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    fn wait_until_post_started(&self) {
        let (lock, cv) = &*self.started;
        let mut started = lock.lock().unwrap();
        while !*started {
            started = cv.wait(started).unwrap();
        }
    }

    fn release(&self) {
        let (lock, cv) = &*self.release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
}

impl HttpTransport for BlockingHttp {
    fn post(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let (started_lock, started_cv) = &*self.started;
        *started_lock.lock().unwrap() = true;
        started_cv.notify_all();

        let (release_lock, release_cv) = &*self.release;
        let mut released = release_lock.lock().unwrap();
        while !*released {
            released = release_cv.wait(released).unwrap();
        }

        Ok(self.response.lock().unwrap().take().unwrap())
    }
}
