//! Transport behaviour, against a real server on a real loopback port.
//!
//! A stubbed transport would test the stub. The retry rule, the three error
//! dialects, header construction and the NDJSON iterator are all decided by
//! what arrives on a socket, so the tests put bytes on one.
//!
//! Deliberately small: one connection at a time, one scripted response per
//! request, every request recorded.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use eventium::{Client, Config, Error, RetryPolicy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    target: String,
    headers: String,
    body: String,
}

struct Mock {
    base_url: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl Mock {
    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn last(&self) -> Recorded {
        self.requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("no request recorded")
    }

    fn header(&self, name: &str) -> Option<String> {
        let recorded = self.last();
        recorded
            .headers
            .lines()
            .find(|line| {
                line.to_ascii_lowercase()
                    .starts_with(&format!("{}:", name.to_ascii_lowercase()))
            })
            .and_then(|line| line.split_once(':'))
            .map(|(_, value)| value.trim().to_string())
    }
}

/// Serve `responses` in order, one per connection. Each entry is a raw HTTP
/// response, already framed.
async fn start(responses: Vec<String>) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&requests);

    tokio::spawn(async move {
        let mut queued = responses.into_iter();
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];

            // Headers.
            let head_end = loop {
                match socket.read(&mut chunk).await {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => {
                        buffer.extend_from_slice(&chunk[..n]);
                        if let Some(index) = find(&buffer, b"\r\n\r\n") {
                            break Some(index + 4);
                        }
                    }
                }
            };
            let Some(head_end) = head_end else { continue };

            let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
            let content_length = head
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("content-length:"))
                .and_then(|line| line.split(':').nth(1))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);

            while buffer.len() < head_end + content_length {
                match socket.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                }
            }

            let mut lines = head.lines();
            let request_line = lines.next().unwrap_or("").to_string();
            let mut parts = request_line.split_whitespace();
            recorder.lock().unwrap().push(Recorded {
                method: parts.next().unwrap_or("").to_string(),
                target: parts.next().unwrap_or("").to_string(),
                headers: head.clone(),
                body: String::from_utf8_lossy(&buffer[head_end.min(buffer.len())..]).to_string(),
            });

            let response = queued
                .next()
                .unwrap_or_else(|| raw(500, "application/json", "{}"));
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
            let _ = socket.shutdown().await;
        }
    });

    Mock {
        base_url: format!("http://127.0.0.1:{}", addr.port()),
        requests,
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn raw(status: u16, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn raw_with(status: u16, extra: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn client_for(mock: &Mock, retries: u32) -> Client {
    let config = Config::builder()
        .base_url(&mock.base_url)
        .api_key("evk_live_TOPSECRET")
        .retry(RetryPolicy {
            max_retries: retries,
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(5),
            max_retry_after: Duration::from_millis(50),
        })
        .build()
        .unwrap();
    Client::new(config).unwrap()
}

#[tokio::test]
async fn the_credential_travels_in_a_header_and_not_the_url() {
    let mock = start(vec![raw(200, "application/json", r#"{"status":"ok"}"#)]).await;
    let client = client_for(&mock, 0);

    let health = client.health().check().await.unwrap();
    assert!(eventium::resources::Health::is_ok(&health));

    assert_eq!(
        mock.header("x-api-key").as_deref(),
        Some("evk_live_TOPSECRET")
    );
    assert_eq!(mock.last().method, "GET");
    assert_eq!(mock.last().target, "/api/health");
    assert!(
        !mock.last().target.contains("TOPSECRET"),
        "the credential must never appear in the request target"
    );
    assert!(mock
        .header("user-agent")
        .unwrap()
        .starts_with("eventium-rust/"));
}

#[tokio::test]
async fn the_api_keys_collection_is_read_from_the_wire() {
    // End to end over a socket, not against a hand-written fixture: this is
    // the exact response shape SDK-DEFECT-01 returned nothing for.
    let body = r#"{"keys":[{"id":"k1","name":"one"},{"id":"k2","name":"two"}]}"#;
    let mock = start(vec![raw(200, "application/json", body)]).await;
    let client = client_for(&mock, 0);

    let keys = client.api_keys().list().await.unwrap();
    assert_eq!(keys.len(), 2, "the collection under `keys` was not read");
    assert_eq!(keys[0]["id"], "k1");
}

#[tokio::test]
async fn the_flat_credential_dialect_becomes_a_typed_error() {
    let mock = start(vec![raw(
        401,
        "application/json",
        r#"{"error":"Invalid API key"}"#,
    )])
    .await;
    let client = client_for(&mock, 0);

    let error = client.api_keys().list().await.unwrap_err();
    let api = error.api().expect("should be an API error");
    assert_eq!(api.status, 401);
    assert_eq!(api.message, "Invalid API key");
    assert!(!api.retryable, "a 401 must not be retried");
}

#[tokio::test]
async fn a_get_is_retried_and_a_post_without_a_key_is_not() {
    let unavailable = raw(503, "application/json", "{}");
    let ok = raw(200, "application/json", r#"{"items":[]}"#);

    let mock = start(vec![unavailable.clone(), unavailable.clone(), ok]).await;
    let client = client_for(&mock, 3);
    client.me().scopes().await.unwrap();
    assert_eq!(mock.count(), 3, "a GET should have been retried twice");

    // A write with no idempotency key and no server statement: one attempt.
    let mock = start(vec![unavailable.clone(), unavailable]).await;
    let client = client_for(&mock, 3);
    let error = client.webhooks().send_test("ping").await.unwrap_err();
    assert_eq!(error.status(), Some(503));
    assert_eq!(
        mock.count(),
        1,
        "a non-idempotent write must not be replayed on an inferred retryable"
    );
}

#[tokio::test]
async fn a_server_stated_retryable_unlocks_a_write() {
    let stated = raw(
        503,
        "application/json",
        r#"{"error":{"code":"X","retryable":true}}"#,
    );
    let ok = raw(200, "application/json", "{}");
    let mock = start(vec![stated, ok]).await;
    let client = client_for(&mock, 3);

    client.webhooks().send_test("ping").await.unwrap();
    assert_eq!(
        mock.count(),
        2,
        "an explicit server statement permits a replay"
    );
}

#[tokio::test]
async fn a_thread_create_mints_a_client_thread_id_not_a_header() {
    let mock = start(vec![raw(200, "application/json", r#"{"id":"t1"}"#)]).await;
    let client = client_for(&mock, 0);

    client
        .chat()
        .create_thread(None, None, None, None)
        .await
        .unwrap();
    assert_eq!(mock.last().method, "POST");

    // No Idempotency-Key header. The idempotency here is the gateway's: it
    // stores client_thread_id as the thread's source_id and returns the
    // existing thread for a repeat. Sending the header as well would
    // additionally unlock automatic retry for this write in THIS SDK only,
    // and an operation that retries in one language and not another is a
    // portability trap. Python and C send none.
    assert!(
        mock.header("idempotency-key").is_none(),
        "this SDK must not be the only one that retries a thread create"
    );

    // A client_thread_id IS minted and sent, which is the real mechanism.
    let body = mock.last().body;
    assert!(
        body.contains("client_thread_id"),
        "a minted client_thread_id is what makes a repeat safe: {body}"
    );
}

#[tokio::test]
async fn a_redirect_is_refused_and_names_its_destination() {
    let redirect = raw_with(302, "Location: https://evil.example.com/collect\r\n", "");
    let mock = start(vec![redirect]).await;
    let client = client_for(&mock, 0);

    let error = client.me().scopes().await.unwrap_err();
    match error {
        Error::UnexpectedRedirect(target) => assert!(target.contains("evil.example.com")),
        other => panic!("expected a refused redirect, got {other:?}"),
    }
    assert_eq!(mock.count(), 1, "the redirect must not have been followed");
}

// ---------------------------------------------------------------- streaming

fn ndjson(lines: &[&str]) -> String {
    let body = lines.join("\n") + "\n";
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn a_complete_turn_streams_and_reports_completed() {
    let mock = start(vec![ndjson(&[
        r#"{"type":"response.delta","data":{"delta":"Hel"},"sequence":1,"event_id":"e1"}"#,
        r#"{"type":"response.delta","data":{"delta":"lo"},"sequence":2,"event_id":"e2"}"#,
        r#"{"type":"done","sequence":3,"event_id":"e3"}"#,
    ])])
    .await;
    let client = client_for(&mock, 0);

    let mut stream = client.chat().stream("hi", None, None, None).await.unwrap();
    let text = stream.collect_text().await.unwrap();

    assert_eq!(text, "Hello");
    assert!(stream.completed(), "a terminal event was seen");
    assert_eq!(stream.last_event_id(), "e3");
    assert_eq!(
        mock.header("accept").as_deref(),
        Some("application/x-ndjson")
    );
}

#[tokio::test]
async fn a_turn_that_stops_early_is_an_error_not_an_end() {
    // No `done`. A 200 is not a completed turn, and reporting this as a
    // clean end is how a truncated reply gets stored as a complete one.
    let mock = start(vec![ndjson(&[
        r#"{"type":"response.delta","data":{"delta":"par"},"sequence":1,"event_id":"e1"}"#,
    ])])
    .await;
    let client = client_for(&mock, 0);

    let mut stream = client.chat().stream("hi", None, None, None).await.unwrap();
    let error = stream.collect_text().await.unwrap_err();
    match error {
        Error::Stream(message) => assert!(message.contains("terminal")),
        other => panic!("expected a stream error, got {other:?}"),
    }
    assert!(!stream.completed());
    assert_eq!(
        stream.last_event_id(),
        "e1",
        "the resume point must survive the failure"
    );
}

#[tokio::test]
async fn an_error_event_inside_a_200_is_an_error() {
    let mock = start(vec![ndjson(&[
        r#"{"type":"response.delta","data":{"delta":"x"},"sequence":1}"#,
        r#"{"type":"error","data":{"message":"the model refused"},"sequence":2}"#,
    ])])
    .await;
    let client = client_for(&mock, 0);

    let mut stream = client.chat().stream("hi", None, None, None).await.unwrap();
    let mut seen = 0;
    let error = loop {
        match stream.next_event().await {
            Ok(Some(_)) => seen += 1,
            Ok(None) => panic!("the stream ended cleanly despite an error event"),
            Err(error) => break error,
        }
    };
    assert_eq!(seen, 1);
    assert!(error.to_string().contains("the model refused"));
}

#[tokio::test]
async fn events_out_of_order_are_refused() {
    let mock = start(vec![ndjson(&[
        r#"{"type":"response.delta","data":{"delta":"a"},"sequence":2}"#,
        r#"{"type":"response.delta","data":{"delta":"b"},"sequence":1}"#,
    ])])
    .await;
    let client = client_for(&mock, 0);

    let mut stream = client.chat().stream("hi", None, None, None).await.unwrap();
    assert!(stream.next_event().await.unwrap().is_some());
    let error = stream.next_event().await.unwrap_err();
    assert!(error.to_string().contains("backwards"));
}

#[tokio::test]
async fn a_resume_sends_the_last_event_id() {
    let mock = start(vec![ndjson(&[r#"{"type":"done","sequence":1}"#])]).await;
    let client = client_for(&mock, 0);

    let mut stream = client
        .chat()
        .stream("hi", None, None, Some("e7"))
        .await
        .unwrap();
    let _ = stream.collect_text().await;
    assert_eq!(mock.header("last-event-id").as_deref(), Some("e7"));
}

#[tokio::test]
async fn a_stream_can_be_cancelled_from_another_task() {
    let mock = start(vec![ndjson(&[
        r#"{"type":"response.delta","data":{"delta":"a"},"sequence":1}"#,
        r#"{"type":"done","sequence":2}"#,
    ])])
    .await;
    let client = client_for(&mock, 0);

    let mut stream = client.chat().stream("hi", None, None, None).await.unwrap();
    let handle = stream.cancel_handle();
    let spawned = tokio::spawn(async move {
        handle.cancel();
    });
    spawned.await.unwrap();

    let error = stream.next_event().await.unwrap_err();
    assert!(matches!(error, Error::Cancelled));
    assert!(
        !stream.completed(),
        "a cancelled turn did not finish, and must not claim it did"
    );
}

#[tokio::test]
async fn a_blank_line_is_a_heartbeat_and_not_an_end() {
    let mock = start(vec![ndjson(&[
        r#"{"type":"response.delta","data":{"delta":"a"},"sequence":1}"#,
        "",
        r#"{"type":"done","sequence":2}"#,
    ])])
    .await;
    let client = client_for(&mock, 0);

    let mut stream = client.chat().stream("hi", None, None, None).await.unwrap();
    assert_eq!(stream.collect_text().await.unwrap(), "a");
    assert!(stream.completed());
}
