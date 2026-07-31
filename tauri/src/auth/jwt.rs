use crate::auth::oauth::{CODEX_ISSUER, CODEX_OPENID_DISCOVERY, CODEX_PUBLIC_CLIENT_ID};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fmt,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

const ACCOUNT_CLAIM: &str = "https://api.openai.com/auth";
const EXPIRY_SKEW_SECONDS: i64 = 60;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JwtError;

impl JwtError {
    pub fn invalid() -> Self {
        Self
    }

    pub fn code(&self) -> &'static str {
        "jwt_invalid"
    }
}

impl fmt::Display for JwtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for JwtError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedIdentity {
    pub account_id: String,
}

pub trait JsonHttpClient: Send + Sync {
    fn get_json(&self, url: &str) -> Result<Value, JwtError>;
}

pub struct UreqJsonHttpClient;

impl JsonHttpClient for UreqJsonHttpClient {
    fn get_json(&self, url: &str) -> Result<Value, JwtError> {
        let body = ureq::AgentBuilder::new()
            .redirects(0)
            .build()
            .get(url)
            .call()
            .map_err(|_| JwtError::invalid())?
            .into_string()
            .map_err(|_| JwtError::invalid())?;
        serde_json::from_str(&body).map_err(|_| JwtError::invalid())
    }
}

pub trait Clock: Send + Sync {
    fn now_unix_seconds(&self) -> i64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix_seconds(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0)
    }
}

pub trait IdTokenValidator: Send + Sync {
    fn validate_id_token(&self, token: &str) -> Result<ValidatedIdentity, JwtError>;
}

pub struct JwtValidator<H, C> {
    http: H,
    clock: C,
    cache: Mutex<Option<JwksCache>>,
}

impl<H, C> JwtValidator<H, C> {
    pub fn new(http: H, clock: C) -> Self {
        Self {
            http,
            clock,
            cache: Mutex::new(None),
        }
    }
}

impl<H: JsonHttpClient, C: Clock> IdTokenValidator for JwtValidator<H, C> {
    fn validate_id_token(&self, token: &str) -> Result<ValidatedIdentity, JwtError> {
        let (signing_input, encoded_payload, signature, kid) = parse_token(token)?;
        let key = self.key_for(&kid)?;
        verify_signature(&key, signing_input.as_bytes(), &signature)?;

        let payload_bytes = URL_SAFE_NO_PAD
            .decode(encoded_payload)
            .map_err(|_| JwtError::invalid())?;
        let payload: Value =
            serde_json::from_slice(&payload_bytes).map_err(|_| JwtError::invalid())?;
        validate_claims(&payload, self.clock.now_unix_seconds())
    }
}

impl<H: JsonHttpClient, C> JwtValidator<H, C> {
    fn key_for(&self, kid: &str) -> Result<Jwk, JwtError> {
        let mut cache = self.cache.lock().map_err(|_| JwtError::invalid())?;
        if cache.is_none() {
            *cache = Some(self.discover()?);
        }

        if let Some(key) = unique_key(cache.as_ref().unwrap(), kid)? {
            return Ok(key);
        }

        let jwks_uri = cache.as_ref().unwrap().jwks_uri.clone();
        cache.as_mut().unwrap().keys = self.fetch_jwks(&jwks_uri)?;
        unique_key(cache.as_ref().unwrap(), kid)?.ok_or_else(JwtError::invalid)
    }

    fn discover(&self) -> Result<JwksCache, JwtError> {
        let document = self.http.get_json(CODEX_OPENID_DISCOVERY)?;
        if document.get("issuer").and_then(Value::as_str) != Some(CODEX_ISSUER) {
            return Err(JwtError::invalid());
        }

        let jwks_uri = document
            .get("jwks_uri")
            .and_then(Value::as_str)
            .ok_or_else(JwtError::invalid)?;
        let issuer = Url::parse(CODEX_ISSUER).map_err(|_| JwtError::invalid())?;
        let jwks = Url::parse(jwks_uri).map_err(|_| JwtError::invalid())?;
        if jwks.scheme() != "https" || jwks.host_str() != issuer.host_str() {
            return Err(JwtError::invalid());
        }

        Ok(JwksCache {
            jwks_uri: jwks_uri.to_string(),
            keys: self.fetch_jwks(jwks_uri)?,
        })
    }

    fn fetch_jwks(&self, uri: &str) -> Result<Vec<Jwk>, JwtError> {
        let document = self.http.get_json(uri)?;
        let keys = document
            .get("keys")
            .and_then(Value::as_array)
            .ok_or_else(JwtError::invalid)?;
        Ok(keys.iter().filter_map(eligible_jwk).collect())
    }
}

#[derive(Clone)]
struct Jwk {
    kid: String,
    n: String,
    e: String,
}

struct JwksCache {
    jwks_uri: String,
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct JwtHeader {
    alg: String,
    kid: String,
}

fn parse_token(token: &str) -> Result<(String, &str, Vec<u8>, String), JwtError> {
    let mut parts = token.split('.');
    let encoded_header = parts.next().ok_or_else(JwtError::invalid)?;
    let encoded_payload = parts.next().ok_or_else(JwtError::invalid)?;
    let encoded_signature = parts.next().ok_or_else(JwtError::invalid)?;
    if parts.next().is_some()
        || encoded_header.is_empty()
        || encoded_payload.is_empty()
        || encoded_signature.is_empty()
    {
        return Err(JwtError::invalid());
    }

    let header_bytes = URL_SAFE_NO_PAD
        .decode(encoded_header)
        .map_err(|_| JwtError::invalid())?;
    let header: JwtHeader =
        serde_json::from_slice(&header_bytes).map_err(|_| JwtError::invalid())?;
    if header.alg != "RS256" || header.kid.is_empty() {
        return Err(JwtError::invalid());
    }
    let signature = URL_SAFE_NO_PAD
        .decode(encoded_signature)
        .map_err(|_| JwtError::invalid())?;
    Ok((
        format!("{encoded_header}.{encoded_payload}"),
        encoded_payload,
        signature,
        header.kid,
    ))
}

fn eligible_jwk(value: &Value) -> Option<Jwk> {
    let object = value.as_object()?;
    let kid = object.get("kid")?.as_str()?;
    if object.get("kty")?.as_str()? != "RSA"
        || object.get("use")?.as_str()? != "sig"
        || object.get("alg")?.as_str()? != "RS256"
        || kid.is_empty()
    {
        return None;
    }
    Some(Jwk {
        kid: kid.to_string(),
        n: object.get("n")?.as_str()?.to_string(),
        e: object.get("e")?.as_str()?.to_string(),
    })
}

fn unique_key(cache: &JwksCache, kid: &str) -> Result<Option<Jwk>, JwtError> {
    let mut matching = cache.keys.iter().filter(|key| key.kid == kid);
    let first = matching.next().cloned();
    if matching.next().is_some() {
        return Err(JwtError::invalid());
    }
    Ok(first)
}

fn verify_signature(key: &Jwk, message: &[u8], signature: &[u8]) -> Result<(), JwtError> {
    let n = URL_SAFE_NO_PAD
        .decode(&key.n)
        .map_err(|_| JwtError::invalid())?;
    let e = URL_SAFE_NO_PAD
        .decode(&key.e)
        .map_err(|_| JwtError::invalid())?;
    RsaPublicKeyComponents { n: &n, e: &e }
        .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
        .map_err(|_| JwtError::invalid())
}

fn validate_claims(payload: &Value, now: i64) -> Result<ValidatedIdentity, JwtError> {
    if payload.get("iss").and_then(Value::as_str) != Some(CODEX_ISSUER) {
        return Err(JwtError::invalid());
    }
    let audience_valid = match payload.get("aud") {
        Some(Value::String(audience)) => audience == CODEX_PUBLIC_CLIENT_ID,
        Some(Value::Array(audiences)) => audiences
            .iter()
            .any(|audience| audience.as_str() == Some(CODEX_PUBLIC_CLIENT_ID)),
        _ => false,
    };
    if !audience_valid {
        return Err(JwtError::invalid());
    }
    let exp = payload
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or_else(JwtError::invalid)?;
    if now > exp.saturating_add(EXPIRY_SKEW_SECONDS) {
        return Err(JwtError::invalid());
    }
    let account_id = payload
        .get(ACCOUNT_CLAIM)
        .and_then(Value::as_object)
        .and_then(|claim| claim.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .filter(|account_id| !account_id.is_empty())
        .ok_or_else(JwtError::invalid)?;
    Ok(ValidatedIdentity {
        account_id: account_id.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{
        engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
        Engine,
    };
    use ring::{
        rand::SystemRandom,
        signature::{self, KeyPair},
    };
    use serde_json::{json, Value};
    use std::{collections::VecDeque, sync::Mutex};

    const NOW: i64 = 2_000_000_000;
    const KID: &str = "test-key";
    const RSA_N: &str = "y3YopWJKyl7XXMVlBsfLY6AiEuugjfSkPPko4aO8lA0edrLWpvai7z8BpNO_aPOkxjuKLu2P8dhmEFdM_VdVfDzw77t4fTiec5k3RaUG5KItW7Bo4n1bj6Gp6C2E-9hs6P2Wzr6O3PQ6nNF3ehUg2egb34FkJ5JVE4oUSABtUiCnwazphadZA5NwqVf1dgzZqNy4FjbxHUKJsf1GUCl5_k0IL1VU7AjK9lQkCiIh-fhoSmdPMgZ5V0rfTp5r8_yMx0X06uAjxRZAnCU9_h6fXLIuzVuSUI1-4AeN2gFBBlq1AICN_L9ENvcncM9FoJ45LkBwWIXHgeaxZg9xDLjtSQ";
    const PRIVATE_KEY_DER: &str = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQDLdiilYkrKXtdcxWUGx8tjoCIS66CN9KQ8+Sjho7yUDR52stam9qLvPwGk079o86TGO4ou7Y/x2GYQV0z9V1V8PPDvu3h9OJ5zmTdFpQbkoi1bsGjifVuPoanoLYT72Gzo/ZbOvo7c9Dqc0Xd6FSDZ6BvfgWQnklUTihRIAG1SIKfBrOmFp1kDk3CpV/V2DNmo3LgWNvEdQomx/UZQKXn+TQgvVVTsCMr2VCQKIiH5+GhKZ08yBnlXSt9Onmvz/IzHRfTq4CPFFkCcJT3+Hp9csi7NW5JQjX7gB43aAUEGWrUAgI38v0Q29ydwz0WgnjkuQHBYhceB5rFmD3EMuO1JAgMBAAECggEAUKvT5+c2IlFCcN0vdmXHhgPbHsdgTIjAihB8niKuxcEB4Cx+oYrPBa9ktnbiwPlBzvuSiZLV7R1RMo96zkRPd8gt+8/IMVY+tTT9zlZlikenVmB25b6wjB2cYZuSy8x/Ok45+lViDcekacM/7R7tfJjkXFVQYcRKiUnJStcogVQOTirD6jkHFD/RzbbCXZTYXUePgMng/Laq1JQTrmHrkLlT8+hVueYTjzasYV14M5oytJLCSl7vesWqUhQuA4XVhBy4KN46li+IuGMYpFCEqvXUGfUEa9nJtrZhV5QKUNsXN/CqFW99jAx9S69scjnuKAuUijsnSZWL/2pkOdc1hQKBgQDoEuA2s+QebkrVHM7m76CzLmb1evakQCh7SlCc8Zu4lGeI1Q72xGDd144bDyarlOUlXUxWyYOFGH1LLgtX1EoeyBY4diwunvk1g7Rc1yiwB4j8Gqg2x4zHh3Iia3sZ6rW3ZYHLcR4SyEXIVjbKcXeH9MWO2dlMv9SpfLVDH1lb4wKBgQDgcB8bu1IY4xqykUTAz3jFYyQ1dKrowNmhNvK8M5gDBULROBYO2GZeG6r+69nw4cuqQ63BFDyX/t9/ihe2hkGRD17ncYlkqGITeuv1ThSsPKeOniiKm8nG25UnMsTUyXxriC3ml6ImHf8AJnC3xsRoFbDc9v9MfxbkWMXQc2Ix4wKBgH1cxPWH03CEz7OzbijdxQdFx6RPmjA74CJJkKZW9XGN6SfHP+AZUOJFcKQ5WQBS3D2E2pn/HSamhfg4lTQKn0dlemthmphMk/5OeP211GrShzL4C2ob/XZDOmpReRwU57h8AtMs9bvbp6aCu/I7vQAaPyXdlD6bWXt8vEXYB2NVAoGBANeKdiWw2SAzgqE5J9kvpuGR2+VGfRh4lMjht24M8pD8DXZWMcDiDDWWxrp5EN3oSyriQk0qPSMPz95xZWKSPwerxk3pWLSFjWL96vuzl+Dtg1FRDMhI4xgKK4zwkd10/vtaVhKdT0jiB9JCGIA18MuxASDESNxTNU3o/1i4ZvZXAoGAOeCUFs5lu+mBtYEDompaywrWffM7pIQXechu9z7ErAkqUodN+dDfi++ULMxW6PmgbocXXq/PdW2H102M188wBaBwAHy9PCfSoroo++UO+LtkCa5Bng15VdduyRRgA8+nxGjTTNDKvbHJn1K+63gYryZSoDYkKtzTyXBSdFXWXBo=";

    #[derive(Default)]
    struct FakeHttp {
        responses: Mutex<VecDeque<Result<Value, JwtError>>>,
        requests: Mutex<Vec<String>>,
    }

    impl FakeHttp {
        fn with(responses: Vec<Value>) -> Self {
            Self {
                responses: Mutex::new(responses.into_iter().map(Ok).collect()),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl JsonHttpClient for FakeHttp {
        fn get_json(&self, url: &str) -> Result<Value, JwtError> {
            self.requests.lock().unwrap().push(url.to_string());
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(JwtError::invalid()))
        }
    }

    struct FixedClock;

    impl Clock for FixedClock {
        fn now_unix_seconds(&self) -> i64 {
            NOW
        }
    }

    #[test]
    fn validates_rs256_and_returns_only_nested_account_id() {
        let validator = validator(vec![discovery(), jwks(KID)]);
        let identity = validator
            .validate_id_token(&token(valid_claims(), KID, "RS256"))
            .unwrap();

        assert_eq!(identity.account_id, "acct_nested");
    }

    #[test]
    fn discovery_requires_exact_issuer_and_https_same_host_jwks_uri() {
        for invalid in [
            json!({"issuer": "https://auth.openai.com/", "jwks_uri": "https://auth.openai.com/.well-known/jwks.json"}),
            json!({"issuer": CODEX_ISSUER, "jwks_uri": "http://auth.openai.com/.well-known/jwks.json"}),
            json!({"issuer": CODEX_ISSUER, "jwks_uri": "https://example.com/.well-known/jwks.json"}),
        ] {
            let validator = validator(vec![invalid]);
            assert_eq!(
                validator.validate_id_token(&token(valid_claims(), KID, "RS256")),
                Err(JwtError::invalid())
            );
        }
    }

    #[test]
    fn ignores_jwks_keys_that_are_not_rsa_sig_rs256_with_nonempty_kid() {
        let invalid_keys = [
            json!({"kty": "EC", "use": "sig", "alg": "RS256", "kid": KID, "n": RSA_N, "e": "AQAB"}),
            json!({"kty": "RSA", "use": "enc", "alg": "RS256", "kid": KID, "n": RSA_N, "e": "AQAB"}),
            json!({"kty": "RSA", "use": "sig", "alg": "RS512", "kid": KID, "n": RSA_N, "e": "AQAB"}),
            json!({"kty": "RSA", "use": "sig", "alg": "RS256", "kid": "", "n": RSA_N, "e": "AQAB"}),
        ];

        for key in invalid_keys {
            let validator = validator(vec![
                discovery(),
                json!({"keys": [key]}),
                json!({"keys": []}),
            ]);
            assert_eq!(
                validator.validate_id_token(&token(valid_claims(), KID, "RS256")),
                Err(JwtError::invalid())
            );
        }
    }

    #[test]
    fn rejects_non_rs256_empty_kid_and_bad_signature() {
        for candidate in [
            token(valid_claims(), KID, "RS512"),
            token(valid_claims(), "", "RS256"),
            tamper_payload(token(valid_claims(), KID, "RS256")),
        ] {
            let validator = validator(vec![discovery(), jwks(KID)]);
            assert_eq!(
                validator.validate_id_token(&candidate),
                Err(JwtError::invalid())
            );
        }
    }

    #[test]
    fn verifies_exact_issuer_public_client_audience_and_exp_with_sixty_second_skew() {
        let cases = [
            (claims(CODEX_ISSUER, CODEX_PUBLIC_CLIENT_ID, NOW - 60), true),
            (
                claims(CODEX_ISSUER, CODEX_PUBLIC_CLIENT_ID, NOW - 61),
                false,
            ),
            (
                claims("https://auth.openai.com/", CODEX_PUBLIC_CLIENT_ID, NOW + 1),
                false,
            ),
            (claims(CODEX_ISSUER, "another-client", NOW + 1), false),
        ];

        for (claims, valid) in cases {
            let validator = validator(vec![discovery(), jwks(KID)]);
            assert_eq!(
                validator
                    .validate_id_token(&token(claims, KID, "RS256"))
                    .is_ok(),
                valid
            );
        }
    }

    #[test]
    fn does_not_fall_back_to_top_level_account_claim() {
        let claims = json!({
            "iss": CODEX_ISSUER,
            "aud": CODEX_PUBLIC_CLIENT_ID,
            "exp": NOW + 300,
            "chatgpt_account_id": "acct_fallback"
        });
        let validator = validator(vec![discovery(), jwks(KID)]);

        assert_eq!(
            validator.validate_id_token(&token(claims, KID, "RS256")),
            Err(JwtError::invalid())
        );
    }

    #[test]
    fn unknown_kid_refetches_jwks_once_and_can_use_rotated_key() {
        let validator = validator(vec![discovery(), jwks("old-key"), jwks(KID)]);

        assert!(validator
            .validate_id_token(&token(valid_claims(), KID, "RS256"))
            .is_ok());
        assert_eq!(
            validator.http.requests(),
            vec![
                CODEX_OPENID_DISCOVERY.to_string(),
                "https://auth.openai.com/.well-known/jwks.json".to_string(),
                "https://auth.openai.com/.well-known/jwks.json".to_string(),
            ]
        );
    }

    #[test]
    fn unknown_kid_after_one_refetch_is_jwt_invalid() {
        let validator = validator(vec![discovery(), jwks("old-key"), jwks("other-key")]);

        assert_eq!(
            validator.validate_id_token(&token(valid_claims(), KID, "RS256")),
            Err(JwtError::invalid())
        );
        assert_eq!(validator.http.requests().len(), 3);
    }

    fn validator(responses: Vec<Value>) -> JwtValidator<FakeHttp, FixedClock> {
        JwtValidator::new(FakeHttp::with(responses), FixedClock)
    }

    fn discovery() -> Value {
        json!({
            "issuer": CODEX_ISSUER,
            "jwks_uri": "https://auth.openai.com/.well-known/jwks.json"
        })
    }

    fn jwks(kid: &str) -> Value {
        json!({"keys": [{
            "kty": "RSA", "use": "sig", "alg": "RS256", "kid": kid,
            "n": RSA_N, "e": "AQAB"
        }]})
    }

    fn valid_claims() -> Value {
        claims(CODEX_ISSUER, CODEX_PUBLIC_CLIENT_ID, NOW + 300)
    }

    fn claims(issuer: &str, audience: &str, exp: i64) -> Value {
        json!({
            "iss": issuer,
            "aud": audience,
            "exp": exp,
            "https://api.openai.com/auth": {"chatgpt_account_id": "acct_nested"}
        })
    }

    fn token(payload: Value, kid: &str, alg: &str) -> String {
        let header = URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&json!({"alg": alg, "kid": kid, "typ": "JWT"})).unwrap());
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        let signing_input = format!("{header}.{payload}");
        let key_bytes = STANDARD.decode(PRIVATE_KEY_DER).unwrap();
        let key = signature::RsaKeyPair::from_pkcs8(&key_bytes).unwrap();
        let mut signature_bytes = vec![0; key.public().modulus_len()];
        key.sign(
            &signature::RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature_bytes,
        )
        .unwrap();
        format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature_bytes)
        )
    }

    fn tamper_payload(token: String) -> String {
        let mut parts: Vec<String> = token.split('.').map(str::to_string).collect();
        parts[1] = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({
                "iss": CODEX_ISSUER,
                "aud": CODEX_PUBLIC_CLIENT_ID,
                "exp": NOW + 300,
                "https://api.openai.com/auth": {"chatgpt_account_id": "tampered"}
            }))
            .unwrap(),
        );
        parts.join(".")
    }
}
