use std::time::Duration;

pub const MODELS_PROBE_URL: &str = "https://chatgpt.com/backend-api/models";

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProbeFailure {
    Unauthorized,
    Transient,
}

pub trait AuthProbe: Send + Sync {
    fn probe(&self, access_token: &str, account_id: &str) -> Result<(), ProbeFailure>;
}

pub trait ProbeHttpClient: Send + Sync {
    fn get_models(&self, access_token: &str, account_id: &str) -> Result<u16, ProbeFailure>;
}

pub struct ModelsProbe<H> {
    http: H,
}

impl<H> ModelsProbe<H> {
    pub fn new(http: H) -> Self {
        Self { http }
    }
}

impl<H: ProbeHttpClient> AuthProbe for ModelsProbe<H> {
    fn probe(&self, access_token: &str, account_id: &str) -> Result<(), ProbeFailure> {
        classify_status(self.http.get_models(access_token, account_id)?)
    }
}

pub struct UreqProbeHttpClient;

impl ProbeHttpClient for UreqProbeHttpClient {
    fn get_models(&self, access_token: &str, account_id: &str) -> Result<u16, ProbeFailure> {
        let request = ureq::AgentBuilder::new()
            .timeout_connect(PROBE_TIMEOUT)
            .timeout_read(PROBE_TIMEOUT)
            .redirects(0)
            .build()
            .get(MODELS_PROBE_URL)
            .set("Authorization", &format!("Bearer {access_token}"))
            .set("ChatGPT-Account-Id", account_id);

        match request.call() {
            Ok(response) => Ok(response.status()),
            Err(ureq::Error::Status(status, _)) => Ok(status),
            Err(ureq::Error::Transport(_)) => Err(ProbeFailure::Transient),
        }
    }
}

fn classify_status(status: u16) -> Result<(), ProbeFailure> {
    match status {
        200..=299 => Ok(()),
        401 => Err(ProbeFailure::Unauthorized),
        408 | 429 | 500 | 502 | 503 | 504 => Err(ProbeFailure::Transient),
        _ => Err(ProbeFailure::Transient),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeHttp {
        result: Mutex<Result<u16, ProbeFailure>>,
        received_expected_credentials: Mutex<bool>,
    }

    impl ProbeHttpClient for FakeHttp {
        fn get_models(&self, access_token: &str, account_id: &str) -> Result<u16, ProbeFailure> {
            *self.received_expected_credentials.lock().unwrap() =
                access_token == "access-secret" && account_id == "acct_123";
            self.result.lock().unwrap().clone()
        }
    }

    #[test]
    fn maps_probe_statuses_without_exposing_credentials() {
        for status in [200, 204] {
            let probe = ModelsProbe::new(FakeHttp {
                result: Mutex::new(Ok(status)),
                received_expected_credentials: Mutex::new(false),
            });
            assert_eq!(probe.probe("access-secret", "acct_123"), Ok(()));
            assert!(*probe.http.received_expected_credentials.lock().unwrap());
        }

        let unauthorized = ModelsProbe::new(FakeHttp {
            result: Mutex::new(Ok(401)),
            received_expected_credentials: Mutex::new(false),
        });
        assert_eq!(
            unauthorized.probe("access-secret", "acct_123"),
            Err(ProbeFailure::Unauthorized)
        );

        for status in [408, 429, 500, 502, 503, 504] {
            let probe = ModelsProbe::new(FakeHttp {
                result: Mutex::new(Ok(status)),
                received_expected_credentials: Mutex::new(false),
            });
            assert_eq!(
                probe.probe("access-secret", "acct_123"),
                Err(ProbeFailure::Transient)
            );
        }

        for status in [400, 403, 404, 499, 501, 505, 599] {
            let probe = ModelsProbe::new(FakeHttp {
                result: Mutex::new(Ok(status)),
                received_expected_credentials: Mutex::new(false),
            });
            assert_eq!(
                probe.probe("access-secret", "acct_123"),
                Err(ProbeFailure::Transient)
            );
        }

        let timeout = ModelsProbe::new(FakeHttp {
            result: Mutex::new(Err(ProbeFailure::Transient)),
            received_expected_credentials: Mutex::new(false),
        });
        assert_eq!(
            timeout.probe("access-secret", "acct_123"),
            Err(ProbeFailure::Transient)
        );
    }
}
