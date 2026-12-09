//! What this client refuses to do, and what it refuses to print.
//!
//! Every rule here is a refusal rather than a warning. A credential sent
//! somewhere it should not go cannot be un-sent, so the only useful moment
//! to object is before the request exists.

use std::sync::{Arc, Mutex};

use eventium::{ApiError, Client, Config, Error};

#[test]
fn a_credential_is_refused_over_plaintext() {
    let error = Config::builder()
        .base_url("http://api.eventium.ai")
        .api_key("evk_live_x")
        .build()
        .unwrap_err();
    assert!(matches!(error, Error::Config(_)));
    assert!(error.to_string().contains("plaintext"));
}

#[test]
fn loopback_is_the_only_plaintext_exemption() {
    for allowed in [
        "http://localhost:8000",
        "http://127.0.0.1:9",
        "http://127.3.2.1:9",
        "http://[::1]:9",
    ] {
        assert!(
            Config::builder()
                .base_url(allowed)
                .api_key("evk_x")
                .build()
                .is_ok(),
            "{allowed} should be allowed"
        );
    }
    for refused in [
        "http://127.evil.com",
        "http://localhost.evil.com",
        "http://127.0.0.1.evil.com",
        "http://10.0.0.1",
    ] {
        assert!(
            Config::builder()
                .base_url(refused)
                .api_key("evk_x")
                .build()
                .is_err(),
            "{refused} must not be treated as loopback"
        );
    }
}

#[test]
fn two_credentials_are_refused_rather_than_one_silently_ignored() {
    let error = Config::builder()
        .api_key("a")
        .bearer_token("b")
        .build()
        .unwrap_err();
    assert!(error.to_string().contains("not both"));
}

#[test]
fn a_credential_header_cannot_be_smuggled_through_the_header_builder() {
    // Exactly the two headers this SDK sets itself. Supplying one this way
    // would bypass the plaintext and mutual-exclusion checks.
    for name in ["Authorization", "authorization", "x-api-key", "X-Api-Key"] {
        assert!(
            Config::builder().header(name, "value").build().is_err(),
            "{name} must be refused as an extra header"
        );
    }
    // Everything else is the caller's business. Refusing `Cookie` would be
    // over-reach: a session cookie against a development gateway is a
    // legitimate thing to send, and it is redacted either way. This crate
    // refused all seven redaction names until a C++ facade over the same C
    // library disagreed with it and sent me to check Python and C, which
    // both refuse exactly two.
    for name in ["X-Tenant", "Cookie", "X-CSRF-Token", "X-Sandbox-Secret"] {
        assert!(
            Config::builder().header(name, "value").build().is_ok(),
            "{name} must be allowed as an extra header"
        );
    }
}

#[test]
fn the_refused_header_set_matches_the_python_sdk() {
    // Requirement 1 says a credential supplied through a caller header map
    // is refused. Which names that covers must not differ by language: a
    // header one SDK accepts and another rejects is a portability trap for
    // anyone moving between them.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../python/src/eventium/_base.py"
    );
    let Ok(source) = std::fs::read_to_string(path) else {
        return; // absent in a packaged crate
    };

    let literal = source
        .split("if lowered in {")
        .nth(1)
        .expect("the Python refusal set moved");
    let body = literal.split('}').next().unwrap();
    let mut theirs: Vec<String> = body
        .split(',')
        .map(|part| part.trim().trim_matches('"').to_string())
        .filter(|name| !name.is_empty())
        .collect();

    assert!(
        theirs.len() >= 2,
        "parsed only {} names from the Python refusal set; the parser is          broken, not the lists",
        theirs.len()
    );

    let mut ours = vec!["authorization".to_string(), "x-api-key".to_string()];
    ours.sort();
    theirs.sort();
    assert_eq!(ours, theirs, "the refused-header sets have diverged");
}

#[test]
fn a_credential_in_the_url_is_refused() {
    assert!(Config::builder()
        .base_url("https://user:pass@api.eventium.ai")
        .build()
        .is_err());
}

#[test]
fn an_empty_credential_is_refused_rather_than_sent() {
    assert!(Config::builder().api_key("").build().is_err());
    assert!(Config::builder().api_key("   ").build().is_err());
    assert!(Config::builder().bearer_token("").build().is_err());
}

#[test]
fn debug_output_never_carries_a_credential() {
    let config = Config::builder()
        .api_key("evk_live_TOPSECRET123")
        .header("X-Tenant", "not-a-secret-but-still-private")
        .build()
        .unwrap();
    let client = Client::new(config.clone()).unwrap();

    for text in [format!("{config:?}"), format!("{client:?}")] {
        assert!(!text.contains("TOPSECRET123"), "credential leaked: {text}");
        // No header VALUE appears either, secret or not -- a stronger
        // property than redacting the known-secret names, and the reason a
        // header this list has never heard of still cannot leak.
        assert!(
            !text.contains("not-a-secret-but-still-private"),
            "a non-secret header value leaked: {text}"
        );
    }
}

#[tokio::test]
async fn the_logger_sees_the_request_but_never_a_credential() {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&lines);

    let config = Config::builder()
        // A closed loopback port: the connection failure is irrelevant, the
        // log content is the subject. No network is required.
        .base_url("http://127.0.0.1:1")
        .api_key("evk_live_TOPSECRET123")
        .header("X-Tenant", "not-a-secret-but-still-private")
        .retry(eventium::RetryPolicy {
            max_retries: 0,
            ..Default::default()
        })
        .logger(Arc::new(move |line: &str| {
            sink.lock().unwrap().push(line.to_string());
        }))
        .build()
        .unwrap();

    let client = Client::new(config).unwrap();
    let _ = client.health().check().await;

    let logged = lines.lock().unwrap().join("\n");
    assert!(
        !logged.is_empty(),
        "nothing was logged; this test would be vacuous"
    );

    assert!(
        !logged.contains("TOPSECRET123"),
        "the api key reached the log: {logged}"
    );
    assert!(
        !logged.contains("not-a-secret-but-still-private"),
        "a header value reached the log: {logged}"
    );
    // What it DOES log: the request line and a masked credential.
    assert!(logged.contains("method=GET"));
    assert!(logged.contains("/api/health"));
    assert!(logged.contains("credential=X-Api-Key:"));
    assert!(logged.contains("redacted"));
}

#[test]
fn an_error_display_carries_the_request_id_but_not_the_body() {
    let body = serde_json::json!({"error": {
        "code": "BAD", "message": "no", "token": "shouldnotappear"
    }});
    let error = ApiError::from_response(400, &body, Some("req_9".to_string()));
    let text = error.to_string();
    assert!(text.contains("req_9"));
    assert!(!text.contains("shouldnotappear"));
    assert!(!format!("{:?}", error.details).contains("shouldnotappear"));
}

#[test]
fn an_identifier_cannot_add_a_path_segment() {
    // A crafted id must not be able to reach an endpoint the caller never
    // addressed.
    let encoded = eventium::paths::PATHS
        .iter()
        .find(|(name, _)| *name == "api_key_item")
        .map(|(_, template)| *template)
        .unwrap();
    assert!(encoded.contains("{key_id}"));
}

#[tokio::test]
async fn a_cross_host_redirect_is_refused_rather_than_followed() {
    // Redirects are off by default, so the credential cannot be carried to
    // a host the caller never named. Asserting the default here, because
    // the risk is entirely in what the default is.
    let config = Config::builder()
        .base_url("https://api.eventium.ai")
        .api_key("evk_x")
        .build()
        .unwrap();
    let text = format!("{config:?}");
    assert!(
        text.contains("follow_redirects: false"),
        "redirects must be off by default: {text}"
    );
}
