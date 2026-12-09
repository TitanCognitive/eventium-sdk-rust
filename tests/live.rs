//! Checks against the real gateway.
//!
//! `#[ignore]`d by default, exactly as `pytest -m live` and
//! `npm run test:live` are. Run them with:
//!
//! ```text
//! cargo test --test live -- --ignored --nocapture
//! ```
//!
//! The checks below that need no credential run anywhere. The ones that do
//! **skip** when `EVENTIUM_API_KEY` is unset, and say so. A skip is the
//! honest outcome for a check that could not run; asserting something
//! weaker so the suite stays green would be a fabricated pass.

use eventium::{resources::Health, Client, Config, Error};

fn public_client() -> Client {
    let config = Config::builder()
        .base_url(
            std::env::var("EVENTIUM_BASE_URL")
                .unwrap_or_else(|_| "https://api.eventium.ai".to_string()),
        )
        .build()
        .expect("a credential-free config is always valid");
    Client::new(config).expect("client")
}

/// `None` when no credential is configured, with the reason printed.
fn authed_client(check: &str) -> Option<Client> {
    match std::env::var("EVENTIUM_API_KEY") {
        Ok(key) if !key.is_empty() => Some(
            Client::new(
                Config::builder()
                    .from_env()
                    .api_key(key)
                    .build()
                    .expect("config"),
            )
            .expect("client"),
        ),
        _ => {
            println!("SKIP {check}: EVENTIUM_API_KEY is not set");
            None
        }
    }
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn health_answers_and_reports_ok() {
    let client = public_client();
    let health = client.health().check().await.expect("GET /api/health");
    assert!(
        Health::is_ok(&health),
        "the gateway reported unhealthy: {health:#}"
    );
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn health_dependencies_answer() {
    let client = public_client();
    let deps = client
        .health()
        .dependencies()
        .await
        .expect("GET /api/health/deps");
    assert!(
        deps.is_object() || deps.is_array(),
        "unexpected shape: {deps:#}"
    );
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn public_config_answers() {
    let client = public_client();
    let config = client
        .platform()
        .config()
        .await
        .expect("GET /api/public-config");
    assert!(config.is_object(), "unexpected shape: {config:#}");
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn the_live_contract_still_matches_the_pin() {
    // Not a drift check -- check_drift.py does that properly. This asserts
    // the one thing a client must not get wrong: that the version it claims
    // to implement is the version being served.
    let client = public_client();
    let request = eventium::Request::new("GET", "/api/openapi.json");
    let live = client.send(request).await.expect("GET /api/openapi.json");
    let served = live
        .get("info")
        .and_then(|info| info.get("version"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert_eq!(
        served,
        eventium::contract::version(),
        "the gateway is serving a different contract version than this build pins"
    );
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn an_unauthenticated_call_is_a_typed_401_not_an_unknown_error() {
    // The flat credential-layer dialect, live. This is the one the
    // documented envelope does not describe, and the reason a client that
    // understands only the documented shape reports every auth failure as
    // "unknown error".
    let client = public_client();
    let error = client
        .api_keys()
        .list()
        .await
        .expect_err("an unauthenticated list must fail");

    let api = error.api().expect("should be an API error");
    assert_eq!(api.status, 401, "expected 401, got {api}");
    assert!(
        !api.message.is_empty(),
        "a 401 with no message means the dialect was not parsed"
    );
    assert!(!api.retryable, "a 401 must never be retryable");
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn an_unrouted_path_is_typed_too() {
    // The framework's own {"code": 405, "message": ...} dialect.
    let client = public_client();
    let request = eventium::Request::new("GET", "/api/definitely-not-a-route-9f3a");
    let error = client.send(request).await.expect_err("should not route");
    match error {
        Error::Api(api) => {
            assert!(
                (400..500).contains(&api.status),
                "expected a 4xx, got {}",
                api.status
            );
            assert!(!api.code.is_empty());
        }
        other => panic!("expected an API error, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn a_rejected_credential_is_reported_without_echoing_it() {
    let config = Config::builder()
        .base_url("https://api.eventium.ai")
        .api_key("evk_live_NOTAREALKEY_000111")
        .build()
        .expect("config");
    let client = Client::new(config).expect("client");

    let error = client
        .api_keys()
        .list()
        .await
        .expect_err("a bad key must fail");
    let text = format!("{error}");
    assert!(
        !text.contains("NOTAREALKEY"),
        "the rejected credential was echoed back into the error: {text}"
    );
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn verify_credential_distinguishes_a_bad_key_from_an_outage() {
    let config = Config::builder()
        .base_url("https://api.eventium.ai")
        .api_key("evk_live_NOTAREALKEY_000111")
        .build()
        .expect("config");
    let client = Client::new(config).expect("client");

    // A genuine 401 is Ok(false). Anything else must be an Err, because
    // "the gateway is down" and "your key is wrong" are different answers.
    match client.me().verify_credential().await {
        Ok(false) => {}
        Ok(true) => panic!("a fabricated key was accepted"),
        Err(error) => panic!("expected Ok(false) for a 401, got {error}"),
    }
}

// ----------------------------------------------- authorised, and skipped

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn scopes_are_readable_with_a_credential() {
    let Some(client) = authed_client("scopes_are_readable_with_a_credential") else {
        return;
    };
    let scopes = client.me().scopes().await.expect("GET /api/me/scopes");
    println!("{} addressable scope(s)", scopes.len());
}

#[tokio::test]
#[ignore = "hits the real gateway"]
async fn the_api_keys_collection_is_readable_with_a_credential() {
    // The live form of SDK-DEFECT-01. An empty result here is legitimate --
    // an account may genuinely have no keys -- so this asserts the call
    // succeeds and the shape is a collection, NOT that it is non-empty.
    // Asserting non-empty would fail honestly-empty accounts, and asserting
    // nothing would be the defect all over again.
    let Some(client) = authed_client("the_api_keys_collection_is_readable_with_a_credential")
    else {
        return;
    };
    let keys = client.api_keys().list().await.expect("GET /api/api-keys");
    println!("{} API key(s) visible", keys.len());
}
