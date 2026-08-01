use crate::config::SETTINGS;
use crate::{
    app_state::{AuditRecord, AuditSink, MetadataStore, PersistentState, ProviderMetadata},
    AppError,
};
use client::apis::{self, configuration::Configuration};
use client::models;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};

const INTERNAL_TOKEN_BYTES: usize = 48;

/// Execution-scoped secret used only for Tauri -> FastAPI IPC.
/// It is deliberately not serializable or printable.
pub(crate) struct InternalToken(String);

impl InternalToken {
    pub(crate) fn generate() -> Self {
        let mut bytes = [0u8; INTERNAL_TOKEN_BYTES];
        rand::thread_rng().fill_bytes(&mut bytes);
        let value =
            base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
        Self(value)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for InternalToken {
    fn drop(&mut self) {
        self.0.clear();
    }
}

impl std::fmt::Debug for InternalToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("InternalToken([redacted])")
    }
}

#[derive(Clone)]
pub(crate) struct BackendClient {
    configuration: Arc<RwLock<Configuration>>,
    token: Arc<InternalToken>,
}

/// Synchronous adapter used by the Rust-owned credential lifecycle. It keeps
/// provider metadata on the sidecar boundary and never handles credentials.
pub(crate) struct BackendMetadataStore {
    client: BackendClient,
}

pub(crate) struct BackendAuditSink {
    client: BackendClient,
}

impl BackendAuditSink {
    pub(crate) fn new(client: BackendClient) -> Self {
        Self { client }
    }
}

impl AuditSink for BackendAuditSink {
    fn record(&self, event: AuditRecord) {
        let client = self.client.clone();
        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Runtime::new() {
                Ok(runtime) => runtime,
                Err(_) => return,
            };
            let _ = runtime.block_on(client.create_audit_event(models::AuditEventCreate {
                event_id: event.event_id,
                request_id: event.request_id.map(Some),
                sequence: event.sequence.map(Some),
                retry_count: event.retry_count.map(Some),
                event_type: event.event_type,
                provider_type: event.provider_type.map(Some),
                account_id: event.account_id.map(Some),
                connection_status: event.connection_status.map(Some),
                outcome: event.outcome.map(Some),
                error_code: event.error_code.map(Some),
                occurred_at: event.occurred_at.map(Some),
            }));
        });
    }
}

impl BackendMetadataStore {
    pub(crate) fn new(client: BackendClient) -> Self {
        Self { client }
    }
}

impl MetadataStore for BackendMetadataStore {
    fn get(&self, provider_type: &str) -> Result<Option<ProviderMetadata>, AppError> {
        let runtime = tokio::runtime::Runtime::new()
            .map_err(|_| AppError::from_code("sidecar_unavailable"))?;
        match runtime.block_on(self.client.get_provider_account(provider_type)) {
            Ok(value) => Ok(Some(ProviderMetadata {
                provider_type: value.provider_type,
                account_id: value.account_id.flatten(),
                connection_status: parse_persistent_state(value.connection_status.as_deref()),
                expires_at_unix_seconds: None,
                last_error_code: value.last_error_code.flatten(),
            })),
            Err(error) if error.code == "not_found" => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn put(&self, metadata: ProviderMetadata) -> Result<(), AppError> {
        let runtime = tokio::runtime::Runtime::new()
            .map_err(|_| AppError::from_code("sidecar_unavailable"))?;
        runtime
            .block_on(
                self.client.put_provider_account(
                    &metadata.provider_type,
                    models::ModelProviderAccountUpdate {
                        account_id: Some(metadata.account_id),
                        display_name: None,
                        connection_status: Some(
                            match metadata.connection_status {
                                PersistentState::Disconnected => "disconnected",
                                PersistentState::Connected => "connected",
                                PersistentState::TemporarilyUnavailable => {
                                    "temporarily_unavailable"
                                }
                                PersistentState::ReauthRequired => "reauth_required",
                            }
                            .to_string(),
                        ),
                        expires_at: None,
                        last_verified_at: None,
                        last_error_code: Some(metadata.last_error_code),
                        last_error_at: None,
                    },
                ),
            )
            .map(|_| ())
    }
}

fn parse_persistent_state(value: Option<&str>) -> PersistentState {
    match value {
        Some("connected") => PersistentState::Connected,
        Some("temporarily_unavailable") => PersistentState::TemporarilyUnavailable,
        Some("reauth_required") => PersistentState::ReauthRequired,
        _ => PersistentState::Disconnected,
    }
}

impl BackendClient {
    pub(crate) fn new(token: Arc<InternalToken>) -> Self {
        Self::with_base_path(token, SETTINGS.backend_url())
    }

    fn with_base_path(token: Arc<InternalToken>, base_path: String) -> Self {
        let mut configuration = Configuration::new();
        configuration.base_path = base_path;
        Self {
            configuration: Arc::new(RwLock::new(configuration)),
            token,
        }
    }

    pub(crate) fn set_base_path(&self, base_path: String) {
        self.configuration
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .base_path = base_path;
    }

    pub(crate) async fn get_provider_account(
        &self,
        provider_type: &str,
    ) -> Result<models::ModelProviderAccountPublic, AppError> {
        let configuration = self
            .configuration
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        apis::provider_accounts_api::get_provider_account_api_v1_provider_accounts_provider_type_get(
            &configuration,
            provider_type,
            None,
            Some(self.token.as_str()),
            None,
            Some("provider-accounts:read"),
        )
        .await
        .map_err(map_client_error)
    }

    pub(crate) async fn put_provider_account(
        &self,
        provider_type: &str,
        update: models::ModelProviderAccountUpdate,
    ) -> Result<models::ModelProviderAccountPublic, AppError> {
        let configuration = self
            .configuration
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        apis::provider_accounts_api::put_provider_account_api_v1_provider_accounts_provider_type_put(
            &configuration,
            provider_type,
            update,
            None,
            Some(self.token.as_str()),
            None,
            Some("provider-accounts:write"),
        )
        .await
        .map_err(map_client_error)
    }

    pub(crate) async fn create_audit_event(
        &self,
        event: models::AuditEventCreate,
    ) -> Result<models::AuditEventPublic, AppError> {
        let configuration = self
            .configuration
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        apis::audit_events_api::create_audit_event_api_v1_audit_events_post(
            &configuration,
            event,
            None,
            Some(self.token.as_str()),
            None,
            Some("audit-events:write"),
        )
        .await
        .map_err(map_client_error)
    }
}

fn map_client_error<T>(error: apis::Error<T>) -> AppError {
    match error {
        apis::Error::ResponseError(response) if response.status.as_u16() == 401 => {
            AppError::from_code("backend_unauthorized")
        }
        apis::Error::ResponseError(response) if response.status.as_u16() == 403 => {
            AppError::from_code("backend_forbidden")
        }
        apis::Error::ResponseError(response) if response.status.as_u16() == 404 => {
            AppError::from_code("not_found")
        }
        _ => AppError::from_code("sidecar_unavailable"),
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ProviderAccountUpdateRequest {
    pub account_id: Option<Option<String>>,
    pub display_name: Option<Option<String>>,
    pub connection_status: Option<String>,
    pub expires_at: Option<Option<String>>,
    pub last_verified_at: Option<Option<String>>,
    pub last_error_code: Option<Option<String>>,
    pub last_error_at: Option<Option<String>>,
}

impl From<ProviderAccountUpdateRequest> for models::ModelProviderAccountUpdate {
    fn from(value: ProviderAccountUpdateRequest) -> Self {
        Self {
            account_id: value.account_id,
            display_name: value.display_name,
            connection_status: value.connection_status,
            expires_at: value.expires_at,
            last_verified_at: value.last_verified_at,
            last_error_code: value.last_error_code,
            last_error_at: value.last_error_at,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AuditEventRequest {
    pub event_id: String,
    pub request_id: Option<Option<String>>,
    pub sequence: Option<Option<i32>>,
    pub retry_count: Option<Option<i32>>,
    pub event_type: String,
    pub provider_type: Option<Option<String>>,
    pub account_id: Option<Option<String>>,
    pub connection_status: Option<Option<String>>,
    pub outcome: Option<Option<String>>,
    pub error_code: Option<Option<String>>,
    pub occurred_at: Option<Option<String>>,
}

impl From<AuditEventRequest> for models::AuditEventCreate {
    fn from(value: AuditEventRequest) -> Self {
        Self {
            event_id: value.event_id,
            request_id: value.request_id,
            sequence: value.sequence,
            retry_count: value.retry_count,
            event_type: value.event_type,
            provider_type: value.provider_type,
            account_id: value.account_id,
            connection_status: value.connection_status,
            outcome: value.outcome,
            error_code: value.error_code,
            occurred_at: value.occurred_at,
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Serialize)]
pub(crate) struct SidecarEnvironment {
    pub data_dir: String,
    pub host: String,
    pub port: String,
}

#[allow(dead_code)]
pub(crate) fn sidecar_environment(
    data_dir: &std::path::Path,
    token: &InternalToken,
) -> std::collections::HashMap<String, String> {
    let mut env = std::collections::HashMap::new();
    env.insert("DATA_DIR".into(), data_dir.to_string_lossy().to_string());
    env.insert("HOST".into(), SETTINGS.host.clone());
    env.insert("PORT".into(), SETTINGS.port.to_string());
    env.insert("INTERNAL_AUTH_TOKEN".into(), token.as_str().to_owned());
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::Request, routing::any, Json, Router};
    use serde_json::json;
    use std::sync::Mutex;

    #[test]
    fn token_is_long_random_and_debug_redacted() {
        let first = InternalToken::generate();
        let second = InternalToken::generate();
        assert!(first.as_str().len() >= 64);
        assert_ne!(first.as_str(), second.as_str());
        assert!(!format!("{first:?}").contains(first.as_str()));
    }

    #[test]
    fn sidecar_environment_contains_execution_token_without_public_exposure() {
        let token = InternalToken::generate();
        let env = sidecar_environment(std::path::Path::new("C:\\data"), &token);
        assert_eq!(
            env.get("INTERNAL_AUTH_TOKEN"),
            Some(&token.as_str().to_owned())
        );
        let public = serde_json::to_string(&SidecarEnvironment {
            data_dir: env["DATA_DIR"].clone(),
            host: env["HOST"].clone(),
            port: env["PORT"].clone(),
        })
        .unwrap();
        assert!(!public.contains(token.as_str()));
    }

    #[tokio::test]
    async fn provider_request_sends_separate_internal_token_and_capability_headers() {
        let received = Arc::new(Mutex::new(None::<(String, String)>));
        let received_for_handler = Arc::clone(&received);
        let app = Router::new().fallback(any(move |request: Request<axum::body::Body>| {
            let received = Arc::clone(&received_for_handler);
            async move {
                let token = request
                    .headers()
                    .get("x-internal-token")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                let capability = request
                    .headers()
                    .get("x-internal-capability")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                *received.lock().unwrap() = Some((token, capability));
                Json(json!({
                    "provider_type": "chatgpt",
                    "connection_status": "connected",
                    "id": "00000000-0000-0000-0000-000000000001",
                    "created_at": "2026-01-01T00:00:00Z",
                    "updated_at": "2026-01-01T00:00:00Z"
                }))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let token = Arc::new(InternalToken::generate());
        let client = BackendClient::with_base_path(token.clone(), "http://127.0.0.1:1".to_string());
        client.set_base_path(format!("http://{address}"));
        client.get_provider_account("chatgpt").await.unwrap();
        server.abort();

        let headers = received.lock().unwrap().clone().unwrap();
        assert_eq!(headers.0, token.as_str());
        assert_eq!(headers.1, "provider-accounts:read");
    }
}
