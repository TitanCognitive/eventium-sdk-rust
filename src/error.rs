//! One error type over three wire dialects.
//!
//! The gateway speaks three, and documents one:
//!
//! 1. `eventium.error.v1` — `{"error": {"code", "message", "retryable", …}}`,
//!    the documented envelope.
//! 2. A **flat** `{"error": "Invalid API key"}`, produced by the credential
//!    layer *before any handler runs*. Every 401 looks like this.
//! 3. The web framework's own `{"code": 405, "message": …}` for a path the
//!    gateway does not route.
//!
//! A client that understands only the documented envelope reports every
//! authentication failure as "unknown error". [`ApiError::from_response`]
//! normalises all three.
//!
//! [`ApiError::retryable_stated`] is the field worth knowing about. The
//! gateway answers `503` both for a transient failure *and* for a permanent
//! fail-closed entitlement gate, so "retryable" is only trustworthy when the
//! server actually said it. When it did not, this SDK infers a value from
//! the status and records that it inferred it — rather than presenting a
//! guess as a statement, which is how a client retries forever against a
//! gate that will never open.

use serde_json::Value;
use std::fmt;

use crate::redaction;

/// A non-2xx response, normalised.
#[derive(Debug, Clone)]
pub struct ApiError {
    /// The HTTP status.
    pub status: u16,
    /// The server's code, or a synthetic `HTTP_<status>` when it gave none.
    pub code: String,
    /// A human-readable message, normalised across all three dialects.
    pub message: String,
    /// Whether a retry may succeed. Read with `retryable_stated`.
    pub retryable: bool,
    /// `true` when the **server** said so; `false` when this SDK inferred it.
    pub retryable_stated: bool,
    /// The gateway's correlation id, from the header or the envelope. Quote
    /// it when reporting a problem; it is how the other side finds the turn.
    pub request_id: Option<String>,
    /// The capability a 403 named, when it named one.
    pub capability: Option<String>,
    /// A server-stated wait before retrying, in seconds.
    pub retry_after_seconds: Option<f64>,
    /// The remaining fields of the error object, with secrets redacted.
    pub details: Value,
}

impl ApiError {
    /// ```
    /// use eventium::ApiError;
    /// use serde_json::json;
    ///
    /// // The flat credential-layer dialect: every 401 looks like this.
    /// let error = ApiError::from_response(401, &json!({"error": "Invalid API key"}), None);
    /// assert_eq!(error.message, "Invalid API key");
    /// assert!(!error.retryable);
    ///
    /// // A 503 is retryable by inference -- but the server did not say so,
    /// // and a fail-closed entitlement gate also answers 503.
    /// let gate = ApiError::from_response(503, &json!(null), None);
    /// assert!(gate.retryable);
    /// assert!(!gate.retryable_stated);
    /// ```
    ///
    /// Normalise a non-2xx response body. `body` is the parsed JSON, or
    /// `Value::Null` when the body was empty or not JSON at all — which is
    /// itself common for a gateway error page.
    pub fn from_response(status: u16, body: &Value, request_id: Option<String>) -> Self {
        let mut error = ApiError {
            status,
            code: String::new(),
            message: String::new(),
            retryable: false,
            retryable_stated: false,
            request_id,
            capability: None,
            retry_after_seconds: None,
            details: Value::Null,
        };

        match body.get("error") {
            // Dialect 1: the documented envelope.
            Some(Value::Object(detail)) => {
                error.code = string_at(detail, "code");
                error.message = string_at(detail, "message");
                if let Some(Value::Bool(stated)) = detail.get("retryable") {
                    error.retryable = *stated;
                    error.retryable_stated = true;
                }
                error.capability = non_empty(string_at(detail, "capability"));
                if error.request_id.is_none() {
                    error.request_id = non_empty(string_at(detail, "request_id"));
                }
                error.retry_after_seconds = detail.get("retry_after").and_then(Value::as_f64);
                error.details = redaction::redact_body(&Value::Object(detail.clone()));
            }
            // Dialect 2: the flat credential-layer string.
            Some(Value::String(text)) => {
                error.message = text.clone();
            }
            _ => {
                // Dialect 3: the framework's own shape. Its `code` is an
                // integer status, not a string code, so it is not used as
                // one -- doing that would produce codes like "405" that
                // collide with nothing and mean nothing.
                error.message = string_at_value(body, "message");
            }
        }

        if error.message.is_empty() {
            error.message = format!("HTTP {status}");
        }
        if error.code.is_empty() {
            error.code = format!("HTTP_{status}");
        }
        if !error.retryable_stated {
            error.retryable = status_is_retryable(status);
        }
        error
    }

    /// Whether a retry is permitted for an idempotent request.
    pub fn is_retryable(&self) -> bool {
        self.retryable
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{} {}] {}", self.status, self.code, self.message)?;
        if let Some(request_id) = &self.request_id {
            write!(f, " (request_id={request_id})")?;
        }
        Ok(())
    }
}

/// Statuses this SDK will retry when the server made no statement.
///
/// 503 is here, and that is exactly why `retryable_stated` exists: a 503
/// from a fail-closed entitlement gate is permanent, and only the server can
/// tell us which kind it is.
fn status_is_retryable(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

fn string_at(map: &serde_json::Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn string_at_value(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn non_empty(text: String) -> Option<String> {
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Everything this crate can fail with.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A local misconfiguration. No request was sent.
    #[error("configuration error: {0}")]
    Config(String),

    /// An argument was empty or malformed. No request was sent.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    /// No HTTP response was produced.
    #[error("transport error: {0}")]
    Transport(#[source] reqwest::Error),

    /// A timeout elapsed.
    #[error("timed out after {0:?}")]
    Timeout(std::time::Duration),

    /// A non-2xx response.
    ///
    /// Boxed: `ApiError` carries nine fields including a `serde_json::Value`,
    /// and an unboxed variant would make every `Result` in this crate -- the
    /// successful ones included -- as wide as the largest failure.
    #[error("{0}")]
    Api(Box<ApiError>),

    /// A 2xx body was not what the contract describes.
    #[error("could not decode the response: {0}")]
    Decode(String),

    /// A stream failed *after* its 200. A 200 is not a completed turn.
    #[error("stream error: {0}")]
    Stream(String),

    /// The caller cancelled.
    #[error("cancelled")]
    Cancelled,

    /// A redirect was refused. Following it would have sent the credential
    /// to a host the caller never named.
    #[error("refused a redirect to {0}")]
    UnexpectedRedirect(String),
}

impl Error {
    /// The API error, when this was one.
    pub fn api(&self) -> Option<&ApiError> {
        match self {
            Error::Api(error) => Some(error),
            _ => None,
        }
    }

    /// The HTTP status, when this was an API error.
    pub fn status(&self) -> Option<u16> {
        self.api().map(|error| error.status)
    }

    /// The error code, when this was an API error.
    pub fn code(&self) -> Option<&str> {
        self.api().map(|error| error.code.as_str())
    }

    /// Whether retrying could help. Transport failures and timeouts qualify;
    /// an API error answers for itself.
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Api(error) => error.retryable,
            Error::Transport(_) | Error::Timeout(_) => true,
            _ => false,
        }
    }
}

/// A `Result` whose error is this crate's.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_documented_envelope_is_read_in_full() {
        let body = json!({"error": {
            "code": "CAPABILITY_DENIED", "message": "nope",
            "retryable": false, "capability": "chat.write",
            "request_id": "req_1"
        }});
        let error = ApiError::from_response(403, &body, None);
        assert_eq!(error.code, "CAPABILITY_DENIED");
        assert_eq!(error.capability.as_deref(), Some("chat.write"));
        assert_eq!(error.request_id.as_deref(), Some("req_1"));
        assert!(error.retryable_stated);
        assert!(!error.retryable);
    }

    #[test]
    fn the_flat_credential_dialect_is_a_message_not_an_unknown_error() {
        let error = ApiError::from_response(401, &json!({"error": "Invalid API key"}), None);
        assert_eq!(error.message, "Invalid API key");
        assert_eq!(error.code, "HTTP_401");
        assert!(!error.retryable_stated);
        assert!(!error.retryable);
    }

    #[test]
    fn the_framework_dialect_does_not_become_a_string_code() {
        let error = ApiError::from_response(405, &json!({"code": 405, "message": "nope"}), None);
        assert_eq!(error.message, "nope");
        // Not "405": an integer status is not an error code.
        assert_eq!(error.code, "HTTP_405");
    }

    #[test]
    fn an_unstated_503_is_retryable_but_not_stated() {
        let error = ApiError::from_response(503, &Value::Null, None);
        assert!(error.retryable);
        assert!(
            !error.retryable_stated,
            "a 503 from a fail-closed gate is permanent; only the server knows which it is"
        );
    }

    #[test]
    fn a_stated_false_beats_the_status_inference() {
        let body = json!({"error": {"code": "ENTITLEMENT_CLOSED", "retryable": false}});
        let error = ApiError::from_response(503, &body, None);
        assert!(!error.retryable);
        assert!(error.retryable_stated);
    }

    #[test]
    fn details_are_redacted() {
        let body = json!({"error": {"code": "X", "message": "m", "token": "sh"}});
        let error = ApiError::from_response(400, &body, None);
        assert!(!error.details.to_string().contains("\"sh\""));
    }
}
