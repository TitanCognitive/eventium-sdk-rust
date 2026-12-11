//! The HTTP client: one request, its retries, and the response.

use std::time::Duration;

use serde_json::Value;

use crate::config::{Config, ConfigBuilder};
use crate::error::{ApiError, Error, Result};
use crate::redaction;
use crate::retry;

/// A request under construction.
pub struct Request {
    pub(crate) method: &'static str,
    pub(crate) path: String,
    pub(crate) query: Vec<(String, String)>,
    pub(crate) body: Option<Value>,
    pub(crate) idempotency_key: Option<String>,
    pub(crate) request_id: Option<String>,
    pub(crate) accept: &'static str,
}

impl Request {
    /// Describe a request against an absolute gateway path.
    pub fn new(method: &'static str, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            query: Vec::new(),
            body: None,
            idempotency_key: None,
            request_id: None,
            accept: "application/json",
        }
    }

    /// Add a query parameter. Name and value are percent-encoded.
    pub fn query(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }

    /// Add a query parameter only when `value` is `Some` and non-empty.
    pub fn query_opt(self, name: &str, value: Option<&str>) -> Self {
        match value {
            Some(text) if !text.is_empty() => self.query(name, text),
            _ => self,
        }
    }

    /// Set the JSON request body.
    pub fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    /// Sent as `Idempotency-Key`, and it unlocks retrying a write. Without
    /// one, a non-idempotent request is not replayed on a transient failure
    /// unless the server itself said it was safe.
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Sent as `X-Request-ID`; the gateway echoes it into error envelopes.
    pub fn request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }
}

/// An Eventium API client.
///
/// Cheap to clone — clones share one connection pool. Safe to share across
/// tasks and threads: `Send + Sync` is proved by the compiler here rather
/// than asserted, which is the main reason this crate is native and not a
/// binding to the C library.
#[derive(Clone, Debug)]
pub struct Client {
    pub(crate) http: reqwest::Client,
    pub(crate) config: std::sync::Arc<Config>,
}

impl Client {
    /// A client from an API key, with every other default.
    pub fn with_api_key(key: impl Into<String>) -> Result<Self> {
        Self::new(Config::builder().api_key(key).build()?)
    }

    /// A client configured entirely from the environment.
    pub fn from_env() -> Result<Self> {
        Self::new(Config::builder().from_env().build()?)
    }

    /// Start building a configuration for a client.
    pub fn builder() -> ConfigBuilder {
        Config::builder()
    }

    /// Build a client from a validated [`Config`].
    ///
    /// # Errors
    /// Returns [`Error::Transport`] if the underlying HTTP client cannot be
    /// constructed, which in practice means a TLS backend that failed to
    /// initialise.
    pub fn new(config: Config) -> Result<Self> {
        // Redirects are handled here, not by reqwest, so that refusing one
        // produces a typed error naming the destination instead of a
        // generic transport failure. Following a cross-host redirect would
        // resend the credential to a host the caller never named.
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(config.connect_timeout)
            .user_agent(config.user_agent.clone())
            .build()
            .map_err(Error::Transport)?;

        Ok(Self {
            http,
            config: std::sync::Arc::new(config),
        })
    }

    /// The resolved gateway base URL.
    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }

    /// Whether a credential is *configured*. Not whether it is accepted —
    /// only a request establishes that, and `me().verify_credential()` is
    /// the cheap way to ask.
    pub fn is_authenticated(&self) -> bool {
        self.config.credential.is_some()
    }

    pub(crate) fn log(&self, line: &str) {
        if let Some(sink) = &self.config.log_fn {
            sink(line);
        }
    }

    pub(crate) fn url_for(&self, request: &Request) -> String {
        let mut url = format!("{}{}", self.config.base_url, request.path);
        if !request.query.is_empty() {
            let encoded: Vec<String> = request
                .query
                .iter()
                .map(|(name, value)| {
                    format!(
                        "{}={}",
                        crate::paths::percent_encode(name),
                        crate::paths::percent_encode(value)
                    )
                })
                .collect();
            url.push('?');
            url.push_str(&encoded.join("&"));
        }
        url
    }

    pub(crate) fn apply_headers(
        &self,
        mut builder: reqwest::RequestBuilder,
        request: &Request,
    ) -> reqwest::RequestBuilder {
        builder = builder.header("Accept", request.accept);
        for (name, value) in &self.config.extra_headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if let Some(credential) = &self.config.credential {
            let (name, value) = credential.header();
            builder = builder.header(name, value);
        }
        if let Some(key) = &request.idempotency_key {
            builder = builder.header("Idempotency-Key", key.as_str());
        }
        if let Some(id) = &request.request_id {
            builder = builder.header("X-Request-ID", id.as_str());
        }
        builder
    }

    /// Send a request and parse its JSON body.
    pub async fn send(&self, request: Request) -> Result<Value> {
        let url = self.url_for(&request);
        let mut attempt: u32 = 0;

        loop {
            self.log(&format!(
                "eventium request method={} url={} credential={} body_bytes={} attempt={}",
                request.method,
                url,
                match &self.config.credential {
                    // The header NAME plus a mask. Never the value, and
                    // never any other header's value -- see redaction.rs.
                    Some(credential) => format!(
                        "{}:{}",
                        credential.header_name(),
                        redaction::mask(&credential.header().1)
                    ),
                    None => "none".to_string(),
                },
                request
                    .body
                    .as_ref()
                    .map(|b| b.to_string().len())
                    .unwrap_or(0),
                attempt
            ));

            let mut builder = self.http.request(
                reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|_| {
                    Error::InvalidArgument(format!("bad method {}", request.method))
                })?,
                &url,
            );
            builder = self.apply_headers(builder, &request);
            if let Some(body) = &request.body {
                builder = builder.json(body);
            }

            let outcome =
                match tokio::time::timeout(self.config.request_timeout, builder.send()).await {
                    Err(_) => Err(Error::Timeout(self.config.request_timeout)),
                    Ok(Err(transport)) => Err(Error::Transport(transport)),
                    Ok(Ok(response)) => self.read(response).await,
                };

            let error = match outcome {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };

            let retry_after = error
                .api()
                .and_then(|api| api.retry_after_seconds)
                .map(Duration::from_secs_f64);

            if !retry::should_retry(
                &error,
                request.method,
                request.idempotency_key.as_deref(),
                attempt,
                &self.config.retry,
            ) {
                return Err(error);
            }

            let wait = retry::backoff(&self.config.retry, attempt, retry_after);
            self.log(&format!(
                "eventium retry attempt={} in={}ms reason={}",
                attempt + 1,
                wait.as_millis(),
                error
            ));
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    /// Turn a response into a value or a typed error.
    async fn read(&self, response: reqwest::Response) -> Result<Value> {
        let status = response.status().as_u16();
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);

        if (300..400).contains(&status) {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_string();
            if !self.config.follow_redirects {
                self.log(&format!("eventium refused a redirect to {location}"));
                return Err(Error::UnexpectedRedirect(location));
            }
            // Even when enabled, only same-origin. A redirect that changes
            // host would carry the credential somewhere the caller never
            // named, which is the whole risk.
            if !location.starts_with(&self.config.base_url) {
                self.log(&format!(
                    "eventium refused a cross-origin redirect to {location}"
                ));
                return Err(Error::UnexpectedRedirect(location));
            }
        }

        let retry_after_header = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.trim().parse::<f64>().ok());

        let text = response.text().await.map_err(Error::Transport)?;
        let parsed: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::Null)
        };

        if (200..300).contains(&status) {
            return Ok(parsed);
        }

        let mut api = ApiError::from_response(status, &parsed, request_id);
        if api.retry_after_seconds.is_none() {
            api.retry_after_seconds = retry_after_header;
        }
        Err(Error::Api(Box::new(api)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_value_cannot_inject_a_parameter() {
        let client = Client::with_api_key("evk_x").unwrap();
        let request = Request::new("GET", "/api/health").query("a", "1&b=2");
        let url = client.url_for(&request);
        assert!(url.ends_with("/api/health?a=1%26b%3D2"), "got {url}");
    }

    #[test]
    fn client_is_send_and_sync() {
        // Proved by the compiler rather than asserted in a comment. This is
        // the guarantee a C binding could only promise.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Client>();
    }

    #[test]
    fn debug_on_a_client_never_prints_a_credential() {
        let client = Client::with_api_key("evk_live_SECRET").unwrap();
        let text = format!("{client:?}");
        assert!(!text.contains("SECRET"), "credential leaked: {text}");
    }
}
