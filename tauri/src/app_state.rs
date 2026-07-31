use crate::auth::{
    credential_store::{
        CredentialRecord, CredentialStore, CredentialStoreError, WindowsCredentialManager,
    },
    jwt::{Clock, IdTokenValidator, JwtValidator, SystemClock, UreqJsonHttpClient},
    oauth::{AuthError, PendingOAuth, TokenExchanger, TokenResponse, UreqTokenExchanger},
    token_lifecycle::{TokenLifecycle, UreqRefreshHttpClient},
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
    Prompting,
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
            "jwt_invalid" => "ChatGPT returned an invalid identity token.",
            "callback_port_in_use" => "The ChatGPT sign-in callback port is already in use.",
            "oauth_cancelled" => "ChatGPT sign-in was cancelled.",
            "oauth_state_mismatch" => "ChatGPT sign-in could not be verified.",
            "oauth_browser_failed" => "The ChatGPT sign-in page could not be opened.",
            "token_exchange_failed" => "ChatGPT sign-in could not be completed.",
            "sidecar_unavailable" => "The local learning service is unavailable.",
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

pub enum RestoreResult {
    Disconnected,
    Connected(ConnectedAuth),
    TemporarilyUnavailable(ConnectedAuth),
    ReauthRequired,
}

pub trait AuthRuntime: Send + Sync {
    fn restore(&self) -> Result<RestoreResult, AppError>;
    fn store_oauth(&self, tokens: TokenResponse) -> Result<ConnectedAuth, AppError>;
    fn logout(&self) -> Result<(), AppError>;
}

pub trait PromptBackend: Send + Sync {
    fn start(&self, request: GatewayRequest) -> GatewayRun;
}

impl<A, H> PromptBackend for CodexGateway<A, H>
where
    A: GatewayAuth + 'static,
    H: HttpTransport + 'static,
{
    fn start(&self, request: GatewayRequest) -> GatewayRun {
        CodexGateway::start(self, request)
    }
}

pub trait StatusEventSink: Send + Sync {
    fn status_changed(&self, status: &AuthStatus);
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
    status_sink: Mutex<Option<Arc<dyn StatusEventSink>>>,
    active_prompt: Mutex<Option<ActivePrompt>>,
    pending_oauth: Arc<Mutex<PendingOAuth>>,
}

#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

impl AppState {
    pub fn production() -> Self {
        let auth = Arc::new(ProductionAuth::new());
        let prompts = Arc::new(CodexGateway::new(Arc::clone(&auth), UreqHttpTransport));
        Self::with_dependencies(auth, prompts)
    }

    pub fn with_dependencies(auth: Arc<dyn AuthRuntime>, prompts: Arc<dyn PromptBackend>) -> Self {
        Self {
            inner: Arc::new(AppStateInner {
                auth,
                prompts,
                status: Mutex::new(AuthStatus::default()),
                status_sink: Mutex::new(None),
                active_prompt: Mutex::new(None),
                pending_oauth: Arc::new(Mutex::new(PendingOAuth::default())),
            }),
        }
    }

    pub fn bind_status_sink(&self, sink: Arc<dyn StatusEventSink>) {
        *self.inner.status_sink.lock().unwrap() = Some(sink);
    }

    pub fn status(&self) -> AuthStatus {
        self.inner.status.lock().unwrap().clone()
    }

    pub fn restore(&self) {
        self.update_status(|status| status.execution_state = ExecutionState::Restoring);
        match self.inner.auth.restore() {
            Ok(RestoreResult::Disconnected) => self.set_disconnected(),
            Ok(RestoreResult::Connected(connected)) => {
                self.set_connected(connected, PersistentState::Connected)
            }
            Ok(RestoreResult::TemporarilyUnavailable(connected)) => {
                self.set_connected(connected, PersistentState::TemporarilyUnavailable)
            }
            Ok(RestoreResult::ReauthRequired) => self.set_reauth_required(),
            Err(error) if error.code == "temporarily_unavailable" => {
                self.update_status(|status| {
                    status.persistent_state = PersistentState::TemporarilyUnavailable;
                    status.execution_state = ExecutionState::Idle;
                });
            }
            Err(_) => self.set_reauth_required(),
        }
    }

    pub fn begin_oauth(&self) {
        self.inner.pending_oauth.lock().unwrap().cancel_active();
        self.update_status(|status| status.execution_state = ExecutionState::Connecting);
    }

    pub fn fail_oauth(&self) {
        self.inner.pending_oauth.lock().unwrap().cancel_active();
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
        let mut active = self.inner.active_prompt.lock().unwrap();
        if active.is_some() {
            return Err(AppError::busy());
        }

        let request_id = next_request_id();
        let run = self.inner.prompts.start(GatewayRequest {
            request_id: request_id.clone(),
            prompt,
            model,
        });
        let generation = run.generation;
        *active = Some(ActivePrompt {
            request_id: request_id.clone(),
            generation,
            cancel: run.cancel,
            sink,
            terminal_sent: false,
        });
        drop(active);
        self.update_status(|status| status.execution_state = ExecutionState::Prompting);

        let state = self.clone();
        let finish_request_id = request_id.clone();
        thread::spawn(move || {
            for envelope in run.receiver {
                state.forward_envelope(envelope);
            }
            state.finish_generation(&finish_request_id, generation);
        });
        Ok(request_id)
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
                request_id: active.request_id,
                generation: active.generation,
            });
        }
        self.update_status(|status| status.execution_state = ExecutionState::Idle);
        active.cancel.cancel();
        Ok(())
    }

    pub fn logout(&self) -> Result<(), AppError> {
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
                Ok(())
            }
            Err(error) => {
                self.set_reauth_required();
                Err(error)
            }
        }
    }

    pub(crate) fn complete_oauth(&self, tokens: TokenResponse) -> Result<(), AppError> {
        match self.inner.auth.store_oauth(tokens) {
            Ok(connected) => {
                self.set_connected(connected, PersistentState::Connected);
                Ok(())
            }
            Err(error) => {
                self.finish_oauth_failure();
                Err(error)
            }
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
        sink.send(envelope);
        if terminal {
            if let Some(code) = failure_code {
                self.apply_provider_failure(&code);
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
                status.account_id = None;
                status.expires_at_unix_seconds = None;
            }),
            "temporarily_unavailable" => self.update_status(|status| {
                status.persistent_state = PersistentState::TemporarilyUnavailable
            }),
            _ => {}
        }
    }

    fn set_connected(&self, connected: ConnectedAuth, persistent_state: PersistentState) {
        self.update_status(|status| {
            status.persistent_state = persistent_state;
            status.execution_state = ExecutionState::Idle;
            status.account_id = Some(connected.account_id);
            status.expires_at_unix_seconds = Some(connected.expires_at_unix_seconds);
        });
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
}

impl TokenExchanger for CompletingTokenExchanger {
    fn exchange_authorization_code(
        &self,
        form: crate::auth::oauth::TokenExchangeForm,
    ) -> Result<TokenResponse, AuthError> {
        let tokens = self.inner.exchange_authorization_code(form)?;
        self.state
            .complete_oauth(tokens.clone())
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

struct ProductionAuth {
    store: CredentialStore<WindowsCredentialManager>,
    lifecycle: ProductionLifecycle,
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
            oauth_validator: JwtValidator::new(UreqJsonHttpClient, SystemClock),
        }
    }

    fn gateway_credential(&self, forced: bool) -> Result<GatewayCredential, GatewayAuthError> {
        let outcome = if forced {
            self.lifecycle.force_refresh()
        } else {
            self.lifecycle.refresh_if_needed()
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
        let current = self.store.current().map_err(map_store_error)?;
        let Some(current) = current else {
            return Ok(RestoreResult::Disconnected);
        };
        match self.lifecycle.refresh_if_needed() {
            Ok(outcome) => Ok(RestoreResult::Connected(ConnectedAuth {
                account_id: outcome.account_id,
                expires_at_unix_seconds: outcome.expires_at_unix_seconds,
            })),
            Err(error) if error.code() == "temporarily_unavailable" => {
                Ok(RestoreResult::TemporarilyUnavailable(ConnectedAuth {
                    account_id: current.account_id,
                    expires_at_unix_seconds: current.expires_at_unix_seconds,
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
        self.store.store(record).map_err(map_store_error)?;
        Ok(ConnectedAuth {
            account_id: identity.account_id,
            expires_at_unix_seconds,
        })
    }

    fn logout(&self) -> Result<(), AppError> {
        self.store.logout().map_err(map_store_error)
    }
}

impl GatewayAuth for Arc<ProductionAuth> {
    fn refresh_if_needed(&self) -> Result<GatewayCredential, GatewayAuthError> {
        self.gateway_credential(false)
    }

    fn force_refresh(&self) -> Result<GatewayCredential, GatewayAuthError> {
        self.gateway_credential(true)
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
