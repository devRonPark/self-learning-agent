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
    ) -> Result<Self, AuthError> {
        match bind_both(pending.clone(), exchanger.clone()).await {
            Ok(listener) => Ok(listener),
            Err(_) if try_reclaim_existing_listener(generation) == OwnershipDecision::CancelAndRebind => {
                bind_both(pending, exchanger).await
            }
            Err(err) => Err(err),
        }
    }
}

async fn bind_both(
    pending: Arc<Mutex<PendingOAuth>>,
    exchanger: Arc<dyn TokenExchanger>,
) -> Result<LoopbackCallbackListener, AuthError> {
    let mut listeners = Vec::new();
    for address in callback_bind_addresses() {
        let listener = TcpListener::bind(address)
            .await
            .map_err(|_| AuthError::callback_port_in_use())?;
        listeners.push(listener);
    }

    let state = CallbackState { pending, exchanger };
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
    let response = state
        .pending
        .lock()
        .expect("OAuth callback state mutex poisoned")
        .handle_callback(CallbackQuery::from_params(params), state.exchanger.as_ref());
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_REQUEST);
    (status, response.body)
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

    #[test]
    fn loopback_addresses_are_fixed_to_ipv4_and_ipv6_port_1455() {
        assert_eq!(
            callback_bind_addresses(),
            vec!["127.0.0.1:1455".parse().unwrap(), "[::1]:1455".parse().unwrap()]
        );
        assert_eq!(crate::auth::oauth::CALLBACK_REDIRECT_URI, "http://localhost:1455/auth/callback");
    }
}
