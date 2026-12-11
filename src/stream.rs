//! NDJSON streaming for `/api/chat/stream`.
//!
//! Three things about this endpoint drive the whole design:
//!
//! * It is **NDJSON, not SSE**. One JSON object per line.
//! * The HTTP status is sent **before the first token exists**, so a failure
//!   arrives *inside* a 200 as an `error` event. A client that checks only
//!   the status reports a failed turn as a success with no content.
//! * A stream that stops early looks exactly like one that finished. The
//!   difference is the terminal `done` event, which is why
//!   [`ChatStream::completed`] exists and why ending without one is an
//!   error rather than an end.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::Value;

use crate::error::{Error, Result};

/// One event from a chat turn.
#[derive(Debug, Clone)]
pub struct ChatEvent(pub Value);

impl ChatEvent {
    /// The event's `type`, or `""`.
    pub fn event_type(&self) -> &str {
        self.0.get("type").and_then(Value::as_str).unwrap_or("")
    }

    /// The incremental text of a `response.delta`, or `""` for anything else.
    ///
    /// The payload lives under `data`, not at the top level. The envelope is
    /// `{type, event_id, sequence, data: {...}}` — observed behaviour, since
    /// the contract types `/api/chat/stream` as `application/x-ndjson` with
    /// no schema. This read is kept identical to the Python and C SDKs,
    /// including the `delta` → `text` → `content` precedence, and
    /// `tests/contract.rs` asserts that rather than trusting it.
    pub fn text(&self) -> &str {
        if self.event_type() != "response.delta" {
            return "";
        }
        let data = match self.0.get("data") {
            Some(data) => data,
            None => return "",
        };
        for key in ["delta", "text", "content"] {
            if let Some(Value::String(value)) = data.get(key) {
                return value;
            }
        }
        ""
    }

    /// The event id, used to resume.
    pub fn id(&self) -> Option<&str> {
        self.0
            .get("event_id")
            .or_else(|| self.0.get("id"))
            .and_then(Value::as_str)
    }

    /// The event's monotonic `sequence`, when it carries one.
    pub fn sequence(&self) -> Option<i64> {
        self.0.get("sequence").and_then(Value::as_i64)
    }

    /// Whether this event ends the stream.
    pub fn is_terminal(&self) -> bool {
        matches!(self.event_type(), "done" | "error" | "request.cancelled")
    }

    /// The raw event, for fields this type does not name.
    pub fn as_value(&self) -> &Value {
        &self.0
    }
}

/// A handle that cancels a stream from another task.
#[derive(Clone, Debug)]
pub struct CancelHandle(Arc<AtomicBool>);

impl CancelHandle {
    /// Ask the stream to stop. The in-flight `next_event` returns
    /// [`Error::Cancelled`].
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

type ByteStream = Pin<Box<dyn futures_core::Stream<Item = reqwest::Result<Bytes>> + Send>>;

/// A pull iterator over a chat turn.
pub struct ChatStream {
    inner: ByteStream,
    buffer: Vec<u8>,
    source_done: bool,
    completed: bool,
    last_event_id: String,
    request_id: String,
    last_sequence: Option<i64>,
    cancel: Arc<AtomicBool>,
    timeout: Duration,
}

impl ChatStream {
    pub(crate) fn new(response: reqwest::Response, timeout: Duration) -> Self {
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        Self {
            inner: Box::pin(response.bytes_stream()),
            buffer: Vec::new(),
            source_done: false,
            completed: false,
            last_event_id: String::new(),
            request_id,
            last_sequence: None,
            cancel: Arc::new(AtomicBool::new(false)),
            timeout,
        }
    }

    /// A handle that cancels this stream from another task.
    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle(Arc::clone(&self.cancel))
    }

    /// The newest event id seen. Pass it back as `last_event_id` to
    /// **resume** a turn rather than re-run it.
    pub fn last_event_id(&self) -> &str {
        &self.last_event_id
    }

    /// The turn's correlation id, or `""`.
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// Whether a terminal event was seen.
    ///
    /// `false` after an early exit, which is the honest reading of a partial
    /// answer: it was not finished, it was stopped.
    pub fn completed(&self) -> bool {
        self.completed
    }

    /// The next event, or `None` at the end of a **completed** turn.
    pub async fn next_event(&mut self) -> Result<Option<ChatEvent>> {
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }

            if let Some(line) = self.take_line() {
                match self.handle_line(&line)? {
                    Some(event) => return Ok(Some(event)),
                    // A blank or unparseable line is skipped rather than
                    // ending the turn: a heartbeat must not look like an end.
                    None => continue,
                }
            }

            if self.source_done {
                if !self.completed {
                    // The connection closed between the last delta and the
                    // terminal event. Reporting this as a clean end is how a
                    // truncated reply gets stored as a complete one.
                    return Err(Error::Stream(
                        "the stream ended without its terminal event; the turn did not \
                         finish. Resume from last_event_id."
                            .to_string(),
                    ));
                }
                return Ok(None);
            }

            match tokio::time::timeout(self.timeout, self.inner.next()).await {
                Err(_) => return Err(Error::Timeout(self.timeout)),
                Ok(None) => {
                    self.source_done = true;
                    // Any trailing bytes without a newline are still a line.
                    if !self.buffer.is_empty() {
                        let rest = std::mem::take(&mut self.buffer);
                        if let Some(event) = self.handle_line(&rest)? {
                            return Ok(Some(event));
                        }
                    }
                }
                Ok(Some(Err(transport))) => return Err(Error::Transport(transport)),
                Ok(Some(Ok(chunk))) => self.buffer.extend_from_slice(&chunk),
            }
        }
    }

    /// Collect the whole turn's text. Fails if the turn did not finish.
    pub async fn collect_text(&mut self) -> Result<String> {
        let mut out = String::new();
        while let Some(event) = self.next_event().await? {
            out.push_str(event.text());
        }
        Ok(out)
    }

    fn take_line(&mut self) -> Option<Vec<u8>> {
        let index = self.buffer.iter().position(|byte| *byte == b'\n')?;
        let mut line: Vec<u8> = self.buffer.drain(..=index).collect();
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Some(line)
    }

    fn handle_line(&mut self, line: &[u8]) -> Result<Option<ChatEvent>> {
        let text = String::from_utf8_lossy(line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let value: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };
        let event = ChatEvent(value);

        if let Some(sequence) = event.sequence() {
            if let Some(previous) = self.last_sequence {
                if sequence <= previous {
                    // Out of order or replayed. Silently accepting it would
                    // duplicate or reorder text in the rendered answer.
                    return Err(Error::Stream(format!(
                        "event sequence went backwards: {previous} then {sequence}"
                    )));
                }
            }
            self.last_sequence = Some(sequence);
        }

        if let Some(id) = event.id() {
            self.last_event_id = id.to_string();
        }

        if event.event_type() == "error" {
            self.completed = true;
            // Under `data`, like every other event's payload. Reading the
            // top level here dropped the server's own explanation and
            // replaced it with a generic sentence -- which is the failure
            // this whole SDK family exists to avoid.
            let message = event
                .0
                .get("data")
                .and_then(|data| data.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("the gateway reported an error inside the stream");
            return Err(Error::Stream(message.to_string()));
        }

        if event.is_terminal() {
            self.completed = true;
        }
        Ok(Some(event))
    }
}

impl std::fmt::Debug for ChatStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatStream")
            .field("completed", &self.completed)
            .field("last_event_id", &self.last_event_id)
            .field("request_id", &self.request_id)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_payload_is_read_from_data_not_the_top_level() {
        // The envelope is {type, event_id, sequence, data: {...}}. This was
        // written reading the TOP level and its fixture was written to
        // match, so the test agreed with the bug -- the same failure as
        // SDK-DEFECT-01, in the same crate, on the same day.
        assert_eq!(
            ChatEvent(json!({"type": "response.delta", "data": {"delta": "hi"}})).text(),
            "hi"
        );
        assert_eq!(
            ChatEvent(json!({"type": "response.delta", "data": {"text": "hi"}})).text(),
            "hi"
        );
        assert_eq!(
            ChatEvent(json!({"type": "response.delta", "data": {"content": "hi"}})).text(),
            "hi"
        );
        // A top-level field is NOT the payload. This is the assertion that
        // fails if the old reading comes back.
        assert_eq!(
            ChatEvent(json!({"type": "response.delta", "text": "hi"})).text(),
            "",
            "a top-level `text` is not the event payload"
        );
    }

    #[test]
    fn delta_wins_over_text_wins_over_content() {
        // Same precedence as the Python and C SDKs.
        let event = ChatEvent(json!({
            "type": "response.delta",
            "data": {"content": "c", "text": "t", "delta": "d"}
        }));
        assert_eq!(event.text(), "d");
    }

    #[test]
    fn only_a_delta_carries_text() {
        assert_eq!(
            ChatEvent(json!({"type": "done", "data": {"delta": "hi"}})).text(),
            ""
        );
    }

    #[test]
    fn terminal_events_are_exactly_three() {
        for kind in ["done", "error", "request.cancelled"] {
            assert!(ChatEvent(json!({"type": kind})).is_terminal(), "{kind}");
        }
        assert!(!ChatEvent(json!({"type": "response.delta"})).is_terminal());
    }
}
