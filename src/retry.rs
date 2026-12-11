//! When a request may be sent again, and how long to wait.
//!
//! The rule that matters is the second one. A non-idempotent request that
//! failed **transiently** may already have been applied — the gateway could
//! have processed it and lost the response — so replaying it risks a silent
//! duplicate. A duplicate charge is worse than a visible error, so this SDK
//! does not retry one unless the caller supplied an idempotency key or the
//! server itself said `retryable: true`.

use std::time::Duration;

use rand::Rng;

use crate::config::RetryPolicy;
use crate::error::Error;

/// HTTP methods that may be replayed freely.
fn is_idempotent(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "OPTIONS" | "PUT" | "DELETE"
    )
}

/// Whether `error` permits another attempt.
pub(crate) fn should_retry(
    error: &Error,
    method: &str,
    idempotency_key: Option<&str>,
    attempt: u32,
    policy: &RetryPolicy,
) -> bool {
    if attempt >= policy.max_retries {
        return false;
    }
    if !error.is_retryable() {
        return false;
    }
    if is_idempotent(method) || idempotency_key.is_some() {
        return true;
    }
    // Non-idempotent, no key: only an explicit server statement unlocks a
    // replay. An inferred `retryable` is this SDK's guess, and guessing is
    // not a good enough reason to risk applying a write twice.
    match error.api() {
        Some(api) => api.retryable_stated && api.retryable,
        None => false,
    }
}

/// How long to wait before attempt `attempt` (zero-based).
///
/// Full jitter: uniform over `[0, capped_exponential]` rather than
/// `capped/2 + jitter`. Full jitter spreads a thundering herd properly;
/// the half-and-jitter variant leaves every client waking in the same
/// second half of the window.
pub(crate) fn backoff(
    policy: &RetryPolicy,
    attempt: u32,
    retry_after: Option<Duration>,
) -> Duration {
    if let Some(stated) = retry_after {
        // Honoured, but capped: a mistaken or hostile Retry-After must not
        // be able to park a caller for an hour.
        return stated.min(policy.max_retry_after);
    }
    let exponential = policy
        .initial_backoff
        .saturating_mul(2u32.saturating_pow(attempt.min(16)));
    let ceiling = exponential.min(policy.max_backoff);
    let millis = ceiling.as_millis() as u64;
    if millis == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(rand::thread_rng().gen_range(0..=millis))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ApiError;
    use serde_json::Value;

    fn api_error(status: u16, body: &Value) -> Error {
        Error::Api(Box::new(ApiError::from_response(status, body, None)))
    }

    #[test]
    fn a_post_is_not_replayed_on_an_inferred_retryable() {
        let error = api_error(503, &Value::Null);
        assert!(error.is_retryable());
        assert!(
            !should_retry(&error, "POST", None, 0, &RetryPolicy::default()),
            "a write with no idempotency key must not be replayed on a guess"
        );
    }

    #[test]
    fn a_post_is_replayed_when_the_server_stated_it() {
        let body = serde_json::json!({"error": {"code": "X", "retryable": true}});
        let error = api_error(503, &body);
        assert!(should_retry(
            &error,
            "POST",
            None,
            0,
            &RetryPolicy::default()
        ));
    }

    #[test]
    fn a_post_is_replayed_with_an_idempotency_key() {
        let error = api_error(503, &Value::Null);
        assert!(should_retry(
            &error,
            "POST",
            Some("k"),
            0,
            &RetryPolicy::default()
        ));
    }

    #[test]
    fn a_get_is_replayed_freely() {
        let error = api_error(502, &Value::Null);
        assert!(should_retry(
            &error,
            "GET",
            None,
            0,
            &RetryPolicy::default()
        ));
    }

    #[test]
    fn a_400_is_never_replayed() {
        let error = api_error(400, &Value::Null);
        assert!(!should_retry(
            &error,
            "GET",
            None,
            0,
            &RetryPolicy::default()
        ));
    }

    #[test]
    fn the_attempt_budget_is_respected() {
        let error = api_error(503, &Value::Null);
        let policy = RetryPolicy::default();
        assert!(!should_retry(
            &error,
            "GET",
            None,
            policy.max_retries,
            &policy
        ));
    }

    #[test]
    fn backoff_is_bounded_and_actually_jittered() {
        let policy = RetryPolicy::default();
        let draws: Vec<Duration> = (0..6)
            .flat_map(|attempt| (0..40).map(move |_| backoff(&policy_for(), attempt, None)))
            .collect();

        // Assert the sample exists BEFORE asserting a property of every
        // member of it: `all` over an empty iterator is vacuously true, and
        // a bounds check that silently verifies nothing reads as green.
        assert_eq!(draws.len(), 240, "the sample itself must not be empty");
        assert!(draws.iter().all(|d| *d <= policy.max_backoff));

        let distinct = draws
            .iter()
            .map(|d| d.as_millis())
            .collect::<std::collections::HashSet<_>>();
        assert!(
            distinct.len() > 10,
            "full jitter must spread; got {} distinct values",
            distinct.len()
        );
    }

    fn policy_for() -> RetryPolicy {
        RetryPolicy::default()
    }

    #[test]
    fn retry_after_is_honoured_but_capped() {
        let policy = RetryPolicy::default();
        let waited = backoff(&policy, 0, Some(Duration::from_secs(3600)));
        assert_eq!(waited, policy.max_retry_after);
        let short = backoff(&policy, 0, Some(Duration::from_secs(2)));
        assert_eq!(short, Duration::from_secs(2));
    }
}
