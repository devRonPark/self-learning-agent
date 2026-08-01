use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const CODEX_ISSUER: &str = "https://auth.openai.com";
pub const CODEX_OPENID_DISCOVERY: &str = "https://auth.openai.com/.well-known/openid-configuration";
pub const CODEX_AUTHORIZE_ENDPOINT: &str = "https://auth.openai.com/oauth/authorize";
pub const CODEX_TOKEN_ENDPOINT: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_PUBLIC_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_SCOPE: &str =
    "openid profile email offline_access api.connectors.read api.connectors.invoke";
pub const CALLBACK_REDIRECT_URI: &str = "http://localhost:1455/auth/callback";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthErrorCode {
    CallbackPortInUse,
    OAuthStateMismatch,
    OAuthCancelled,
    TokenExchangeFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthError {
    pub code: AuthErrorCode,
    pub message: String,
}

impl AuthError {
    pub fn callback_port_in_use() -> Self {
        Self {
            code: AuthErrorCode::CallbackPortInUse,
            message: "OAuth callback port 1455 is in use. Close the other Self Learning Agent window or free port 1455, then retry.".to_string(),
        }
    }

    pub(crate) fn token_exchange_failed() -> Self {
        Self {
            code: AuthErrorCode::TokenExchangeFailed,
            message: "OAuth token exchange failed. Please retry the connection.".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenExchangeForm {
    pub grant_type: String,
    pub client_id: String,
    pub code: String,
    pub redirect_uri: String,
    pub code_verifier: String,
}

impl TokenExchangeForm {
    pub fn authorization_code(code: &str, code_verifier: &str) -> Self {
        Self {
            grant_type: "authorization_code".to_string(),
            client_id: CODEX_PUBLIC_CLIENT_ID.to_string(),
            code: code.to_string(),
            redirect_uri: CALLBACK_REDIRECT_URI.to_string(),
            code_verifier: code_verifier.to_string(),
        }
    }

    pub fn into_pairs(self) -> Vec<(String, String)> {
        vec![
            ("grant_type".to_string(), self.grant_type),
            ("client_id".to_string(), self.client_id),
            ("code".to_string(), self.code),
            ("redirect_uri".to_string(), self.redirect_uri),
            ("code_verifier".to_string(), self.code_verifier),
        ]
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TokenResponse {
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
}

pub trait TokenExchanger: Send + Sync {
    fn exchange_authorization_code(
        &self,
        form: TokenExchangeForm,
    ) -> Result<TokenResponse, AuthError>;
}

pub struct UreqTokenExchanger;

impl TokenExchanger for UreqTokenExchanger {
    fn exchange_authorization_code(
        &self,
        form: TokenExchangeForm,
    ) -> Result<TokenResponse, AuthError> {
        let pairs = form.into_pairs();
        let borrowed_pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();

        let response = ureq::post(CODEX_TOKEN_ENDPOINT)
            .set("Content-Type", "application/x-www-form-urlencoded")
            .send_form(&borrowed_pairs)
            .map_err(|_| AuthError::token_exchange_failed())?;

        let body = response
            .into_string()
            .map_err(|_| AuthError::token_exchange_failed())?;
        serde_json::from_str(&body).map_err(|_| AuthError::token_exchange_failed())
    }
}

pub trait BrowserOpener: Send + Sync {
    fn open_url(&self, url: &str) -> Result<(), AuthError>;
}

impl<F> BrowserOpener for F
where
    F: Fn(&str) -> Result<(), AuthError> + Send + Sync,
{
    fn open_url(&self, url: &str) -> Result<(), AuthError> {
        self(url)
    }
}

pub fn open_authorize_url(
    opener: &dyn BrowserOpener,
    attempt: &OAuthAttempt,
) -> Result<(), AuthError> {
    let url = attempt.authorize_url()?;
    opener.open_url(&url)
}

pub trait OAuthListenerHandle: Send {
    fn cancel(&self);
}

#[derive(Debug, Clone)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
}

impl PkcePair {
    pub fn generate() -> Self {
        let verifier = random_urlsafe(32);
        let challenge = pkce_s256_challenge(&verifier);
        Self {
            verifier,
            challenge,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OAuthAttempt {
    pub generation: u64,
    pub state: String,
    pub verifier: String,
    pub code_challenge: String,
}

impl OAuthAttempt {
    pub fn new(generation: u64) -> Self {
        let pkce = PkcePair::generate();
        Self {
            generation,
            state: random_urlsafe(32),
            verifier: pkce.verifier,
            code_challenge: pkce.challenge,
        }
    }

    #[cfg(test)]
    pub fn for_test(generation: u64, state: &str, verifier: &str) -> Self {
        Self {
            generation,
            state: state.to_string(),
            verifier: verifier.to_string(),
            code_challenge: pkce_s256_challenge(verifier),
        }
    }

    pub fn authorize_url(&self) -> Result<String, AuthError> {
        build_authorize_url(&self.state, &self.code_challenge)
    }
}

pub struct ActiveAttempt {
    attempt: OAuthAttempt,
    listener: Option<Box<dyn OAuthListenerHandle>>,
}

impl Drop for ActiveAttempt {
    fn drop(&mut self) {
        if let Some(listener) = &self.listener {
            listener.cancel();
        }
    }
}

#[derive(Default)]
pub struct PendingOAuth {
    active: Option<ActiveAttempt>,
    next_generation: u64,
}

impl PendingOAuth {
    pub fn replace_attempt(
        &mut self,
        mut attempt: OAuthAttempt,
        listener: Option<Box<dyn OAuthListenerHandle>>,
    ) {
        let _ = self.active.take();
        self.next_generation += 1;
        attempt.generation = self.next_generation;
        self.active = Some(ActiveAttempt { attempt, listener });
    }

    pub fn start_attempt(
        &mut self,
        listener: Option<Box<dyn OAuthListenerHandle>>,
    ) -> OAuthAttempt {
        let attempt = OAuthAttempt::new(self.next_generation + 1);
        self.replace_attempt(attempt.clone(), listener);
        attempt
    }

    pub fn handle_callback(
        &mut self,
        query: CallbackQuery,
        exchanger: &dyn TokenExchanger,
    ) -> CallbackHttpResponse {
        let Some(active) = self.active.take() else {
            return CallbackHttpResponse::bad_request("OAuth callback is no longer active.");
        };

        if query.oauth_error.is_some() {
            return CallbackHttpResponse::bad_request("OAuth was cancelled or denied.");
        }

        if query.state.as_deref() != Some(active.attempt.state.as_str()) {
            return CallbackHttpResponse::bad_request("OAuth state did not match.");
        }

        let Some(code) = query.code else {
            return CallbackHttpResponse::bad_request("OAuth callback is missing a code.");
        };

        let form = TokenExchangeForm::authorization_code(&code, &active.attempt.verifier);
        match exchanger.exchange_authorization_code(form) {
            Ok(_) => {
                CallbackHttpResponse::ok("OAuth connection complete. You can return to the app.")
            }
            Err(_) => CallbackHttpResponse::bad_request("OAuth token exchange failed."),
        }
    }

    pub fn has_active_attempt(&self) -> bool {
        self.active.is_some()
    }

    pub fn active_generation(&self) -> Option<u64> {
        self.active.as_ref().map(|active| active.attempt.generation)
    }

    pub fn next_generation(&self) -> u64 {
        self.next_generation.saturating_add(1)
    }

    pub fn cancel_active(&mut self) {
        let _ = self.active.take();
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub oauth_error: Option<String>,
}

impl CallbackQuery {
    pub fn from_params(params: std::collections::BTreeMap<String, String>) -> Self {
        Self {
            code: params.get("code").cloned(),
            state: params.get("state").cloned(),
            oauth_error: params.get("error").cloned(),
        }
    }

    #[cfg(test)]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        let params = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        Self::from_params(params)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackHttpResponse {
    pub status: u16,
    pub body: String,
}

impl CallbackHttpResponse {
    fn ok(message: &str) -> Self {
        Self {
            status: 200,
            body: message.to_string(),
        }
    }

    fn bad_request(message: &str) -> Self {
        Self {
            status: 400,
            body: message.to_string(),
        }
    }
}

pub fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

pub fn build_authorize_url(state: &str, code_challenge: &str) -> Result<String, AuthError> {
    let mut url = url::Url::parse(CODEX_AUTHORIZE_ENDPOINT).map_err(|_| AuthError {
        code: AuthErrorCode::TokenExchangeFailed,
        message: "OAuth authorize URL could not be built.".to_string(),
    })?;

    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CODEX_PUBLIC_CLIENT_ID)
        .append_pair("redirect_uri", CALLBACK_REDIRECT_URI)
        .append_pair("scope", CODEX_SCOPE)
        .append_pair("state", state)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("id_token_add_organizations", "true")
        .append_pair("codex_cli_simplified_flow", "true");

    Ok(url.to_string())
}

fn random_urlsafe(bytes_len: usize) -> String {
    let mut bytes = vec![0_u8; bytes_len];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn s256_challenge_matches_rfc7636_sample() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

        assert_eq!(
            pkce_s256_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn authorize_url_uses_fixed_codex_wire_and_redirect() {
        let url = build_authorize_url("state-123", "challenge-456").unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        let params: std::collections::BTreeMap<_, _> = parsed.query_pairs().into_owned().collect();

        assert_eq!(
            parsed.as_str().split('?').next().unwrap(),
            "https://auth.openai.com/oauth/authorize"
        );
        assert_eq!(params.get("response_type").unwrap(), "code");
        assert_eq!(params.get("client_id").unwrap(), CODEX_PUBLIC_CLIENT_ID);
        assert_eq!(params.get("redirect_uri").unwrap(), CALLBACK_REDIRECT_URI);
        assert_eq!(params.get("scope").unwrap(), CODEX_SCOPE);
        assert_eq!(params.get("state").unwrap(), "state-123");
        assert_eq!(params.get("code_challenge").unwrap(), "challenge-456");
        assert_eq!(params.get("code_challenge_method").unwrap(), "S256");
        assert_eq!(params.get("id_token_add_organizations").unwrap(), "true");
        assert_eq!(params.get("codex_cli_simplified_flow").unwrap(), "true");
        assert!(!params.contains_key("client_secret"));
    }

    #[test]
    fn authorization_code_form_uses_only_public_pkce_fields() {
        let form = TokenExchangeForm::authorization_code("code-1", "verifier-1");

        assert_eq!(
            form.into_pairs(),
            vec![
                ("grant_type".to_string(), "authorization_code".to_string()),
                ("client_id".to_string(), CODEX_PUBLIC_CLIENT_ID.to_string()),
                ("code".to_string(), "code-1".to_string()),
                (
                    "redirect_uri".to_string(),
                    CALLBACK_REDIRECT_URI.to_string()
                ),
                ("code_verifier".to_string(), "verifier-1".to_string()),
            ]
        );
    }

    #[test]
    fn state_mismatch_consumes_attempt_without_exchange() {
        let exchanger = RecordingExchanger::default();
        let mut pending = PendingOAuth::default();
        pending.replace_attempt(fixed_attempt("expected-state", "verifier"), None);

        let response = pending.handle_callback(
            CallbackQuery::from_pairs(&[("state", "wrong-state"), ("code", "code-1")]),
            &exchanger,
        );

        assert_eq!(response.status, 400);
        assert_eq!(exchanger.calls.load(Ordering::SeqCst), 0);
        assert!(!pending.has_active_attempt());
    }

    #[test]
    fn missing_code_consumes_attempt_without_exchange() {
        let exchanger = RecordingExchanger::default();
        let mut pending = PendingOAuth::default();
        pending.replace_attempt(fixed_attempt("state-1", "verifier"), None);

        let response = pending.handle_callback(
            CallbackQuery::from_pairs(&[("state", "state-1")]),
            &exchanger,
        );

        assert_eq!(response.status, 400);
        assert_eq!(exchanger.calls.load(Ordering::SeqCst), 0);
        assert!(!pending.has_active_attempt());
    }

    #[test]
    fn oauth_error_consumes_attempt_without_exchange() {
        let exchanger = RecordingExchanger::default();
        let mut pending = PendingOAuth::default();
        pending.replace_attempt(fixed_attempt("state-1", "verifier"), None);

        let response = pending.handle_callback(
            CallbackQuery::from_pairs(&[("state", "state-1"), ("error", "access_denied")]),
            &exchanger,
        );

        assert_eq!(response.status, 400);
        assert_eq!(exchanger.calls.load(Ordering::SeqCst), 0);
        assert!(!pending.has_active_attempt());
    }

    #[test]
    fn callback_is_single_use() {
        let exchanger = RecordingExchanger::default();
        let mut pending = PendingOAuth::default();
        pending.replace_attempt(fixed_attempt("state-1", "verifier-1"), None);

        let first = pending.handle_callback(
            CallbackQuery::from_pairs(&[("state", "state-1"), ("code", "code-1")]),
            &exchanger,
        );
        let second = pending.handle_callback(
            CallbackQuery::from_pairs(&[("state", "state-1"), ("code", "code-1")]),
            &exchanger,
        );

        assert_eq!(first.status, 200);
        assert_eq!(second.status, 400);
        assert_eq!(exchanger.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn new_attempt_cancels_previous_listener_and_replaces_state() {
        let cancelled = Arc::new(AtomicUsize::new(0));
        let previous = CountingListener {
            cancelled: cancelled.clone(),
        };
        let mut pending = PendingOAuth::default();

        pending.replace_attempt(
            fixed_attempt("old-state", "old-verifier"),
            Some(Box::new(previous)),
        );
        pending.replace_attempt(fixed_attempt("new-state", "new-verifier"), None);

        assert_eq!(cancelled.load(Ordering::SeqCst), 1);
        assert_eq!(pending.active_generation(), Some(2));
    }

    fn fixed_attempt(state: &str, verifier: &str) -> OAuthAttempt {
        OAuthAttempt::for_test(1, state, verifier)
    }

    #[derive(Default)]
    struct RecordingExchanger {
        calls: AtomicUsize,
    }

    impl TokenExchanger for RecordingExchanger {
        fn exchange_authorization_code(
            &self,
            form: TokenExchangeForm,
        ) -> Result<TokenResponse, AuthError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(form.code, "code-1");
            assert_eq!(form.code_verifier, "verifier-1");
            Ok(TokenResponse {
                id_token: "id".to_string(),
                access_token: "access".to_string(),
                refresh_token: "refresh".to_string(),
                expires_in: 3600,
            })
        }
    }

    struct CountingListener {
        cancelled: Arc<AtomicUsize>,
    }

    impl OAuthListenerHandle for CountingListener {
        fn cancel(&self) {
            self.cancelled.fetch_add(1, Ordering::SeqCst);
        }
    }
}
