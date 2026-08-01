use crate::auth::{
    credential_store::{
        CredentialBackend, CredentialRecord, CredentialStore, CredentialStoreError,
    },
    jwt::{Clock, IdTokenValidator},
    oauth::{CODEX_PUBLIC_CLIENT_ID, CODEX_TOKEN_ENDPOINT},
    probe::{AuthProbe, ProbeFailure},
};
use serde::Deserialize;
use serde_json::Value;
use std::{fmt, sync::Mutex};

pub const PROACTIVE_REFRESH_SECONDS: i64 = 120;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshFailure {
    Transient,
    PermanentAuth,
}

pub trait RefreshHttpClient: Send + Sync {
    fn refresh(&self, refresh_token: &str) -> Result<Value, RefreshFailure>;
}

pub trait RefreshObserver: Send + Sync {
    fn started(&self);
    fn finished(&self);
    fn succeeded(&self) {}
    fn failed(&self, _error_code: &str) {}
}

pub struct UreqRefreshHttpClient;

impl RefreshHttpClient for UreqRefreshHttpClient {
    fn refresh(&self, refresh_token: &str) -> Result<Value, RefreshFailure> {
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", CODEX_PUBLIC_CLIENT_ID),
            ("refresh_token", refresh_token),
        ];
        let response = match ureq::AgentBuilder::new()
            .redirects(0)
            .build()
            .post(CODEX_TOKEN_ENDPOINT)
            .set("Content-Type", "application/x-www-form-urlencoded")
            .send_form(&form)
        {
            Ok(response) => response,
            Err(ureq::Error::Transport(_)) => return Err(RefreshFailure::Transient),
            Err(ureq::Error::Status(status, response)) => {
                let body = response.into_string().unwrap_or_default();
                return Err(classify_http_failure(status, &body));
            }
        };
        let body = response
            .into_string()
            .map_err(|_| RefreshFailure::Transient)?;
        serde_json::from_str(&body).map_err(|_| RefreshFailure::Transient)
    }
}

fn classify_http_failure(status: u16, body: &str) -> RefreshFailure {
    let error = serde_json::from_str::<Value>(body).ok().and_then(|body| {
        body.get("error")
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    if matches!(
        error.as_deref(),
        Some("invalid_grant" | "invalid_client" | "unauthorized_client")
    ) {
        return RefreshFailure::PermanentAuth;
    }
    if status == 429 || status >= 500 {
        return RefreshFailure::Transient;
    }
    if matches!(status, 401 | 403) {
        RefreshFailure::PermanentAuth
    } else {
        RefreshFailure::Transient
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LifecycleError {
    code: &'static str,
}

impl LifecycleError {
    fn new(code: &'static str) -> Self {
        Self { code }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for LifecycleError {}

#[derive(Clone, Eq, PartialEq)]
pub struct RefreshOutcome {
    pub refreshed: bool,
    pub account_id: String,
    pub expires_at_unix_seconds: i64,
    pub(crate) access_token: String,
    pub(crate) generation: u64,
}

impl fmt::Debug for RefreshOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshOutcome")
            .field("refreshed", &self.refreshed)
            .field("account_id", &self.account_id)
            .field("expires_at_unix_seconds", &self.expires_at_unix_seconds)
            .field("generation", &self.generation)
            .finish()
    }
}

#[derive(Debug)]
pub enum RestoreOutcome {
    Disconnected,
    Connected(RefreshOutcome),
    TemporarilyUnavailable(RefreshOutcome),
}

pub struct TokenLifecycle<B, R, V, C> {
    store: CredentialStore<B>,
    refresh_http: R,
    validator: V,
    clock: C,
    refresh_lock: Mutex<()>,
}

impl<B, R, V, C> TokenLifecycle<B, R, V, C> {
    pub fn new(store: CredentialStore<B>, refresh_http: R, validator: V, clock: C) -> Self {
        Self {
            store,
            refresh_http,
            validator,
            clock,
            refresh_lock: Mutex::new(()),
        }
    }
}

impl<B, R, V, C> TokenLifecycle<B, R, V, C>
where
    B: CredentialBackend,
    R: RefreshHttpClient,
    V: IdTokenValidator,
    C: Clock,
{
    pub fn refresh_if_needed(&self) -> Result<RefreshOutcome, LifecycleError> {
        self.refresh_with_observer(false, None)
    }

    pub fn force_refresh(&self) -> Result<RefreshOutcome, LifecycleError> {
        self.refresh_with_observer(true, None)
    }

    pub fn restore(&self, probe: &dyn AuthProbe) -> Result<RestoreOutcome, LifecycleError> {
        self.restore_with_observer(probe, None)
    }

    pub fn restore_with_observer(
        &self,
        probe: &dyn AuthProbe,
        observer: Option<&dyn RefreshObserver>,
    ) -> Result<RestoreOutcome, LifecycleError> {
        let current = match self.store.current() {
            Ok(Some(record)) => record,
            Ok(None) => return Ok(RestoreOutcome::Disconnected),
            Err(CredentialStoreError::Corrupt | CredentialStoreError::ReadFailed) => {
                return self.delete_for_reauth()
            }
            Err(error) => return Err(map_store_error(error)),
        };
        if current.provider_type != "chatgpt" {
            return Err(LifecycleError::new("reauth_required"));
        }

        let refreshed = match self.refresh_with_observer(false, observer) {
            Ok(outcome) => outcome,
            Err(error) if error.code() == "temporarily_unavailable" => {
                return Ok(RestoreOutcome::TemporarilyUnavailable(outcome(
                    current, false,
                )))
            }
            Err(error) => return Err(error),
        };

        match probe.probe(&refreshed.access_token, &refreshed.account_id) {
            Ok(()) => Ok(RestoreOutcome::Connected(refreshed)),
            Err(ProbeFailure::Transient) => Ok(RestoreOutcome::TemporarilyUnavailable(refreshed)),
            Err(ProbeFailure::Unauthorized) => self.delete_for_reauth(),
        }
    }

    pub fn refresh_if_needed_with_observer(
        &self,
        observer: &dyn RefreshObserver,
    ) -> Result<RefreshOutcome, LifecycleError> {
        self.refresh_with_observer(false, Some(observer))
    }

    pub fn force_refresh_with_observer(
        &self,
        observer: &dyn RefreshObserver,
    ) -> Result<RefreshOutcome, LifecycleError> {
        self.refresh_with_observer(true, Some(observer))
    }

    /// Replace an account using the non-transactional Credential Manager safely.
    /// The caller owns metadata persistence and supplies the current operation generation.
    pub fn replace_with_probe(
        &self,
        pending: CredentialRecord,
        probe: &dyn AuthProbe,
        generation: u64,
        is_current: impl Fn() -> bool,
    ) -> Result<RefreshOutcome, LifecycleError> {
        self.store
            .stage_pending(&pending)
            .map_err(map_store_error)?;
        let probe_result = probe.probe(&pending.access_token, &pending.account_id);
        if !is_current() {
            let _ = self
                .store
                .delete_slot(crate::auth::credential_store::CredentialSlot::Pending);
            return Err(LifecycleError::new("oauth_cancelled"));
        }
        match probe_result {
            Ok(()) => {}
            Err(ProbeFailure::Transient) => {
                let _ = self
                    .store
                    .delete_slot(crate::auth::credential_store::CredentialSlot::Pending);
                return Err(LifecycleError::new("temporarily_unavailable"));
            }
            Err(ProbeFailure::Unauthorized) => {
                let _ = self
                    .store
                    .delete_slot(crate::auth::credential_store::CredentialSlot::Pending);
                return Err(LifecycleError::new("reauth_required"));
            }
        }
        if !is_current() || generation == 0 {
            let _ = self
                .store
                .delete_slot(crate::auth::credential_store::CredentialSlot::Pending);
            return Err(LifecycleError::new("oauth_cancelled"));
        }
        self.store.backup_active().map_err(map_store_error)?;
        if let Err(error) = self.store.activate_pending() {
            let _ = self.store.rollback_replacement();
            return Err(map_store_error(error));
        }
        Ok(outcome(pending, true))
    }

    fn refresh_with_observer(
        &self,
        forced: bool,
        observer: Option<&dyn RefreshObserver>,
    ) -> Result<RefreshOutcome, LifecycleError> {
        let observed = self.current_or_reauth()?;
        let now = self.clock.now_unix_seconds();
        if !forced && !needs_refresh(&observed, now) {
            return Ok(outcome(observed, false));
        }

        let _guard = self
            .refresh_lock
            .lock()
            .map_err(|_| LifecycleError::new("temporarily_unavailable"))?;
        let current = self.current_or_reauth()?;
        if current.generation != observed.generation {
            return Ok(outcome(current, true));
        }
        let now = self.clock.now_unix_seconds();
        if !forced && !needs_refresh(&current, now) {
            return Ok(outcome(current, false));
        }

        if let Some(observer) = observer {
            observer.started();
        }
        let result = self.refresh_credential(&current, now);
        if let Some(observer) = observer {
            match &result {
                Ok(_) => observer.succeeded(),
                Err(error) => observer.failed(error.code()),
            }
            observer.finished();
        }
        result
    }

    fn refresh_credential(
        &self,
        current: &CredentialRecord,
        now: i64,
    ) -> Result<RefreshOutcome, LifecycleError> {
        let response = match self.refresh_http.refresh(&current.refresh_token) {
            Ok(response) => response,
            Err(RefreshFailure::Transient) => {
                return Err(LifecycleError::new("temporarily_unavailable"));
            }
            Err(RefreshFailure::PermanentAuth) => return self.delete_for_reauth(),
        };
        let response = parse_refresh_response(response)?;
        let account_id = match response.id_token {
            Some(id_token) => {
                let validated = self
                    .validator
                    .validate_id_token(&id_token)
                    .map_err(|_| LifecycleError::new("jwt_invalid"))?;
                if validated.account_id != current.account_id {
                    return Err(LifecycleError::new("jwt_invalid"));
                }
                validated.account_id
            }
            None => current.account_id.clone(),
        };
        let expires_in = i64::try_from(response.expires_in)
            .map_err(|_| LifecycleError::new("temporarily_unavailable"))?;
        let expires_at = now
            .checked_add(expires_in)
            .ok_or_else(|| LifecycleError::new("temporarily_unavailable"))?;
        let rotated = CredentialRecord::new(
            current
                .generation
                .checked_add(1)
                .ok_or_else(|| LifecycleError::new("credential_store_corrupt"))?,
            response.access_token,
            response.refresh_token,
            account_id,
            expires_at,
        )
        .map_err(map_store_error)?;
        self.store.store(rotated.clone()).map_err(map_store_error)?;
        Ok(outcome(rotated, true))
    }

    fn current_or_reauth(&self) -> Result<CredentialRecord, LifecycleError> {
        match self.store.current() {
            Ok(Some(record)) if record.provider_type == "chatgpt" => Ok(record),
            Ok(Some(_)) => Err(LifecycleError::new("reauth_required")),
            Ok(None) => Err(LifecycleError::new("reauth_required")),
            Err(CredentialStoreError::Corrupt | CredentialStoreError::ReadFailed) => {
                self.delete_for_reauth()
            }
            Err(error) => Err(map_store_error(error)),
        }
    }

    fn delete_for_reauth<T>(&self) -> Result<T, LifecycleError> {
        match self.store.logout() {
            Ok(()) => Err(LifecycleError::new("reauth_required")),
            Err(_) => Err(LifecycleError::new("credential_delete_failed")),
        }
    }
}

#[derive(Deserialize)]
struct RefreshResponse {
    access_token: String,
    refresh_token: String,
    expires_in: u64,
    id_token: Option<String>,
}

fn parse_refresh_response(value: Value) -> Result<RefreshResponse, LifecycleError> {
    let response: RefreshResponse = serde_json::from_value(value)
        .map_err(|_| LifecycleError::new("temporarily_unavailable"))?;
    if response.access_token.is_empty()
        || response.refresh_token.is_empty()
        || response.expires_in == 0
        || response.id_token.as_deref() == Some("")
    {
        return Err(LifecycleError::new("temporarily_unavailable"));
    }
    Ok(response)
}

fn needs_refresh(record: &CredentialRecord, now: i64) -> bool {
    record.expires_at_unix_seconds <= now.saturating_add(PROACTIVE_REFRESH_SECONDS)
}

fn outcome(record: CredentialRecord, refreshed: bool) -> RefreshOutcome {
    RefreshOutcome {
        refreshed,
        account_id: record.account_id,
        expires_at_unix_seconds: record.expires_at_unix_seconds,
        access_token: record.access_token,
        generation: record.generation,
    }
}

fn map_store_error(error: CredentialStoreError) -> LifecycleError {
    LifecycleError::new(error.code())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{
        credential_store::{CredentialBackend, CredentialSlot},
        jwt::{JwtError, ValidatedIdentity},
    };
    use serde_json::{json, Value};
    use std::{
        collections::{HashMap, VecDeque},
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc, Mutex,
        },
        thread,
        time::Duration,
    };

    const NOW: i64 = 2_000_000_000;

    #[derive(Clone, Default)]
    struct FakeBackend {
        slots: Arc<Mutex<HashMap<CredentialSlot, Vec<u8>>>>,
        fail_delete: Arc<Mutex<bool>>,
        fail_reads: Arc<Mutex<usize>>,
    }

    impl FakeBackend {
        fn fail_deletion(&self) {
            *self.fail_delete.lock().unwrap() = true;
        }

        fn put_raw(&self, slot: CredentialSlot, bytes: Vec<u8>) {
            self.slots.lock().unwrap().insert(slot, bytes);
        }

        fn fail_next_read(&self) {
            *self.fail_reads.lock().unwrap() = 1;
        }

        fn fail_reads(&self, count: usize) {
            *self.fail_reads.lock().unwrap() = count;
        }
    }

    impl CredentialBackend for FakeBackend {
        fn read(&self, slot: CredentialSlot) -> Result<Option<Vec<u8>>, CredentialStoreError> {
            let fail = {
                let mut fail_reads = self.fail_reads.lock().unwrap();
                let fail = *fail_reads > 0;
                *fail_reads = fail_reads.saturating_sub(1);
                fail
            };
            if fail {
                return Err(CredentialStoreError::ReadFailed);
            }
            Ok(self.slots.lock().unwrap().get(&slot).cloned())
        }

        fn write(&self, slot: CredentialSlot, secret: &[u8]) -> Result<(), CredentialStoreError> {
            self.slots.lock().unwrap().insert(slot, secret.to_vec());
            Ok(())
        }

        fn delete(&self, slot: CredentialSlot) -> Result<(), CredentialStoreError> {
            if *self.fail_delete.lock().unwrap() {
                return Err(CredentialStoreError::DeleteFailed {
                    credential_may_remain: true,
                });
            }
            self.slots.lock().unwrap().remove(&slot);
            Ok(())
        }
    }

    struct FakeRefreshHttp {
        responses: Mutex<VecDeque<Result<Value, RefreshFailure>>>,
        calls: AtomicUsize,
        delay: Duration,
    }

    impl FakeRefreshHttp {
        fn new(responses: Vec<Result<Value, RefreshFailure>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                calls: AtomicUsize::new(0),
                delay: Duration::ZERO,
            }
        }

        fn delayed(response: Result<Value, RefreshFailure>) -> Self {
            Self {
                responses: Mutex::new(vec![response].into()),
                calls: AtomicUsize::new(0),
                delay: Duration::from_millis(40),
            }
        }
    }

    impl RefreshHttpClient for FakeRefreshHttp {
        fn refresh(&self, _refresh_token: &str) -> Result<Value, RefreshFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            thread::sleep(self.delay);
            self.responses.lock().unwrap().pop_front().unwrap()
        }
    }

    #[derive(Default)]
    struct FakeValidator {
        calls: AtomicUsize,
    }

    impl IdTokenValidator for FakeValidator {
        fn validate_id_token(&self, token: &str) -> Result<ValidatedIdentity, JwtError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if token == "valid-id-token" {
                Ok(ValidatedIdentity {
                    account_id: "acct_123".to_string(),
                })
            } else {
                Err(JwtError::invalid())
            }
        }
    }

    struct FakeProbe {
        result: Mutex<Result<(), ProbeFailure>>,
        calls: AtomicUsize,
        received_refreshed_access_token: AtomicBool,
    }

    impl FakeProbe {
        fn new(result: Result<(), ProbeFailure>) -> Self {
            Self {
                result: Mutex::new(result),
                calls: AtomicUsize::new(0),
                received_refreshed_access_token: AtomicBool::new(false),
            }
        }
    }

    impl AuthProbe for FakeProbe {
        fn probe(&self, access_token: &str, _account_id: &str) -> Result<(), ProbeFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.received_refreshed_access_token
                .store(access_token == "new_access", Ordering::SeqCst);
            self.result.lock().unwrap().clone()
        }
    }

    struct FixedClock;

    impl Clock for FixedClock {
        fn now_unix_seconds(&self) -> i64 {
            NOW
        }
    }

    #[test]
    fn proactively_refreshes_at_120_seconds_and_rotates_both_tokens_atomically() {
        let (lifecycle, backend) = lifecycle(NOW + 120, Ok(refresh_json(Some("valid-id-token"))));

        let outcome = lifecycle.refresh_if_needed().unwrap();
        let current = CredentialStore::new(backend).current().unwrap().unwrap();

        assert!(outcome.refreshed);
        assert_eq!(current.generation, 2);
        assert_eq!(current.access_token, "new_access");
        assert_eq!(current.refresh_token, "new_refresh");
        assert_eq!(current.expires_at_unix_seconds, NOW + 3600);
    }

    #[test]
    fn skips_proactive_refresh_before_window_but_forced_refresh_runs() {
        let (lifecycle, _) = lifecycle(NOW + 121, Ok(refresh_json(None)));

        assert!(!lifecycle.refresh_if_needed().unwrap().refreshed);
        assert_eq!(lifecycle.refresh_http.calls.load(Ordering::SeqCst), 0);
        assert!(lifecycle.force_refresh().unwrap().refreshed);
        assert_eq!(lifecycle.refresh_http.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn refresh_response_requires_nonempty_tokens_and_positive_expires_in() {
        for response in [
            json!({"refresh_token": "r", "expires_in": 1}),
            json!({"access_token": "a", "expires_in": 1}),
            json!({"access_token": "", "refresh_token": "r", "expires_in": 1}),
            json!({"access_token": "a", "refresh_token": "r", "expires_in": 0}),
        ] {
            let (lifecycle, backend) = lifecycle(NOW, Ok(response));
            assert_eq!(
                lifecycle.refresh_if_needed().unwrap_err().code(),
                "temporarily_unavailable"
            );
            assert_eq!(
                CredentialStore::new(backend)
                    .current()
                    .unwrap()
                    .unwrap()
                    .generation,
                1
            );
        }
    }

    #[test]
    fn optional_id_token_is_revalidated_or_existing_account_id_is_preserved() {
        for id_token in [Some("valid-id-token"), None] {
            let (lifecycle, backend) = lifecycle(NOW, Ok(refresh_json(id_token)));
            lifecycle.refresh_if_needed().unwrap();
            let current = CredentialStore::new(backend).current().unwrap().unwrap();
            assert_eq!(current.account_id, "acct_123");
            assert_eq!(
                lifecycle.validator.calls.load(Ordering::SeqCst),
                usize::from(id_token.is_some())
            );
        }
    }

    #[test]
    fn invalid_optional_id_token_preserves_existing_credential() {
        let (lifecycle, backend) = lifecycle(NOW, Ok(refresh_json(Some("invalid"))));

        assert_eq!(
            lifecycle.refresh_if_needed().unwrap_err().code(),
            "jwt_invalid"
        );
        assert_eq!(
            CredentialStore::new(backend)
                .current()
                .unwrap()
                .unwrap()
                .generation,
            1
        );
    }

    #[test]
    fn transient_refresh_failure_preserves_credential() {
        let (lifecycle, backend) = lifecycle(NOW, Err(RefreshFailure::Transient));

        assert_eq!(
            lifecycle.refresh_if_needed().unwrap_err().code(),
            "temporarily_unavailable"
        );
        assert!(CredentialStore::new(backend).current().unwrap().is_some());
    }

    #[test]
    fn restore_refreshes_before_probe_and_connects_only_after_probe_success() {
        let (lifecycle, _) = lifecycle(NOW + 120, Ok(refresh_json(None)));
        let probe = FakeProbe::new(Ok(()));

        let restored = lifecycle.restore(&probe).unwrap();

        assert!(!format!("{restored:?}").contains("new_access"));
        assert!(matches!(restored, RestoreOutcome::Connected(_)));
        assert_eq!(lifecycle.refresh_http.calls.load(Ordering::SeqCst), 1);
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert!(probe.received_refreshed_access_token.load(Ordering::SeqCst));
    }

    #[test]
    fn restore_probe_transient_failure_preserves_credential() {
        let (lifecycle, backend) = lifecycle(NOW + 121, Ok(refresh_json(None)));
        let probe = FakeProbe::new(Err(ProbeFailure::Transient));

        let restored = lifecycle.restore(&probe).unwrap();

        assert!(matches!(
            restored,
            RestoreOutcome::TemporarilyUnavailable(_)
        ));
        assert!(CredentialStore::new(backend).current().unwrap().is_some());
    }

    #[test]
    fn restore_probe_failure_deletes_credentials_or_reports_delete_failure() {
        for failure in [ProbeFailure::Unauthorized] {
            let (lifecycle, backend) = lifecycle(NOW + 121, Ok(refresh_json(None)));
            let probe = FakeProbe::new(Err(failure));

            assert_eq!(
                lifecycle.restore(&probe).unwrap_err().code(),
                "reauth_required"
            );
            assert!(CredentialStore::new(backend).current().unwrap().is_none());
        }

        let (lifecycle, backend) = lifecycle(NOW + 121, Ok(refresh_json(None)));
        backend.fail_deletion();
        let probe = FakeProbe::new(Err(ProbeFailure::Unauthorized));
        let error = lifecycle.restore(&probe).unwrap_err();

        assert_eq!(error.code(), "credential_delete_failed");
    }

    #[test]
    fn restore_cleans_corrupt_or_unreadable_credentials_before_reauth() {
        let backend = seeded_backend(NOW + 121);
        backend.put_raw(CredentialSlot::A, b"corrupt-record".to_vec());
        let lifecycle = TokenLifecycle::new(
            CredentialStore::new(backend.clone()),
            FakeRefreshHttp::new(vec![]),
            FakeValidator::default(),
            FixedClock,
        );
        let probe = FakeProbe::new(Ok(()));

        assert_eq!(
            lifecycle.restore(&probe).unwrap_err().code(),
            "reauth_required"
        );
        assert!(CredentialStore::new(backend).current().unwrap().is_none());

        let backend = seeded_backend(NOW + 121);
        backend.fail_next_read();
        let lifecycle = TokenLifecycle::new(
            CredentialStore::new(backend.clone()),
            FakeRefreshHttp::new(vec![]),
            FakeValidator::default(),
            FixedClock,
        );

        assert_eq!(
            lifecycle
                .restore(&FakeProbe::new(Ok(())))
                .unwrap_err()
                .code(),
            "reauth_required"
        );
        assert!(CredentialStore::new(backend).current().unwrap().is_none());

        let backend = seeded_backend(NOW + 121);
        backend.fail_reads(2);
        let lifecycle = TokenLifecycle::new(
            CredentialStore::new(backend),
            FakeRefreshHttp::new(vec![]),
            FakeValidator::default(),
            FixedClock,
        );

        assert_eq!(
            lifecycle
                .restore(&FakeProbe::new(Ok(())))
                .unwrap_err()
                .code(),
            "credential_delete_failed"
        );

        let backend = seeded_backend(NOW + 121);
        backend.put_raw(CredentialSlot::A, b"corrupt-record".to_vec());
        backend.fail_deletion();
        let lifecycle = TokenLifecycle::new(
            CredentialStore::new(backend),
            FakeRefreshHttp::new(vec![]),
            FakeValidator::default(),
            FixedClock,
        );

        assert_eq!(
            lifecycle
                .restore(&FakeProbe::new(Ok(())))
                .unwrap_err()
                .code(),
            "credential_delete_failed"
        );
    }

    #[test]
    fn restore_without_credentials_stays_disconnected_and_does_not_probe() {
        let backend = FakeBackend::default();
        let lifecycle = TokenLifecycle::new(
            CredentialStore::new(backend),
            FakeRefreshHttp::new(vec![]),
            FakeValidator::default(),
            FixedClock,
        );
        let probe = FakeProbe::new(Ok(()));

        assert!(matches!(
            lifecycle.restore(&probe).unwrap(),
            RestoreOutcome::Disconnected
        ));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn permanent_oauth_error_body_takes_priority_over_transient_http_status() {
        assert_eq!(
            classify_http_failure(400, r#"{"error":"invalid_grant"}"#),
            RefreshFailure::PermanentAuth
        );
        assert_eq!(
            classify_http_failure(401, ""),
            RefreshFailure::PermanentAuth
        );
        assert_eq!(
            classify_http_failure(429, r#"{"error":"invalid_grant"}"#),
            RefreshFailure::PermanentAuth
        );
        assert_eq!(
            classify_http_failure(503, r#"{"error":"invalid_grant"}"#),
            RefreshFailure::PermanentAuth
        );
        assert_eq!(classify_http_failure(503, ""), RefreshFailure::Transient);
    }

    #[test]
    fn permanent_auth_failure_deletes_credential_and_requires_reauthentication() {
        let (lifecycle, backend) = lifecycle(NOW, Err(RefreshFailure::PermanentAuth));

        assert_eq!(
            lifecycle.refresh_if_needed().unwrap_err().code(),
            "reauth_required"
        );
        assert_eq!(CredentialStore::new(backend).current().unwrap(), None);
    }

    #[test]
    fn permanent_auth_delete_failure_is_exposed() {
        let (lifecycle, backend) = lifecycle(NOW, Err(RefreshFailure::PermanentAuth));
        backend.fail_deletion();

        assert_eq!(
            lifecycle.refresh_if_needed().unwrap_err().code(),
            "credential_delete_failed"
        );
    }

    #[test]
    fn concurrent_proactive_and_forced_refreshes_are_single_flight() {
        for forced in [false, true] {
            let backend = seeded_backend(NOW);
            let lifecycle = Arc::new(TokenLifecycle::new(
                CredentialStore::new(backend.clone()),
                FakeRefreshHttp::delayed(Ok(refresh_json(None))),
                FakeValidator::default(),
                FixedClock,
            ));
            let mut workers = Vec::new();
            for _ in 0..8 {
                let lifecycle = lifecycle.clone();
                workers.push(thread::spawn(move || {
                    if forced {
                        lifecycle.force_refresh()
                    } else {
                        lifecycle.refresh_if_needed()
                    }
                }));
            }
            for worker in workers {
                worker.join().unwrap().unwrap();
            }

            assert_eq!(lifecycle.refresh_http.calls.load(Ordering::SeqCst), 1);
            let current = CredentialStore::new(backend).current().unwrap().unwrap();
            assert_eq!(current.generation, 2);
            assert_eq!(current.refresh_token, "new_refresh");
        }
    }

    fn lifecycle(
        expires_at: i64,
        response: Result<Value, RefreshFailure>,
    ) -> (
        TokenLifecycle<FakeBackend, FakeRefreshHttp, FakeValidator, FixedClock>,
        FakeBackend,
    ) {
        let backend = seeded_backend(expires_at);
        (
            TokenLifecycle::new(
                CredentialStore::new(backend.clone()),
                FakeRefreshHttp::new(vec![response]),
                FakeValidator::default(),
                FixedClock,
            ),
            backend,
        )
    }

    fn seeded_backend(expires_at: i64) -> FakeBackend {
        let backend = FakeBackend::default();
        CredentialStore::new(backend.clone())
            .store(
                CredentialRecord::new(
                    1,
                    "old_access".to_string(),
                    "old_refresh".to_string(),
                    "acct_123".to_string(),
                    expires_at,
                )
                .unwrap(),
            )
            .unwrap();
        backend
    }

    fn refresh_json(id_token: Option<&str>) -> Value {
        let mut response = json!({
            "access_token": "new_access",
            "refresh_token": "new_refresh",
            "expires_in": 3600
        });
        if let Some(id_token) = id_token {
            response["id_token"] = Value::String(id_token.to_string());
        }
        response
    }
}
