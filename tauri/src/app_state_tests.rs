use crate::app_state::{
    AppError, AppState, AuthRuntime, AuthStatus, ConnectedAuth, ExecutionState, PersistentState,
    PromptBackend, PromptSink, RestoreResult, StatusEventSink,
};
use crate::auth::oauth::TokenResponse;
use crate::gateway::{GatewayCancel, GatewayEnvelope, GatewayRequest, GatewayRun};
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Default)]
struct FakeAuth {
    restore: Mutex<VecDeque<Result<RestoreResult, AppError>>>,
    store_oauth: Mutex<VecDeque<Result<ConnectedAuth, AppError>>>,
    logout: Mutex<VecDeque<Result<(), AppError>>>,
    operations: Arc<Mutex<Vec<&'static str>>>,
}

impl FakeAuth {
    fn restoring(result: RestoreResult) -> Self {
        Self {
            restore: Mutex::new(VecDeque::from([Ok(result)])),
            ..Self::default()
        }
    }

    fn with_logout(
        result: Result<(), AppError>,
        operations: Arc<Mutex<Vec<&'static str>>>,
    ) -> Self {
        Self {
            logout: Mutex::new(VecDeque::from([result])),
            operations,
            ..Self::default()
        }
    }

    fn with_oauth_failure(error: AppError) -> Self {
        Self {
            restore: Mutex::new(VecDeque::from([Ok(RestoreResult::Connected(
                ConnectedAuth {
                    account_id: "acct_existing".to_string(),
                    expires_at_unix_seconds: 2_000_000_120,
                },
            ))])),
            store_oauth: Mutex::new(VecDeque::from([Err(error)])),
            ..Self::default()
        }
    }
}

impl AuthRuntime for FakeAuth {
    fn restore(&self) -> Result<RestoreResult, AppError> {
        self.restore
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(RestoreResult::Disconnected))
    }

    fn store_oauth(&self, _tokens: TokenResponse) -> Result<ConnectedAuth, AppError> {
        self.store_oauth
            .lock()
            .unwrap()
            .pop_front()
            .expect("OAuth result configured")
    }

    fn logout(&self) -> Result<(), AppError> {
        self.operations.lock().unwrap().push("delete_credentials");
        self.logout.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }
}

#[derive(Clone)]
struct RunControl {
    request: GatewayRequest,
    sender: mpsc::Sender<GatewayEnvelope>,
    cancel: GatewayCancel,
}

#[derive(Default)]
struct FakePromptBackend {
    runs: Mutex<Vec<RunControl>>,
}

impl FakePromptBackend {
    fn latest(&self) -> RunControl {
        self.runs.lock().unwrap().last().unwrap().clone()
    }

    fn run_count(&self) -> usize {
        self.runs.lock().unwrap().len()
    }
}

impl PromptBackend for FakePromptBackend {
    fn start(&self, request: GatewayRequest) -> GatewayRun {
        let (sender, receiver) = mpsc::channel();
        let cancel = GatewayCancel::new();
        let generation = self.runs.lock().unwrap().len() as u64 + 1;
        self.runs.lock().unwrap().push(RunControl {
            request,
            sender,
            cancel: cancel.clone(),
        });
        GatewayRun {
            generation,
            cancel,
            receiver,
        }
    }
}

#[derive(Default)]
struct RecordingStatusSink {
    statuses: Mutex<Vec<AuthStatus>>,
}

impl StatusEventSink for RecordingStatusSink {
    fn status_changed(&self, status: &AuthStatus) {
        self.statuses.lock().unwrap().push(status.clone());
    }
}

#[derive(Default)]
struct RecordingPromptSink {
    envelopes: Mutex<Vec<GatewayEnvelope>>,
    operations: Option<Arc<Mutex<Vec<&'static str>>>>,
    cancel: Mutex<Option<GatewayCancel>>,
}

impl RecordingPromptSink {
    fn with_operations(operations: Arc<Mutex<Vec<&'static str>>>) -> Self {
        Self {
            operations: Some(operations),
            ..Self::default()
        }
    }

    fn envelopes(&self) -> Vec<GatewayEnvelope> {
        self.envelopes.lock().unwrap().clone()
    }
}

impl PromptSink for RecordingPromptSink {
    fn send(&self, envelope: GatewayEnvelope) {
        if matches!(envelope, GatewayEnvelope::Cancelled { .. }) {
            if let Some(operations) = &self.operations {
                operations.lock().unwrap().push("cancelled_terminal");
            }
            if let Some(cancel) = self.cancel.lock().unwrap().as_ref() {
                assert!(
                    !cancel.is_cancelled(),
                    "terminal must precede transport cancel"
                );
            }
        }
        self.envelopes.lock().unwrap().push(envelope);
    }
}

fn state(auth: Arc<dyn AuthRuntime>, prompts: Arc<dyn PromptBackend>) -> AppState {
    AppState::with_dependencies(auth, prompts)
}

fn wait_for_idle(state: &AppState) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while state.status().execution_state != ExecutionState::Idle {
        assert!(Instant::now() < deadline, "state did not become idle");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn command_payloads_serialize_with_literal_contract_values() {
    let status = AuthStatus {
        provider: "chatgpt".to_string(),
        persistent_state: PersistentState::TemporarilyUnavailable,
        execution_state: ExecutionState::Refreshing,
        account_id: Some("acct_123".to_string()),
        expires_at_unix_seconds: Some(2_000_000_000),
    };
    assert_eq!(
        serde_json::to_string(&status).unwrap(),
        r#"{"provider":"chatgpt","persistent_state":"temporarily_unavailable","execution_state":"refreshing","account_id":"acct_123","expires_at_unix_seconds":2000000000}"#
    );
    assert_eq!(
        serde_json::to_string(&AppError::busy()).unwrap(),
        r#"{"code":"busy","message":"Another prompt is already running."}"#
    );
    assert_eq!(
        serde_json::to_string(&AppError::not_found()).unwrap(),
        r#"{"code":"not_found","message":"The active prompt was not found."}"#
    );
}

#[test]
fn execution_state_serializes_to_the_complete_literal_contract() {
    let states = [
        (ExecutionState::Idle, "idle"),
        (ExecutionState::Connecting, "connecting"),
        (ExecutionState::Restoring, "restoring"),
        (ExecutionState::Refreshing, "refreshing"),
        (ExecutionState::Streaming, "streaming"),
        (ExecutionState::Cancelling, "cancelling"),
    ];

    let serialized = states
        .iter()
        .map(|(state, _)| serde_json::to_string(state).unwrap())
        .collect::<Vec<_>>();

    assert_eq!(
        serialized,
        vec![
            "\"idle\"",
            "\"connecting\"",
            "\"restoring\"",
            "\"refreshing\"",
            "\"streaming\"",
            "\"cancelling\"",
        ]
    );
}

#[test]
fn restart_is_connected_only_after_restore_probe_result() {
    let auth = Arc::new(FakeAuth::restoring(RestoreResult::Connected(
        ConnectedAuth {
            account_id: "acct_restart".to_string(),
            expires_at_unix_seconds: 2_000_000_120,
        },
    )));
    let state = state(auth, Arc::new(FakePromptBackend::default()));
    let events = Arc::new(RecordingStatusSink::default());
    state.bind_status_sink(events.clone());

    state.restore();

    let status = state.status();
    assert_eq!(status.persistent_state, PersistentState::Connected);
    assert_eq!(status.execution_state, ExecutionState::Idle);
    assert_eq!(status.account_id.as_deref(), Some("acct_restart"));
    let emitted = events.statuses.lock().unwrap();
    assert_eq!(emitted[0].execution_state, ExecutionState::Restoring);
    assert_eq!(emitted.last().unwrap(), &status);
}

#[test]
fn restore_cleanup_failure_is_reported_once_by_auth_status() {
    let auth = Arc::new(FakeAuth {
        restore: Mutex::new(VecDeque::from([Err(AppError::credential_delete_failed())])),
        ..FakeAuth::default()
    });
    let state = state(auth, Arc::new(FakePromptBackend::default()));

    state.restore();

    assert_eq!(
        state.status().persistent_state,
        PersistentState::ReauthRequired
    );
    assert_eq!(
        state.auth_status(),
        Err(AppError::credential_delete_failed())
    );
    assert_eq!(state.auth_status(), Ok(state.status()));
}

#[test]
fn callback_failure_clears_connecting_to_disconnected_idle() {
    let state = state(
        Arc::new(FakeAuth::default()),
        Arc::new(FakePromptBackend::default()),
    );

    state.begin_oauth();
    state.fail_oauth();

    let status = state.status();
    assert_eq!(status.persistent_state, PersistentState::Disconnected);
    assert_eq!(status.execution_state, ExecutionState::Idle);
}

#[test]
fn oauth_validation_failure_preserves_existing_connection_without_logout() {
    let auth = Arc::new(FakeAuth::with_oauth_failure(AppError::from_code(
        "jwt_invalid",
    )));
    let state = state(auth.clone(), Arc::new(FakePromptBackend::default()));
    state.restore();
    state.begin_oauth();

    let result = state.complete_oauth(TokenResponse {
        id_token: "invalid-test-id".to_string(),
        access_token: "unused-test-access".to_string(),
        refresh_token: "unused-test-refresh".to_string(),
        expires_in: 3600,
    });

    assert_eq!(result, Err(AppError::from_code("jwt_invalid")));
    let status = state.status();
    assert_eq!(status.persistent_state, PersistentState::Connected);
    assert_eq!(status.execution_state, ExecutionState::Idle);
    assert_eq!(status.account_id.as_deref(), Some("acct_existing"));
    assert!(auth.operations.lock().unwrap().is_empty());
}

#[test]
fn prompt_terminal_is_exactly_once_and_stale_generation_is_ignored() {
    let prompts = Arc::new(FakePromptBackend::default());
    let state = state(Arc::new(FakeAuth::default()), prompts.clone());
    let first_sink = Arc::new(RecordingPromptSink::default());
    state
        .start_prompt("first".to_string(), first_sink.clone())
        .unwrap();
    let first = prompts.latest();

    first
        .sender
        .send(GatewayEnvelope::Started {
            request_id: first.request.request_id.clone(),
            generation: 1,
        })
        .unwrap();
    first
        .sender
        .send(GatewayEnvelope::Completed {
            request_id: first.request.request_id.clone(),
            generation: 1,
        })
        .unwrap();
    first
        .sender
        .send(GatewayEnvelope::Delta {
            request_id: first.request.request_id.clone(),
            generation: 1,
            text: "stale".to_string(),
        })
        .unwrap();
    first
        .sender
        .send(GatewayEnvelope::Completed {
            request_id: first.request.request_id.clone(),
            generation: 1,
        })
        .unwrap();
    drop(first.sender);
    wait_for_idle(&state);

    assert_eq!(first_sink.envelopes().len(), 2);
    assert!(matches!(
        first_sink.envelopes()[1],
        GatewayEnvelope::Completed { generation: 1, .. }
    ));

    let second_sink = Arc::new(RecordingPromptSink::default());
    state
        .start_prompt("second".to_string(), second_sink)
        .unwrap();
    assert_eq!(prompts.latest().request.prompt, "second");
    assert_eq!(prompts.run_count(), 2);
    prompts
        .latest()
        .sender
        .send(GatewayEnvelope::Started {
            request_id: prompts.latest().request.request_id,
            generation: 2,
        })
        .unwrap();
}

#[test]
fn prompt_completion_and_failure_return_streaming_to_idle() {
    let prompts = Arc::new(FakePromptBackend::default());
    let state = state(Arc::new(FakeAuth::default()), prompts.clone());
    let events = Arc::new(RecordingStatusSink::default());
    state.bind_status_sink(events.clone());

    let completed_sink = Arc::new(RecordingPromptSink::default());
    state
        .start_prompt("complete".to_string(), completed_sink)
        .unwrap();
    assert_eq!(state.status().execution_state, ExecutionState::Streaming);
    let completed = prompts.latest();
    completed
        .sender
        .send(GatewayEnvelope::Completed {
            request_id: completed.request.request_id,
            generation: 1,
        })
        .unwrap();
    wait_for_idle(&state);

    let failed_sink = Arc::new(RecordingPromptSink::default());
    state.start_prompt("fail".to_string(), failed_sink).unwrap();
    let failed = prompts.latest();
    failed
        .sender
        .send(GatewayEnvelope::Failed {
            request_id: failed.request.request_id,
            generation: 2,
            code: "temporarily_unavailable".to_string(),
            message: "unavailable".to_string(),
        })
        .unwrap();
    wait_for_idle(&state);

    let execution_states = events
        .statuses
        .lock()
        .unwrap()
        .iter()
        .map(|status| status.execution_state.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        execution_states,
        [
            ExecutionState::Streaming,
            ExecutionState::Idle,
            ExecutionState::Streaming,
            ExecutionState::Idle,
        ]
    );
}

#[test]
fn busy_does_not_accept_or_increment_and_cancel_precedes_transport_abort() {
    let prompts = Arc::new(FakePromptBackend::default());
    let state = state(Arc::new(FakeAuth::default()), prompts.clone());
    let events = Arc::new(RecordingStatusSink::default());
    state.bind_status_sink(events.clone());
    let sink = Arc::new(RecordingPromptSink::default());
    state
        .start_prompt("first".to_string(), sink.clone())
        .unwrap();
    let run = prompts.latest();
    *sink.cancel.lock().unwrap() = Some(run.cancel.clone());

    assert_eq!(
        state.start_prompt("busy".to_string(), Arc::new(RecordingPromptSink::default())),
        Err(AppError::busy())
    );
    assert_eq!(prompts.run_count(), 1);

    state.cancel_prompt(&run.request.request_id).unwrap();
    assert!(run.cancel.is_cancelled());
    assert_eq!(
        sink.envelopes()
            .iter()
            .filter(|event| event.is_terminal())
            .count(),
        1
    );
    assert_eq!(state.status().execution_state, ExecutionState::Idle);
    let execution_states = events
        .statuses
        .lock()
        .unwrap()
        .iter()
        .map(|status| status.execution_state.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        execution_states,
        [
            ExecutionState::Streaming,
            ExecutionState::Cancelling,
            ExecutionState::Idle,
        ]
    );
}

#[test]
fn logout_sends_cancel_before_delete_and_reports_delete_failure() {
    let operations = Arc::new(Mutex::new(Vec::new()));
    let auth = Arc::new(FakeAuth::with_logout(
        Err(AppError::credential_delete_failed()),
        operations.clone(),
    ));
    let prompts = Arc::new(FakePromptBackend::default());
    let state = state(auth, prompts.clone());
    let events = Arc::new(RecordingStatusSink::default());
    state.bind_status_sink(events.clone());
    let sink = Arc::new(RecordingPromptSink::with_operations(operations.clone()));
    state
        .start_prompt("active".to_string(), sink.clone())
        .unwrap();
    let run = prompts.latest();
    *sink.cancel.lock().unwrap() = Some(run.cancel.clone());

    assert_eq!(state.logout(), Err(AppError::credential_delete_failed()));

    assert_eq!(
        operations.lock().unwrap().as_slice(),
        &["cancelled_terminal", "delete_credentials"]
    );
    assert!(run.cancel.is_cancelled());
    assert_eq!(
        state.status().persistent_state,
        PersistentState::ReauthRequired
    );
    assert_eq!(
        sink.envelopes()
            .iter()
            .filter(|event| event.is_terminal())
            .count(),
        1
    );
    let execution_states = events
        .statuses
        .lock()
        .unwrap()
        .iter()
        .map(|status| status.execution_state.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        execution_states,
        [
            ExecutionState::Streaming,
            ExecutionState::Cancelling,
            ExecutionState::Idle,
            ExecutionState::Idle,
        ]
    );
    let statuses = events.statuses.lock().unwrap();
    assert_eq!(
        statuses.last().unwrap().persistent_state,
        PersistentState::ReauthRequired
    );
    assert_eq!(
        statuses.last().unwrap().execution_state,
        ExecutionState::Idle
    );
}

#[test]
fn logout_after_provider_terminal_does_not_send_a_second_terminal() {
    let prompts = Arc::new(FakePromptBackend::default());
    let state = state(Arc::new(FakeAuth::default()), prompts.clone());
    let sink = Arc::new(RecordingPromptSink::default());
    state
        .start_prompt("active".to_string(), sink.clone())
        .unwrap();
    let run = prompts.latest();

    run.sender
        .send(GatewayEnvelope::Completed {
            request_id: run.request.request_id,
            generation: 1,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while sink.envelopes().is_empty() {
        assert!(Instant::now() < deadline, "terminal was not forwarded");
        thread::sleep(Duration::from_millis(5));
    }

    state.logout().unwrap();

    assert_eq!(
        sink.envelopes()
            .iter()
            .filter(|event| event.is_terminal())
            .count(),
        1
    );
}

#[test]
fn execution_state_is_memory_only_and_new_state_starts_idle() {
    let prompts = Arc::new(FakePromptBackend::default());
    let app_state = state(Arc::new(FakeAuth::default()), prompts);
    app_state
        .start_prompt(
            "memory".to_string(),
            Arc::new(RecordingPromptSink::default()),
        )
        .unwrap();

    assert_eq!(
        app_state.status().execution_state,
        ExecutionState::Streaming
    );
    assert_eq!(
        app_state.status().persistent_state,
        PersistentState::Disconnected
    );

    let fresh_state = state(
        Arc::new(FakeAuth::default()),
        Arc::new(FakePromptBackend::default()),
    );
    assert_eq!(fresh_state.status().execution_state, ExecutionState::Idle);
}
