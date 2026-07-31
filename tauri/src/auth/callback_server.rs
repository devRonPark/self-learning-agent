use crate::auth::oauth::{
    AuthError, CallbackQuery, OAuthListenerHandle, PendingOAuth, TokenExchanger,
};
use crate::auth::ownership::{try_reclaim_existing_listener, OwnershipDecision};
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
    Router,
};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub const CALLBACK_PORT: u16 = 1455;
pub const CALLBACK_PATH: &str = "/auth/callback";

#[derive(Clone)]
struct CallbackState {
    pending: Arc<Mutex<PendingOAuth>>,
    exchanger: Arc<dyn TokenExchanger>,
    on_failure: Arc<dyn Fn() + Send + Sync>,
}

pub struct LoopbackCallbackListener {
    tasks: Vec<JoinHandle<()>>,
}

impl OAuthListenerHandle for LoopbackCallbackListener {
    fn cancel(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Drop for LoopbackCallbackListener {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl LoopbackCallbackListener {
    pub async fn bind(
        pending: Arc<Mutex<PendingOAuth>>,
        exchanger: Arc<dyn TokenExchanger>,
        generation: u64,
        on_failure: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, AuthError> {
        match bind_both(pending.clone(), exchanger.clone(), Arc::clone(&on_failure)).await {
            Ok(listener) => Ok(listener),
            Err(_)
                if try_reclaim_existing_listener(generation)
                    == OwnershipDecision::CancelAndRebind =>
            {
                bind_both(pending, exchanger, on_failure).await
            }
            Err(err) => Err(err),
        }
    }
}

async fn bind_both(
    pending: Arc<Mutex<PendingOAuth>>,
    exchanger: Arc<dyn TokenExchanger>,
    on_failure: Arc<dyn Fn() + Send + Sync>,
) -> Result<LoopbackCallbackListener, AuthError> {
    let mut listeners = Vec::new();
    for address in callback_bind_addresses() {
        let listener = TcpListener::bind(address)
            .await
            .map_err(|_| AuthError::callback_port_in_use())?;
        listeners.push(listener);
    }

    let state = CallbackState {
        pending,
        exchanger,
        on_failure,
    };
    let tasks = listeners
        .into_iter()
        .map(|listener| {
            let app = Router::new()
                .route(CALLBACK_PATH, get(callback_handler))
                .with_state(state.clone());

            tokio::spawn(async move {
                if let Err(error) = axum::serve(listener, app).await {
                    log::debug!("OAuth callback server stopped: {}", error);
                }
            })
        })
        .collect();

    Ok(LoopbackCallbackListener { tasks })
}

async fn callback_handler(
    State(state): State<CallbackState>,
    Query(params): Query<BTreeMap<String, String>>,
) -> impl IntoResponse {
    let response = process_callback(&state, CallbackQuery::from_params(params));
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_REQUEST);
    (status, response.body)
}

fn process_callback(
    state: &CallbackState,
    query: CallbackQuery,
) -> crate::auth::oauth::CallbackHttpResponse {
    let (response, consumed_attempt) = {
        let mut pending = state
            .pending
            .lock()
            .expect("OAuth callback state mutex poisoned");
        let consumed_attempt = pending.has_active_attempt();
        let response = pending.handle_callback(query, state.exchanger.as_ref());
        (response, consumed_attempt)
    };
    if consumed_attempt && response.status != StatusCode::OK.as_u16() {
        (state.on_failure)();
    }
    response
}

pub fn callback_bind_addresses() -> Vec<SocketAddr> {
    vec![
        SocketAddr::from((Ipv4Addr::LOCALHOST, CALLBACK_PORT)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, CALLBACK_PORT)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::oauth::{OAuthAttempt, TokenExchangeForm, TokenResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn loopback_addresses_are_fixed_to_ipv4_and_ipv6_port_1455() {
        assert_eq!(
            callback_bind_addresses(),
            vec![
                "127.0.0.1:1455".parse().unwrap(),
                "[::1]:1455".parse().unwrap()
            ]
        );
        assert_eq!(
            crate::auth::oauth::CALLBACK_REDIRECT_URI,
            "http://localhost:1455/auth/callback"
        );
    }

    #[test]
    fn every_consumed_callback_failure_notifies_the_app_state() {
        let failures = Arc::new(AtomicUsize::new(0));
        let cases = [
            CallbackQuery::from_pairs(&[("state", "state-1"), ("error", "access_denied")]),
            CallbackQuery::from_pairs(&[("state", "wrong-state"), ("code", "code-1")]),
            CallbackQuery::from_pairs(&[("state", "state-1")]),
            CallbackQuery::from_pairs(&[("state", "state-1"), ("code", "code-1")]),
        ];

        for query in cases {
            let pending = Arc::new(Mutex::new(PendingOAuth::default()));
            pending
                .lock()
                .unwrap()
                .replace_attempt(OAuthAttempt::for_test(1, "state-1", "verifier-1"), None);
            let failure_counter = Arc::clone(&failures);
            let state = CallbackState {
                pending,
                exchanger: Arc::new(FailingExchanger),
                on_failure: Arc::new(move || {
                    failure_counter.fetch_add(1, Ordering::SeqCst);
                }),
            };

            assert_eq!(process_callback(&state, query).status, 400);
        }

        assert_eq!(failures.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn successful_callback_does_not_notify_failure() {
        let failures = Arc::new(AtomicUsize::new(0));
        let pending = Arc::new(Mutex::new(PendingOAuth::default()));
        pending
            .lock()
            .unwrap()
            .replace_attempt(OAuthAttempt::for_test(1, "state-1", "verifier-1"), None);
        let failure_counter = Arc::clone(&failures);
        let state = CallbackState {
            pending,
            exchanger: Arc::new(SuccessfulExchanger),
            on_failure: Arc::new(move || {
                failure_counter.fetch_add(1, Ordering::SeqCst);
            }),
        };

        let response = process_callback(
            &state,
            CallbackQuery::from_pairs(&[("state", "state-1"), ("code", "code-1")]),
        );

        assert_eq!(response.status, 200);
        assert_eq!(failures.load(Ordering::SeqCst), 0);
    }

    struct FailingExchanger;

    impl TokenExchanger for FailingExchanger {
        fn exchange_authorization_code(
            &self,
            _form: TokenExchangeForm,
        ) -> Result<TokenResponse, AuthError> {
            Err(AuthError::token_exchange_failed())
        }
    }

    struct SuccessfulExchanger;

    impl TokenExchanger for SuccessfulExchanger {
        fn exchange_authorization_code(
            &self,
            _form: TokenExchangeForm,
        ) -> Result<TokenResponse, AuthError> {
            Ok(TokenResponse {
                id_token: "test-id".to_string(),
                access_token: "test-access".to_string(),
                refresh_token: "test-refresh".to_string(),
                expires_in: 3600,
            })
        }
    }
}
