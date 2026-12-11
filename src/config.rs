//! Client configuration, and the credential rules it enforces.
//!
//! Every rule here is a refusal rather than a warning. A credential sent
//! somewhere it should not go cannot be un-sent, so the only useful time to
//! object is before the request exists.

use std::sync::Arc;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::redaction;

/// A logging sink. Every string handed to it has already been redacted.
pub type Logger = Arc<dyn Fn(&str) + Send + Sync>;

/// The public gateway, used when no base URL is configured.
pub const DEFAULT_BASE_URL: &str = "https://api.eventium.ai";

/// How a credential is presented.
#[derive(Clone)]
pub enum Credential {
    /// A developer key, sent as `X-Api-Key`.
    ApiKey(String),
    /// A session or service token, sent as `Authorization: Bearer`.
    BearerToken(String),
}

impl Credential {
    pub(crate) fn header(&self) -> (&'static str, String) {
        match self {
            Credential::ApiKey(key) => ("X-Api-Key", key.clone()),
            Credential::BearerToken(token) => ("Authorization", format!("Bearer {token}")),
        }
    }

    pub(crate) fn header_name(&self) -> &'static str {
        self.header().0
    }
}

// Hand-written so a credential cannot reach a log through `{:?}` on a
// config, a client, or anything holding one. Deriving Debug anywhere in
// this chain would undo it, which `tests/security.rs` checks.
impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (name, value) = self.header();
        write!(f, "{name}: {}", redaction::mask(&value))
    }
}

/// Retry behaviour.
///
/// Backoff is full jitter -- uniform over `[0, capped_exponential]` rather
/// than `half + jitter`, which leaves every client waking in the same half
/// of the window.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// How many times a failed request may be sent again.
    pub max_retries: u32,
    /// The first backoff window, doubled each attempt.
    pub initial_backoff: Duration,
    /// The ceiling the doubling is capped at.
    pub max_backoff: Duration,
    /// Cap on a server-supplied `Retry-After`, so a hostile or mistaken
    /// header cannot park a caller for an hour.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(8),
            max_retry_after: Duration::from_secs(30),
        }
    }
}

/// A validated configuration. Build one with [`Config::builder`].
///
/// `Debug` is hand-written rather than derived. Deriving it would print the
/// credential, and a type whose `{:?}` leaks a secret is a type that will
/// eventually be printed by someone debugging something else.
#[derive(Clone)]
pub struct Config {
    pub(crate) base_url: String,
    pub(crate) credential: Option<Credential>,
    pub(crate) connect_timeout: Duration,
    pub(crate) request_timeout: Duration,
    pub(crate) stream_timeout: Duration,
    pub(crate) retry: RetryPolicy,
    pub(crate) follow_redirects: bool,
    pub(crate) user_agent: String,
    pub(crate) extra_headers: Vec<(String, String)>,
    pub(crate) log_fn: Option<Logger>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("base_url", &self.base_url)
            // Credential's own Debug masks the value.
            .field("credential", &self.credential)
            .field("connect_timeout", &self.connect_timeout)
            .field("request_timeout", &self.request_timeout)
            .field("stream_timeout", &self.stream_timeout)
            .field("retry", &self.retry)
            .field("follow_redirects", &self.follow_redirects)
            .field("user_agent", &self.user_agent)
            // Names only. A non-secret header name is useful context; its
            // value is the caller's business and may be private even when
            // it is not a credential.
            .field(
                "extra_headers",
                &self
                    .extra_headers
                    .iter()
                    .map(|(n, _)| n)
                    .collect::<Vec<_>>(),
            )
            .field("logger", &self.log_fn.is_some())
            .finish()
    }
}

impl Config {
    /// Start building a configuration.
    pub fn builder() -> ConfigBuilder {
        ConfigBuilder::default()
    }

    /// The resolved gateway base URL.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Whether a credential is *configured* — not whether it is accepted.
    /// Only a request establishes that.
    pub fn is_authenticated(&self) -> bool {
        self.credential.is_some()
    }
}

/// Builds a [`Config`], validating it in [`build`](ConfigBuilder::build).
#[derive(Default)]
pub struct ConfigBuilder {
    base_url: Option<String>,
    api_key: Option<String>,
    bearer_token: Option<String>,
    connect_timeout: Option<Duration>,
    request_timeout: Option<Duration>,
    stream_timeout: Option<Duration>,
    retry: Option<RetryPolicy>,
    follow_redirects: bool,
    user_agent: Option<String>,
    extra_headers: Vec<(String, String)>,
    log_fn: Option<Logger>,
}

impl ConfigBuilder {
    /// Receive one line per request. Credentials are redacted before the
    /// callback sees them. No header value is logged at all, secret or not,
    /// and body content is never logged -- only its length. The URL is
    /// logged in full, so do not put a secret in a query parameter.
    pub fn logger(mut self, sink: Logger) -> Self {
        self.log_fn = Some(sink);
        self
    }

    /// The gateway to talk to. Defaults to [`DEFAULT_BASE_URL`].
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// Authenticate with a developer API key.
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    /// Authenticate with a bearer token. Mutually exclusive with
    /// [`api_key`](Self::api_key).
    pub fn bearer_token(mut self, token: impl Into<String>) -> Self {
        self.bearer_token = Some(token.into());
        self
    }

    /// How long to wait for a connection.
    pub fn connect_timeout(mut self, value: Duration) -> Self {
        self.connect_timeout = Some(value);
        self
    }

    /// How long a non-streaming request may take in total.
    pub fn request_timeout(mut self, value: Duration) -> Self {
        self.request_timeout = Some(value);
        self
    }

    /// Separate from the request timeout: a streamed turn is legitimately
    /// long, while a connect that takes as long is broken.
    pub fn stream_timeout(mut self, value: Duration) -> Self {
        self.stream_timeout = Some(value);
        self
    }

    /// Replace the retry policy.
    pub fn retry(mut self, policy: RetryPolicy) -> Self {
        self.retry = Some(policy);
        self
    }

    /// Off by default. A redirect can move a request to another host, and
    /// the credential goes with it.
    pub fn follow_redirects(mut self, value: bool) -> Self {
        self.follow_redirects = value;
        self
    }

    /// Override the `User-Agent`.
    pub fn user_agent(mut self, value: impl Into<String>) -> Self {
        self.user_agent = Some(value.into());
        self
    }

    /// Add a header sent with every request.
    ///
    /// A **credential header is refused here**. Supplying one this way would
    /// bypass the plaintext and mutual-exclusion rules below, and would not
    /// be redacted from logs, so the one place a credential can enter is
    /// [`api_key`](Self::api_key) or [`bearer_token`](Self::bearer_token).
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    /// Read `EVENTIUM_API_KEY`, `EVENTIUM_BEARER_TOKEN` and
    /// `EVENTIUM_BASE_URL`. Explicit setters called afterwards win.
    pub fn from_env(mut self) -> Self {
        if self.api_key.is_none() {
            if let Ok(key) = std::env::var("EVENTIUM_API_KEY") {
                if !key.is_empty() {
                    self.api_key = Some(key);
                }
            }
        }
        if self.bearer_token.is_none() {
            if let Ok(token) = std::env::var("EVENTIUM_BEARER_TOKEN") {
                if !token.is_empty() {
                    self.bearer_token = Some(token);
                }
            }
        }
        if self.base_url.is_none() {
            if let Ok(url) = std::env::var("EVENTIUM_BASE_URL") {
                if !url.is_empty() {
                    self.base_url = Some(url);
                }
            }
        }
        self
    }

    /// ```
    /// use eventium::Config;
    ///
    /// // A credential over plaintext is refused, not warned about.
    /// assert!(Config::builder()
    ///     .base_url("http://api.eventium.ai")
    ///     .api_key("evk_x")
    ///     .build()
    ///     .is_err());
    ///
    /// // Loopback is the one exemption, for local testing.
    /// assert!(Config::builder()
    ///     .base_url("http://127.0.0.1:8000")
    ///     .api_key("evk_x")
    ///     .build()
    ///     .is_ok());
    /// ```
    ///
    /// Validate and freeze the configuration.
    ///
    /// # Errors
    /// Returns [`Error::Config`] when two credentials are set, when a
    /// credential would travel over plaintext to a non-loopback host, when
    /// the base URL carries userinfo, or when a credential header was
    /// supplied through [`header`](Self::header).
    pub fn build(self) -> Result<Config> {
        let base_url = self
            .base_url
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
            .trim_end_matches('/')
            .to_string();

        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            return Err(Error::Config(format!(
                "base_url must be http:// or https://, got {base_url:?}"
            )));
        }
        if base_url.contains('@') {
            // userinfo in the authority is a credential in a URL, which
            // ends up in logs, proxies and Referer headers.
            return Err(Error::Config(
                "base_url must not contain credentials in the URL".to_string(),
            ));
        }

        let credential = match (self.api_key, self.bearer_token) {
            (Some(_), Some(_)) => {
                return Err(Error::Config(
                    "set an api_key or a bearer_token, not both: the gateway \
                     applies one and ignoring the other silently is worse than \
                     refusing"
                        .to_string(),
                ))
            }
            (Some(key), None) if key.trim().is_empty() => {
                return Err(Error::Config("api_key is empty".to_string()))
            }
            (None, Some(token)) if token.trim().is_empty() => {
                return Err(Error::Config("bearer_token is empty".to_string()))
            }
            (Some(key), None) => Some(Credential::ApiKey(key)),
            (None, Some(token)) => Some(Credential::BearerToken(token)),
            (None, None) => None,
        };

        if credential.is_some() && base_url.starts_with("http://") && !is_loopback(&base_url) {
            return Err(Error::Config(format!(
                "refusing to send a credential over plaintext to {base_url}. \
                 Use https://, or a loopback host for local testing."
            )));
        }

        for (name, _) in &self.extra_headers {
            if redaction::is_managed_credential_header(name) {
                return Err(Error::Config(format!(
                    "{name} cannot be set as an extra header: a credential \
                     supplied this way bypasses the plaintext and \
                     mutual-exclusion checks. Use api_key or bearer_token."
                )));
            }
        }

        Ok(Config {
            base_url,
            credential,
            connect_timeout: self.connect_timeout.unwrap_or(Duration::from_secs(10)),
            request_timeout: self.request_timeout.unwrap_or(Duration::from_secs(30)),
            stream_timeout: self.stream_timeout.unwrap_or(Duration::from_secs(300)),
            retry: self.retry.unwrap_or_default(),
            follow_redirects: self.follow_redirects,
            user_agent: self
                .user_agent
                .unwrap_or_else(|| format!("eventium-rust/{}", crate::contract::VERSION)),
            extra_headers: self.extra_headers,
            log_fn: self.log_fn,
        })
    }
}

/// Whether the authority is a loopback host, which is the only place a
/// plaintext credential is tolerated.
fn is_loopback(base_url: &str) -> bool {
    let rest = base_url
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.rfind(':') {
        // Strip the port, but not inside an IPv6 literal.
        Some(index) if !authority.contains(']') || index > authority.rfind(']').unwrap_or(0) => {
            &authority[..index]
        }
        _ => authority,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || host == "::1"
        || host
            .strip_prefix("127.")
            .is_some_and(|rest| rest.split('.').count() == 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_over_plaintext_is_refused() {
        let error = Config::builder()
            .base_url("http://api.eventium.ai")
            .api_key("evk_x")
            .build()
            .unwrap_err();
        assert!(matches!(error, Error::Config(_)));
    }

    #[test]
    fn loopback_is_exempt_and_only_loopback() {
        for host in [
            "http://localhost:8000",
            "http://127.0.0.1:1",
            "http://[::1]:9",
        ] {
            assert!(
                Config::builder()
                    .base_url(host)
                    .api_key("evk_x")
                    .build()
                    .is_ok(),
                "{host} should be allowed"
            );
        }
        // Not loopback, despite starting with the same characters.
        for host in ["http://127.evil.com", "http://localhost.evil.com"] {
            assert!(
                Config::builder()
                    .base_url(host)
                    .api_key("evk_x")
                    .build()
                    .is_err(),
                "{host} must not be treated as loopback"
            );
        }
    }

    #[test]
    fn plaintext_without_a_credential_is_fine() {
        assert!(Config::builder()
            .base_url("http://example.com")
            .build()
            .is_ok());
    }

    #[test]
    fn two_credentials_are_refused() {
        assert!(Config::builder()
            .api_key("a")
            .bearer_token("b")
            .build()
            .is_err());
    }

    #[test]
    fn a_credential_header_cannot_be_smuggled_in() {
        // Exactly the two this SDK manages, matching Python and C. The
        // redaction list is deliberately wider; the two do different jobs.
        for name in ["Authorization", "x-api-key", "X-API-KEY"] {
            assert!(
                Config::builder().header(name, "v").build().is_err(),
                "{name} must be refused as an extra header"
            );
        }
        assert!(
            Config::builder().header("Cookie", "v").build().is_ok(),
            "Cookie is redacted, not refused: a session cookie against a dev \
             gateway is a legitimate thing to send"
        );
    }

    #[test]
    fn a_url_credential_is_refused() {
        assert!(Config::builder()
            .base_url("https://user:pass@api.eventium.ai")
            .build()
            .is_err());
    }

    #[test]
    fn debug_never_prints_a_credential() {
        let config = Config::builder()
            .api_key("evk_live_SECRET")
            .build()
            .unwrap();
        let text = format!("{config:?}");
        assert!(
            !text.contains("SECRET"),
            "credential leaked into Debug: {text}"
        );
        assert!(text.contains("redacted"));
    }
}
