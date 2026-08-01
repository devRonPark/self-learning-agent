use crate::auth::{
    credential_store::{
        CredentialRecord, CredentialStore, CredentialStoreError, WindowsCredentialManager,
    },
    jwt::{Clock, IdTokenValidator, JwtValidator, SystemClock, UreqJsonHttpClient},
    oauth::{AuthError, PendingOAuth, TokenExchanger, TokenResponse, UreqTokenExchanger},
    probe::{AuthProbe, ModelsProbe, UreqProbeHttpClient},
    token_lifecycle::{RefreshObserver, RestoreOutcome, TokenLifecycle, UreqRefreshHttpClient},
};
use crate::gateway::{
    CodexGateway, GatewayAuth, GatewayAuthError, GatewayCancel, GatewayCredential, GatewayEnvelope,
    GatewayRequest, GatewayRun, HttpTransport, UreqHttpTransport,
};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistentState {
    Disconnected,
    Connected,
    TemporarilyUnavailable,
    ReauthRequired,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionState {
    Idle,
    Restoring,
    Connecting,
    Refreshing,
    Streaming,
    Cancelling,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AuthStatus {
    pub provider: String,
    pub persistent_state: PersistentState,
    pub execution_state: ExecutionState,
    pub account_id: Option<String>,
    pub expires_at_unix_seconds: Option<i64>,
}

impl Default for AuthStatus {
    fn default() -> Self {
        Self {
            provider: "chatgpt".to_string(),
            persistent_state: PersistentState::Disconnected,
            execution_state: ExecutionState::Idle,
            account_id: None,
            expires_at_unix_seconds: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AppError {
    pub code: String,
    pub message: String,
}

impl AppError {
    pub fn from_code(code: &str) -> Self {
        let message = match code {
            "busy" => "Another prompt is already running.",
            "not_found" => "The active prompt was not found.",
            "reauth_required" => "Sign in to ChatGPT again.",
            "temporarily_unavailable" => "ChatGPT is temporarily unavailable.",
            "credential_delete_failed" => "ChatGPT credentials could not be fully removed.",
            "credential_store_unsupported" => {
                "ChatGPT credentials are not supported on this platform."
            }
            "credential_store_corrupt" | "credential_read_failed" => {
                "Stored ChatGPT credentials could not be read safely."
            }
            "credential_write_failed" => "ChatGPT credentials could not be stored safely.",
            "metadata_persistence_failed" => "ChatGPT connection metadata could not be saved.",
            "jwt_invalid" => "ChatGPT returned an invalid identity token.",
            "callback_port_in_use" => "The ChatGPT sign-in callback port is already in use.",
            "oauth_cancelled" => "ChatGPT sign-in was cancelled.",
            "oauth_state_mismatch" => "ChatGPT sign-in could not be verified.",
            "oauth_browser_failed" => "The ChatGPT sign-in page could not be opened.",
            "token_exchange_failed" => "ChatGPT sign-in could not be completed.",
            "sidecar_unavailable" => "The local learning service is unavailable.",
            "backend_unauthorized" => "The local learning service rejected this app session.",
            "backend_forbidden" => "The local learning service denied this capability.",
            "socket_server_failed" => "Local window control is unavailable.",
            _ => "The ChatGPT operation failed.",
        };
        Self {
            code: code.to_string(),
            message: message.to_string(),
        }
    }

    pub fn busy() -> Self {
        Self::from_code("busy")
    }

    pub fn not_found() -> Self {
        Self::from_code("not_found")
    }

    pub fn credential_delete_failed() -> Self {
        Self::from_code("credential_delete_failed")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectedAuth {
    pub account_id: String,
    pub expires_at_unix_seconds: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderMetadata {
    pub provider_type: String,
    pub account_id: Option<String>,
    pub connection_status: PersistentState,
    pub expires_at_unix_seconds: Option<i64>,
    pub last_error_code: Option<String>,
}

pub trait MetadataStore: Send + Sync {
    fn get(&self, provider_type: &str) -> Result<Option<ProviderMetadata>, AppError>;
    fn put(&self, metadata: ProviderMetadata) -> Result<(), AppError>;
}

struct NoopMetadataStore;
impl MetadataStore for NoopMetadataStore {
    fn get(&self, _provider_type: &str) -> Result<Option<ProviderMetadata>, AppError> {
        Ok(None)
    }
    fn put(&self, _metadata: ProviderMetadata) -> Result<(), AppError> {
        Ok(())
    }
}

pub enum RestoreResult {
    Disconnected,
    Connected(ConnectedAuth),
    TemporarilyUnavailable(ConnectedAuth),
    ReauthRequired,
}

pub trait AuthRuntime: Send + Sync {
    fn restore(&self) -> Result<RestoreResult, AppError>;
    fn restore_with_observer(
        &self,
        _observer: &dyn RefreshObserver,
    ) -> Result<RestoreResult, AppError> {
        self.restore()
    }
    fn store_oauth(&self, tokens: TokenResponse) -> Result<ConnectedAuth, AppError>;
    fn logout(&self) -> Result<(), AppError>;
    fn finalize_connection(&self) -> Result<(), AppError> {
        Ok(())
    }
    fn rollback_connection(&self) -> Result<(), AppError> {
        Ok(())
    }
    fn recover_replacement(&self, _metadata_account_id: Option<&str>) -> Result<(), AppError> {
        Ok(())
    }
}

pub trait PromptBackend: Send + Sync {
    fn start(&self, request: GatewayRequest) -> GatewayRun;
    fn start_with_observer(
        &self,
        request: GatewayRequest,
        _observer: Arc<dyn RefreshObserver>,
    ) -> GatewayRun {
        self.start(request)
    }
}

impl<A, H> PromptBackend for CodexGateway<A, H>
where
    A: GatewayAuth + 'static,
    H: HttpTransport + 'static,
{
    fn start(&self, request: GatewayRequest) -> GatewayRun {
        CodexGateway::start(self, request)
    }

    fn start_with_observer(
        &self,
        request: GatewayRequest,
        observer: Arc<dyn RefreshObserver>,
    ) -> GatewayRun {
        CodexGateway::start_with_observer(self, request, observer)
    }
}

pub trait StatusEventSink: Send + Sync {
    fn status_changed(&self, status: &AuthStatus);
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuditRecord {
    pub event_id: String,
    pub event_type: String,
    pub provider_type: Option<String>,
    pub account_id: Option<String>,
    pub connection_status: Option<String>,
    pub outcome: Option<String>,
    pub error_code: Option<String>,
    pub request_id: Option<String>,
    pub sequence: Option<i32>,
    pub retry_count: Option<i32>,
    pub occurred_at: Option<String>,
}

pub trait AuditSink: Send + Sync {
    fn record(&self, event: AuditRecord);
}

struct NoopAuditSink;
impl AuditSink for NoopAuditSink {
    fn record(&self, _event: AuditRecord) {}
}

pub trait PromptSink: Send + Sync {
    fn send(&self, envelope: GatewayEnvelope);
}

struct ActivePrompt {
    request_id: String,
    generation: u64,
    cancel: GatewayCancel,
    sink: Arc<dyn PromptSink>,
    terminal_sent: bool,
}

struct AppStateInner {
    auth: Arc<dyn AuthRuntime>,
    prompts: Arc<dyn PromptBackend>,
    status: Mutex<AuthStatus>,
    pending_error: Mutex<Option<AppError>>,
    status_sink: Mutex<Option<Arc<dyn StatusEventSink>>>,
    audit: Arc<dyn AuditSink>,
    active_prompt: Mutex<Option<ActivePrompt>>,
    pending_oauth: Arc<Mutex<PendingOAuth>>,
    metadata: Arc<dyn MetadataStore>,
    provider_generation: AtomicU64,
}

#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

struct AppRefreshObserver {
    state: AppState,
    after: ExecutionState,
}

struct NoopRefreshObserver;

impl RefreshObserver for NoopRefreshObserver {
    fn started(&self) {}

    fn finished(&self) {}
}

impl RefreshObserver for AppRefreshObserver {
    fn started(&self) {
        self.state
            .update_status(|status| status.execution_state = ExecutionState::Refreshing);
    }

    fn finished(&self) {
        self.state
            .update_status(|status| status.execution_state = self.after.clone());
    }

    fn succeeded(&self) {
        self.state
            .audit("refresh_succeeded", None, None, None, Some("success"));
    }

    fn failed(&self, error_code: &str) {
        self.state.audit(
            "refresh_failed",
            None,
            None,
            Some(error_code),
            Some("failure"),
        );
    }
}

impl AppState {
    pub fn production() -> Self {
        let auth = Arc::new(ProductionAuth::new());
        let prompts = Arc::new(CodexGateway::new(Arc::clone(&auth), UreqHttpTransport));
        Self::with_dependencies(auth, prompts)
    }

    pub fn production_with_metadata(metadata: Arc<dyn MetadataStore>) -> Self {
        let auth = Arc::new(ProductionAuth::new());
        let prompts = Arc::new(CodexGateway::new(Arc::clone(&auth), UreqHttpTransport));
        Self::with_dependencies_and_metadata(auth, prompts, metadata)
    }

    pub fn production_with_metadata_and_audit(
        metadata: Arc<dyn MetadataStore>,
        audit: Arc<dyn AuditSink>,
    ) -> Self {
        let auth = Arc::new(ProductionAuth::new());
        let prompts = Arc::new(CodexGateway::new(Arc::clone(&auth), UreqHttpTransport));
        Self::with_audit_sink(auth, prompts, metadata, audit)
    }

    #[cfg(debug_assertions)]
    pub fn e2e_mock() -> Self {
        Self::with_dependencies(
            Arc::new(E2eMockAuth::from_environment()),
            Arc::new(E2eMockPromptBackend),
        )
    }

    pub fn with_dependencies(auth: Arc<dyn AuthRuntime>, prompts: Arc<dyn PromptBackend>) -> Self {
        Self::with_dependencies_and_metadata(auth, prompts, Arc::new(NoopMetadataStore))
    }

    pub fn with_dependencies_and_metadata(
        auth: Arc<dyn AuthRuntime>,
        prompts: Arc<dyn PromptBackend>,
        metadata: Arc<dyn MetadataStore>,
    ) -> Self {
        Self {
            inner: Arc::new(AppStateInner {
                auth,
                prompts,
                status: Mutex::new(AuthStatus::default()),
                pending_error: Mutex::new(None),
                status_sink: Mutex::new(None),
                audit: Arc::new(NoopAuditSink),
                active_prompt: Mutex::new(None),
                pending_oauth: Arc::new(Mutex::new(PendingOAuth::default())),
                metadata,
                provider_generation: AtomicU64::new(0),
            }),
        }
    }

    pub fn with_audit_sink(
        auth: Arc<dyn AuthRuntime>,
        prompts: Arc<dyn PromptBackend>,
        metadata: Arc<dyn MetadataStore>,
        audit: Arc<dyn AuditSink>,
    ) -> Self {
        let mut state = Self::with_dependencies_and_metadata(auth, prompts, metadata);
        Arc::get_mut(&mut state.inner)
            .expect("new app state must be unique")
            .audit = audit;
        state
    }

    pub fn bind_status_sink(&self, sink: Arc<dyn StatusEventSink>) {
        *self.inner.status_sink.lock().unwrap() = Some(sink);
    }

    pub fn provider_generation(&self) -> u64 {
        self.inner.provider_generation.load(Ordering::Acquire)
    }

    fn begin_provider_operation(&self) -> u64 {
        self.inner
            .provider_generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1)
    }

    fn generation_is_current(&self, generation: u64) -> bool {
        self.provider_generation() == generation
    }

    pub fn status(&self) -> AuthStatus {
        self.inner.status.lock().unwrap().clone()
    }

    pub fn auth_status(&self) -> Result<AuthStatus, AppError> {
        if let Some(error) = self.inner.pending_error.lock().unwrap().take() {
            return Err(error);
        }
        Ok(self.status())
    }

    pub fn restore(&self) {
        let generation = self.begin_provider_operation();
        *self.inner.pending_error.lock().unwrap() = None;
        self.update_status(|status| status.execution_state = ExecutionState::Restoring);
        let metadata_account_id = match self.inner.metadata.get("chatgpt") {
            Ok(metadata) => metadata.and_then(|value| value.account_id),
            Err(_) => {
                self.audit(
                    "credential_store_error",
                    None,
                    None,
                    Some("metadata_read_failed"),
                    Some("failure"),
                );
                self.update_status(|status| {
                    status.persistent_state = PersistentState::TemporarilyUnavailable;
                    status.execution_state = ExecutionState::Idle;
                });
                return;
            }
        };
        if self
            .inner
            .auth
            .recover_replacement(metadata_account_id.as_deref())
            .is_err()
        {
            self.audit(
                "credential_store_error",
                None,
                None,
                Some("credential_recovery_failed"),
                Some("failure"),
            );
            self.set_reauth_required();
            return;
        }
        match self
            .inner
            .auth
            .restore_with_observer(self.refresh_observer(ExecutionState::Restoring).as_ref())
        {
            Ok(RestoreResult::Disconnected) if self.generation_is_current(generation) => {
                self.set_disconnected()
            }
            Ok(RestoreResult::Connected(connected)) if self.generation_is_current(generation) => {
                self.restore_connected(generation, connected)
            }
            Ok(RestoreResult::TemporarilyUnavailable(connected))
                if self.generation_is_current(generation) =>
            {
                self.set_connected(connected, PersistentState::TemporarilyUnavailable)
            }
            Ok(RestoreResult::ReauthRequired) if self.generation_is_current(generation) => {
                self.set_reauth_required()
            }
            Ok(_) => {}
            Err(error)
                if error.code == "temporarily_unavailable"
                    && self.generation_is_current(generation) =>
            {
                self.audit(
                    "refresh_failed",
                    None,
                    None,
                    Some(&error.code),
                    Some("failure"),
                );
                self.update_status(|status| {
                    status.persistent_state = PersistentState::TemporarilyUnavailable;
                    status.execution_state = ExecutionState::Idle;
                });
            }
            Err(error)
                if error.code == "credential_delete_failed"
                    && self.generation_is_current(generation) =>
            {
                self.audit(
                    "credential_store_error",
                    None,
                    None,
                    Some(&error.code),
                    Some("failure"),
                );
                *self.inner.pending_error.lock().unwrap() = Some(error);
                self.set_reauth_required();
            }
            Err(_) if self.generation_is_current(generation) => self.set_reauth_required(),
            Err(_) => {}
        }
    }

    pub fn begin_oauth(&self) {
        self.begin_provider_operation();
        self.inner.pending_oauth.lock().unwrap().cancel_active();
        self.update_status(|status| status.execution_state = ExecutionState::Connecting);
    }

    pub fn fail_oauth(&self) {
        self.fail_oauth_with_code("oauth_failed");
    }

    pub fn fail_oauth_with_code(&self, code: &str) {
        self.inner.pending_oauth.lock().unwrap().cancel_active();
        self.audit(
            "provider_connection_failed",
            None,
            None,
            Some(code),
            Some("failure"),
        );
        self.finish_oauth_failure();
    }

    fn finish_oauth_failure(&self) {
        self.update_status(|status| {
            if status.persistent_state != PersistentState::Connected {
                status.persistent_state = PersistentState::Disconnected;
                status.account_id = None;
                status.expires_at_unix_seconds = None;
            }
            status.execution_state = ExecutionState::Idle;
        });
    }

    pub fn pending_oauth(&self) -> Arc<Mutex<PendingOAuth>> {
        Arc::clone(&self.inner.pending_oauth)
    }

    pub fn completing_exchanger(&self) -> Arc<dyn TokenExchanger> {
        Arc::new(CompletingTokenExchanger {
            state: self.clone(),
            inner: UreqTokenExchanger,
            generation: self.provider_generation(),
        })
    }

    pub fn start_prompt(
        &self,
        prompt: String,
        sink: Arc<dyn PromptSink>,
    ) -> Result<String, AppError> {
        self.start_prompt_with_model(prompt, None, sink)
    }

    pub fn start_prompt_with_model(
        &self,
        prompt: String,
        model: Option<String>,
        sink: Arc<dyn PromptSink>,
    ) -> Result<String, AppError> {
        let request_id = next_request_id();
        self.start_prompt_with_request_id(request_id.clone(), prompt, model, sink)?;
        Ok(request_id)
    }

    pub fn start_prompt_with_request_id(
        &self,
        request_id: String,
        prompt: String,
        model: Option<String>,
        sink: Arc<dyn PromptSink>,
    ) -> Result<(), AppError> {
        let mut active = self.inner.active_prompt.lock().unwrap();
        if active.is_some() {
            return Err(AppError::busy());
        }

        let run = self.inner.prompts.start_with_observer(
            GatewayRequest {
                request_id: request_id.clone(),
                prompt,
                model,
            },
            self.refresh_observer(ExecutionState::Streaming),
        );
        let generation = run.generation;
        *active = Some(ActivePrompt {
            request_id: request_id.clone(),
            generation,
            cancel: run.cancel,
            sink,
            terminal_sent: false,
        });
        drop(active);
        self.update_status(|status| status.execution_state = ExecutionState::Streaming);

        let state = self.clone();
        let finish_request_id = request_id.clone();
        thread::spawn(move || {
            for envelope in run.receiver {
                state.forward_envelope(envelope);
            }
            state.finish_generation(&finish_request_id, generation);
        });
        Ok(())
    }

    pub fn cancel_prompt(&self, request_id: &str) -> Result<(), AppError> {
        let active = {
            let mut guard = self.inner.active_prompt.lock().unwrap();
            if guard.as_ref().map(|active| active.request_id.as_str()) != Some(request_id) {
                return Err(AppError::not_found());
            }
            guard.take().unwrap()
        };

        if !active.terminal_sent {
            active.sink.send(GatewayEnvelope::Cancelled {
                request_id: active.request_id.clone(),
                generation: active.generation,
            });
            self.audit(
                "model_call_cancelled",
                Some(&active.request_id),
                Some(0),
                None,
                Some("cancelled"),
            );
        }
        self.update_status(|status| status.execution_state = ExecutionState::Cancelling);
        active.cancel.cancel();
        self.update_status(|status| status.execution_state = ExecutionState::Idle);
        Ok(())
    }

    pub fn logout(&self) -> Result<(), AppError> {
        self.begin_provider_operation();
        let request_id = {
            self.inner
                .active_prompt
                .lock()
                .unwrap()
                .as_ref()
                .map(|active| active.request_id.clone())
        };
        if let Some(request_id) = request_id {
            let _ = self.cancel_prompt(&request_id);
        }
        self.inner.pending_oauth.lock().unwrap().cancel_active();

        match self.inner.auth.logout() {
            Ok(()) => {
                self.set_disconnected();
                self.audit("connection_disconnected", None, None, None, Some("success"));
                Ok(())
            }
            Err(error) => {
                self.audit(
                    "credential_store_error",
                    None,
                    None,
                    Some(&error.code),
                    Some("failure"),
                );
                self.set_reauth_required();
                Err(error)
            }
        }
    }

    pub(crate) fn complete_oauth(&self, tokens: TokenResponse) -> Result<(), AppError> {
        self.complete_oauth_for_generation(tokens, self.provider_generation())
    }

    pub(crate) fn complete_oauth_for_generation(
        &self,
        tokens: TokenResponse,
        generation: u64,
    ) -> Result<(), AppError> {
        if !self.generation_is_current(generation) {
            return Err(AppError::from_code("oauth_cancelled"));
        }
        let previous_metadata = match self.inner.metadata.get("chatgpt") {
            Ok(metadata) => metadata,
            Err(error) => return Err(error),
        };
        match self.inner.auth.store_oauth(tokens) {
            Ok(connected) => {
                let metadata = ProviderMetadata {
                    provider_type: "chatgpt".to_string(),
                    account_id: Some(connected.account_id.clone()),
                    connection_status: PersistentState::Connected,
                    expires_at_unix_seconds: Some(connected.expires_at_unix_seconds),
                    last_error_code: None,
                };
                if persist_metadata_with_retry(self.inner.metadata.as_ref(), metadata).is_err() {
                    self.audit(
                        "credential_store_error",
                        None,
                        None,
                        Some("metadata_persistence_failed"),
                        Some("failure"),
                    );
                    self.rollback_oauth_replacement(previous_metadata.as_ref());
                    self.update_status(|status| {
                        status.persistent_state = PersistentState::TemporarilyUnavailable;
                        status.execution_state = ExecutionState::Idle;
                    });
                    return Err(AppError::from_code("metadata_persistence_failed"));
                }
                if let Err(error) = self.inner.auth.finalize_connection() {
                    self.audit(
                        "credential_store_error",
                        None,
                        None,
                        Some(&error.code),
                        Some("failure"),
                    );
                    self.rollback_oauth_replacement(previous_metadata.as_ref());
                    return Err(error);
                }
                if self.generation_is_current(generation) {
                    self.set_connected(connected, PersistentState::Connected);
                    self.audit(
                        "provider_connection_succeeded",
                        None,
                        None,
                        None,
                        Some("success"),
                    );
                    Ok(())
                } else {
                    self.rollback_oauth_replacement(previous_metadata.as_ref());
                    Err(AppError::from_code("oauth_cancelled"))
                }
            }
            Err(error) => {
                self.audit(
                    "provider_connection_failed",
                    None,
                    None,
                    Some(&error.code),
                    Some("failure"),
                );
                self.finish_oauth_failure();
                Err(error)
            }
        }
    }

    fn rollback_oauth_replacement(&self, previous_metadata: Option<&ProviderMetadata>) {
        let credential_rollback = self.inner.auth.rollback_connection();
        let metadata_rollback = previous_metadata.map(|metadata| {
            persist_metadata_with_retry(self.inner.metadata.as_ref(), metadata.clone())
        });
        if credential_rollback.is_err() || metadata_rollback.is_some_and(|result| result.is_err()) {
            self.audit(
                "credential_store_error",
                None,
                None,
                Some("credential_recovery_failed"),
                Some("failure"),
            );
        }
    }

    fn forward_envelope(&self, envelope: GatewayEnvelope) {
        let result = {
            let mut guard = self.inner.active_prompt.lock().unwrap();
            let Some(active) = guard.as_mut() else {
                return;
            };
            let (request_id, generation) = envelope_identity(&envelope);
            if active.request_id != request_id
                || active.generation != generation
                || active.terminal_sent
            {
                return;
            }
            let terminal = envelope.is_terminal();
            if terminal {
                active.terminal_sent = true;
            }
            let failure_code = match &envelope {
                GatewayEnvelope::Failed { code, .. } => Some(code.clone()),
                _ => None,
            };
            (
                Arc::clone(&active.sink),
                terminal,
                failure_code,
                request_id.to_string(),
                generation,
            )
        };

        let (sink, terminal, failure_code, request_id, generation) = result;
        let succeeded = terminal
            && failure_code.is_none()
            && matches!(envelope, GatewayEnvelope::Completed { .. });
        sink.send(envelope);
        if terminal {
            if let Some(code) = failure_code {
                self.audit(
                    "model_call_failed",
                    Some(&request_id),
                    Some(0),
                    Some(&code),
                    Some("failure"),
                );
                self.apply_provider_failure(&code);
            } else if succeeded {
                self.audit(
                    "model_call_succeeded",
                    Some(&request_id),
                    Some(0),
                    None,
                    Some("success"),
                );
            }
            self.finish_generation(&request_id, generation);
        }
    }

    fn finish_generation(&self, request_id: &str, generation: u64) {
        let removed = {
            let mut guard = self.inner.active_prompt.lock().unwrap();
            let matches = guard
                .as_ref()
                .map(|active| active.request_id == request_id && active.generation == generation)
                .unwrap_or(false);
            if matches {
                guard.take()
            } else {
                None
            }
        };
        if let Some(active) = removed {
            if !active.terminal_sent {
                active.sink.send(GatewayEnvelope::Failed {
                    request_id: request_id.to_string(),
                    generation,
                    code: "stream_incomplete".to_string(),
                    message: "The response stream ended before completion.".to_string(),
                });
            }
            self.update_status(|status| status.execution_state = ExecutionState::Idle);
        }
    }

    fn apply_provider_failure(&self, code: &str) {
        match code {
            "reauth_required" | "credential_delete_failed" => self.update_status(|status| {
                status.persistent_state = PersistentState::ReauthRequired;
                status.execution_state = ExecutionState::Idle;
                status.account_id = None;
                status.expires_at_unix_seconds = None;
            }),
            "temporarily_unavailable" => self.update_status(|status| {
                status.persistent_state = PersistentState::TemporarilyUnavailable;
                status.execution_state = ExecutionState::Idle;
            }),
            _ => {}
        }
        if matches!(code, "reauth_required" | "credential_delete_failed") {
            self.audit("reauth_required", None, None, Some(code), Some("failure"));
        }
    }

    fn refresh_observer(&self, after: ExecutionState) -> Arc<dyn RefreshObserver> {
        Arc::new(AppRefreshObserver {
            state: self.clone(),
            after,
        })
    }

    fn set_connected(&self, connected: ConnectedAuth, persistent_state: PersistentState) {
        self.update_status(|status| {
            status.persistent_state = persistent_state;
            status.execution_state = ExecutionState::Idle;
            status.account_id = Some(connected.account_id);
            status.expires_at_unix_seconds = Some(connected.expires_at_unix_seconds);
        });
    }

    fn restore_connected(&self, generation: u64, connected: ConnectedAuth) {
        let metadata = match self.inner.metadata.get("chatgpt") {
            Ok(Some(metadata))
                if metadata.provider_type == "chatgpt"
                    && metadata.account_id.as_deref() == Some(connected.account_id.as_str()) =>
            {
                metadata
            }
            Ok(Some(_)) => {
                self.set_reauth_required();
                return;
            }
            Ok(None) => ProviderMetadata {
                provider_type: "chatgpt".to_string(),
                account_id: Some(connected.account_id.clone()),
                connection_status: PersistentState::Connected,
                expires_at_unix_seconds: Some(connected.expires_at_unix_seconds),
                last_error_code: None,
            },
            Err(_) => {
                self.set_reauth_required();
                return;
            }
        };
        if !self.generation_is_current(generation) {
            return;
        }
        if persist_metadata_with_retry(self.inner.metadata.as_ref(), metadata).is_err() {
            self.update_status(|status| {
                status.persistent_state = PersistentState::TemporarilyUnavailable;
                status.execution_state = ExecutionState::Idle;
                status.account_id = Some(connected.account_id.clone());
                status.expires_at_unix_seconds = Some(connected.expires_at_unix_seconds);
            });
            return;
        }
        if self.generation_is_current(generation) {
            self.set_connected(connected, PersistentState::Connected);
        }
    }

    fn set_disconnected(&self) {
        self.update_status(|status| {
            status.persistent_state = PersistentState::Disconnected;
            status.execution_state = ExecutionState::Idle;
            status.account_id = None;
            status.expires_at_unix_seconds = None;
        });
    }

    fn set_reauth_required(&self) {
        self.update_status(|status| {
            status.persistent_state = PersistentState::ReauthRequired;
            status.execution_state = ExecutionState::Idle;
            status.account_id = None;
            status.expires_at_unix_seconds = None;
        });
    }

    pub fn set_default_provider(&self, provider: &str) -> Result<AuthStatus, AppError> {
        if provider != "chatgpt" {
            return Err(AppError::from_code("provider_request_failed"));
        }
        self.update_status(|status| status.provider = provider.to_string());
        self.audit(
            "default_provider_changed",
            None,
            None,
            None,
            Some("success"),
        );
        Ok(self.status())
    }

    fn audit(
        &self,
        event_type: &str,
        request_id: Option<&str>,
        sequence: Option<i32>,
        error_code: Option<&str>,
        outcome: Option<&str>,
    ) {
        let status = self.status();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_secs())
            .unwrap_or_default();
        let sequence_id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        self.inner.audit.record(AuditRecord {
            event_id: format!("audit_{now:x}_{sequence_id:x}"),
            event_type: event_type.to_string(),
            provider_type: Some(status.provider),
            account_id: status.account_id,
            connection_status: Some(
                serde_json::to_string(&status.persistent_state)
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_string(),
            ),
            outcome: outcome.map(str::to_string),
            error_code: error_code.map(str::to_string),
            request_id: request_id.map(str::to_string),
            sequence,
            retry_count: None,
            occurred_at: time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .ok(),
        });
    }

    fn update_status(&self, update: impl FnOnce(&mut AuthStatus)) {
        let changed = {
            let mut status = self.inner.status.lock().unwrap();
            let before = status.clone();
            update(&mut status);
            if *status == before {
                None
            } else {
                Some(status.clone())
            }
        };
        if let Some(status) = changed {
            if let Some(sink) = self.inner.status_sink.lock().unwrap().as_ref() {
                sink.status_changed(&status);
            }
        }
    }
}

pub fn persist_metadata_with_retry(
    store: &dyn MetadataStore,
    mut metadata: ProviderMetadata,
) -> Result<(), AppError> {
    let mut last = AppError::from_code("metadata_persistence_failed");
    for _attempt in 0..3 {
        match store.put(metadata.clone()) {
            Ok(()) => return Ok(()),
            Err(error) => last = error,
        }
        // The retry budget is deliberately bounded; callers retain the credential.
        metadata.last_error_code = Some("metadata_persistence_failed".to_string());
    }
    let _ = last;
    Err(AppError::from_code("metadata_persistence_failed"))
}

fn envelope_identity(envelope: &GatewayEnvelope) -> (&str, u64) {
    match envelope {
        GatewayEnvelope::Started {
            request_id,
            generation,
        }
        | GatewayEnvelope::Delta {
            request_id,
            generation,
            ..
        }
        | GatewayEnvelope::Completed {
            request_id,
            generation,
        }
        | GatewayEnvelope::Cancelled {
            request_id,
            generation,
        }
        | GatewayEnvelope::Failed {
            request_id,
            generation,
            ..
        } => (request_id, *generation),
    }
}

fn next_request_id() -> String {
    let sequence = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("req_{timestamp:x}_{sequence:x}")
}

struct CompletingTokenExchanger {
    state: AppState,
    inner: UreqTokenExchanger,
    generation: u64,
}

impl TokenExchanger for CompletingTokenExchanger {
    fn exchange_authorization_code(
        &self,
        form: crate::auth::oauth::TokenExchangeForm,
    ) -> Result<TokenResponse, AuthError> {
        let tokens = self.inner.exchange_authorization_code(form)?;
        self.state
            .complete_oauth_for_generation(tokens.clone(), self.generation)
            .map_err(|_| AuthError::token_exchange_failed())?;
        Ok(tokens)
    }
}

type ProductionLifecycle = TokenLifecycle<
    WindowsCredentialManager,
    UreqRefreshHttpClient,
    JwtValidator<UreqJsonHttpClient, SystemClock>,
    SystemClock,
>;
type ProductionProbe = ModelsProbe<UreqProbeHttpClient>;

#[cfg(debug_assertions)]
struct E2eMockAuth {
    state_path: Option<std::path::PathBuf>,
}

#[cfg(debug_assertions)]
impl E2eMockAuth {
    fn from_environment() -> Self {
        Self {
            state_path: std::env::var_os("SELF_LEARNING_E2E_STATE").map(std::path::PathBuf::from),
        }
    }

    fn is_connected(&self) -> bool {
        self.state_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .is_some_and(|value| value.trim() == "connected")
    }

    fn set_connected(&self) -> Result<(), AppError> {
        let Some(path) = &self.state_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|_| AppError::from_code("token_exchange_failed"))?;
        }
        std::fs::write(path, b"connected").map_err(|_| AppError::from_code("token_exchange_failed"))
    }

    fn clear_connected(&self) -> Result<(), AppError> {
        let Some(path) = &self.state_path else {
            return Ok(());
        };
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(AppError::credential_delete_failed()),
        }
    }
}

#[cfg(debug_assertions)]
impl AuthRuntime for E2eMockAuth {
    fn restore(&self) -> Result<RestoreResult, AppError> {
        if self.is_connected() {
            Ok(RestoreResult::Connected(ConnectedAuth {
                account_id: "e2e-account".to_string(),
                expires_at_unix_seconds: 4_102_444_800,
            }))
        } else {
            Ok(RestoreResult::Disconnected)
        }
    }

    fn store_oauth(&self, _tokens: TokenResponse) -> Result<ConnectedAuth, AppError> {
        self.set_connected()?;
        Ok(ConnectedAuth {
            account_id: "e2e-account".to_string(),
            expires_at_unix_seconds: 4_102_444_800,
        })
    }

    fn logout(&self) -> Result<(), AppError> {
        self.clear_connected()
    }
}

#[cfg(debug_assertions)]
struct E2eMockPromptBackend;

#[cfg(debug_assertions)]
impl PromptBackend for E2eMockPromptBackend {
    fn start(&self, request: GatewayRequest) -> GatewayRun {
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancel = GatewayCancel::new();
        let cancel_for_worker = cancel.clone();
        let request_id = request.request_id;
        std::thread::spawn(move || {
            let generation = 1;
            let _ = sender.send(GatewayEnvelope::Started {
                request_id: request_id.clone(),
                generation,
            });
            if cancel_for_worker.is_cancelled() {
                return;
            }
            let _ = sender.send(GatewayEnvelope::Delta {
                request_id: request_id.clone(),
                generation,
                text: "mock streaming response".to_string(),
            });
            let _ = sender.send(GatewayEnvelope::Completed {
                request_id,
                generation,
            });
        });
        GatewayRun {
            generation: 1,
            cancel,
            receiver,
        }
    }
}

struct ProductionAuth {
    store: CredentialStore<WindowsCredentialManager>,
    lifecycle: ProductionLifecycle,
    probe: ProductionProbe,
    oauth_validator: JwtValidator<UreqJsonHttpClient, SystemClock>,
}

impl ProductionAuth {
    fn new() -> Self {
        Self {
            store: CredentialStore::new(WindowsCredentialManager),
            lifecycle: TokenLifecycle::new(
                CredentialStore::new(WindowsCredentialManager),
                UreqRefreshHttpClient,
                JwtValidator::new(UreqJsonHttpClient, SystemClock),
                SystemClock,
            ),
            probe: ModelsProbe::new(UreqProbeHttpClient),
            oauth_validator: JwtValidator::new(UreqJsonHttpClient, SystemClock),
        }
    }

    fn gateway_credential(
        &self,
        forced: bool,
        observer: Option<&dyn RefreshObserver>,
    ) -> Result<GatewayCredential, GatewayAuthError> {
        let outcome = if forced {
            match observer {
                Some(observer) => self.lifecycle.force_refresh_with_observer(observer),
                None => self.lifecycle.force_refresh(),
            }
        } else {
            match observer {
                Some(observer) => self.lifecycle.refresh_if_needed_with_observer(observer),
                None => self.lifecycle.refresh_if_needed(),
            }
        }
        .map_err(|error| GatewayAuthError::new(error.code()))?;
        Ok(GatewayCredential {
            access_token: outcome.access_token,
            account_id: outcome.account_id,
            generation: outcome.generation,
        })
    }
}

impl AuthRuntime for ProductionAuth {
    fn restore(&self) -> Result<RestoreResult, AppError> {
        self.restore_with_observer(&NoopRefreshObserver)
    }

    fn restore_with_observer(
        &self,
        observer: &dyn RefreshObserver,
    ) -> Result<RestoreResult, AppError> {
        match self
            .lifecycle
            .restore_with_observer(&self.probe, Some(observer))
        {
            Ok(RestoreOutcome::Disconnected) => Ok(RestoreResult::Disconnected),
            Ok(RestoreOutcome::Connected(outcome)) => Ok(RestoreResult::Connected(ConnectedAuth {
                account_id: outcome.account_id,
                expires_at_unix_seconds: outcome.expires_at_unix_seconds,
            })),
            Ok(RestoreOutcome::TemporarilyUnavailable(outcome)) => {
                Ok(RestoreResult::TemporarilyUnavailable(ConnectedAuth {
                    account_id: outcome.account_id,
                    expires_at_unix_seconds: outcome.expires_at_unix_seconds,
                }))
            }
            Err(error) if error.code() == "reauth_required" => Ok(RestoreResult::ReauthRequired),
            Err(error) => Err(AppError::from_code(error.code())),
        }
    }

    fn store_oauth(&self, tokens: TokenResponse) -> Result<ConnectedAuth, AppError> {
        if tokens.expires_in == 0 {
            return Err(AppError::from_code("token_exchange_failed"));
        }
        let identity = self
            .oauth_validator
            .validate_id_token(&tokens.id_token)
            .map_err(|_| AppError::from_code("jwt_invalid"))?;
        let generation = self
            .store
            .current()
            .map_err(map_store_error)?
            .map(|record| record.generation.saturating_add(1))
            .unwrap_or(1);
        let expires_in = i64::try_from(tokens.expires_in)
            .map_err(|_| AppError::from_code("token_exchange_failed"))?;
        let expires_at_unix_seconds = SystemClock
            .now_unix_seconds()
            .checked_add(expires_in)
            .ok_or_else(|| AppError::from_code("token_exchange_failed"))?;
        let record = CredentialRecord::new(
            generation,
            tokens.access_token,
            tokens.refresh_token,
            identity.account_id.clone(),
            expires_at_unix_seconds,
        )
        .map_err(map_store_error)?;
        if let Err(error) = self.store.stage_pending(&record) {
            let _ = self.store.discard_replacement();
            return Err(map_store_error(error));
        }
        match self.probe.probe(&record.access_token, &record.account_id) {
            Ok(()) => {}
            Err(crate::auth::probe::ProbeFailure::Transient) => {
                let _ = self.store.discard_replacement();
                return Err(AppError::from_code("temporarily_unavailable"));
            }
            Err(crate::auth::probe::ProbeFailure::Unauthorized) => {
                let _ = self.store.discard_replacement();
                return Err(AppError::from_code("reauth_required"));
            }
        }
        if let Err(error) = self.store.backup_active() {
            let _ = self.store.discard_replacement();
            return Err(map_store_error(error));
        }
        if let Err(error) = self.store.activate_pending() {
            let rollback = self.store.rollback_replacement();
            return Err(map_store_error(rollback.err().unwrap_or(error)));
        }
        Ok(ConnectedAuth {
            account_id: identity.account_id,
            expires_at_unix_seconds,
        })
    }

    fn logout(&self) -> Result<(), AppError> {
        self.store.logout().map_err(map_store_error)
    }

    fn finalize_connection(&self) -> Result<(), AppError> {
        self.store.finish_replacement().map_err(map_store_error)
    }

    fn rollback_connection(&self) -> Result<(), AppError> {
        self.store.rollback_replacement().map_err(map_store_error)
    }

    fn recover_replacement(&self, metadata_account_id: Option<&str>) -> Result<(), AppError> {
        self.store
            .recover_replacement(metadata_account_id)
            .map_err(map_store_error)
    }
}

impl GatewayAuth for Arc<ProductionAuth> {
    fn refresh_if_needed(&self) -> Result<GatewayCredential, GatewayAuthError> {
        self.gateway_credential(false, None)
    }

    fn force_refresh(&self) -> Result<GatewayCredential, GatewayAuthError> {
        self.gateway_credential(true, None)
    }

    fn refresh_if_needed_with_observer(
        &self,
        observer: &dyn RefreshObserver,
    ) -> Result<GatewayCredential, GatewayAuthError> {
        self.gateway_credential(false, Some(observer))
    }

    fn force_refresh_with_observer(
        &self,
        observer: &dyn RefreshObserver,
    ) -> Result<GatewayCredential, GatewayAuthError> {
        self.gateway_credential(true, Some(observer))
    }

    fn invalidate(&self) -> Result<(), GatewayAuthError> {
        self.store
            .logout()
            .map_err(|error| GatewayAuthError::new(error.code()))
    }
}

fn map_store_error(error: CredentialStoreError) -> AppError {
    AppError::from_code(error.code())
}
