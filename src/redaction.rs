//! Secret redaction for logs, `Debug` output and error text.
//!
//! Everything a caller might print goes through here. The rule is that a
//! secret is redacted *by where it appears*, not by trying to recognise it:
//! an allow-list of header names and body fields is a fixed, auditable set,
//! whereas a pattern that tries to spot "things that look like keys" fails
//! open the first time the format changes.
//!
//! The only pattern-based rule is [`mask`], used on values already known to
//! be credentials, and it keeps a short prefix so two different keys are
//! still distinguishable in a log without either being usable.
//!
//! The body-key list is the **same list** every official Eventium SDK uses:
//! a value redacted in one language must be redacted in all of them, so the
//! unit test below pins it against the Python definition.
//!
//! There is no header list here. This client logs no header value at all,
//! which is stronger than redacting a set of known names -- a header this
//! crate has never heard of still cannot leak. The narrower question of
//! which headers a caller may not set is [`MANAGED_CREDENTIAL_HEADERS`].

use serde_json::Value;

pub(crate) const REDACTED: &str = "[REDACTED]";

/// JSON body keys whose value is never logged, lower-case.
pub(crate) const SECRET_BODY_KEYS: &[&str] = &[
    "key",
    "api_key",
    "apikey",
    "secret",
    "client_secret",
    "signing_secret",
    "password",
    "new_password",
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "authorization",
    "session",
];

/// Render a known credential as a short, non-reusable fingerprint.
///
/// `evk_live_abcdef...` becomes `evk_...[redacted, len=24]`. The length is
/// kept because "the key I configured is 0 characters long" is the single
/// most common cause of a 401, and it cannot be read off a fully blanked
/// value.
pub(crate) fn mask(value: &str) -> String {
    const KEEP: usize = 4;
    if value.is_empty() {
        return "[empty]".to_string();
    }
    // Char boundaries, not bytes: a credential is ASCII in practice, but
    // slicing a non-ASCII string mid-character panics, and a logging helper
    // must never be the thing that brings a process down.
    let prefix: String = value.chars().take(KEEP).collect();
    if value.chars().count() > KEEP {
        format!("{prefix}...[redacted, len={}]", value.chars().count())
    } else {
        format!("[redacted, len={}]", value.chars().count())
    }
}

/// The two headers this SDK sets itself to carry a credential.
///
/// Deliberately **narrower** than [`SECRET_HEADERS`], and the two lists do
/// different jobs. Redaction is about what must never be printed, and is
/// broad on purpose. This is about what a caller may not set through the
/// generic header builder, and it covers exactly the headers that would
/// otherwise bypass the plaintext and mutual-exclusion checks.
///
/// Refusing `Cookie` here would be over-reach: a session cookie against a
/// development gateway is a legitimate thing to send, and it is redacted
/// either way. The Python and C SDKs refuse exactly these two, and
/// `tests/security.rs` asserts this crate has not drifted from them.
pub(crate) const MANAGED_CREDENTIAL_HEADERS: &[&str] = &["authorization", "x-api-key"];

pub(crate) fn is_managed_credential_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    MANAGED_CREDENTIAL_HEADERS.contains(&lower.as_str())
}

// There is deliberately no `redact_headers` here. This client logs **no
// header value at all**, secret or not, which is strictly stronger than
// redacting the names on SECRET_HEADERS: a header this list has never heard
// of still cannot leak through the log. `SECRET_HEADERS` is used to refuse a
// credential supplied through `ConfigBuilder::header`, which is the one
// place the list needs to exist. `tests/security.rs` asserts both the secret
// and the non-secret case, so starting to log header values fails there
// rather than shipping.

/// Replace the value of every secret key in a JSON document, at any depth.
pub(crate) fn redact_body(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, inner) in map {
                if SECRET_BODY_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
                    out.insert(key.clone(), Value::String(REDACTED.to_string()));
                } else {
                    out.insert(key.clone(), redact_body(inner));
                }
            }
            Value::Object(out)
        }
        // Arrays are walked too. A list of credential objects is exactly the
        // shape `GET /api/api-keys` returns, so stopping at the top level
        // would redact nothing on the one response that most needs it.
        Value::Array(items) => Value::Array(items.iter().map(redact_body).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_keeps_a_prefix_and_the_length() {
        assert_eq!(mask("evk_live_abcdef"), "evk_...[redacted, len=15]");
        assert_eq!(mask("ab"), "[redacted, len=2]");
        assert_eq!(mask(""), "[empty]");
    }

    #[test]
    fn mask_does_not_panic_on_a_multibyte_value() {
        // Byte slicing would panic here. A redaction helper must not be the
        // reason a process dies.
        assert!(mask("\u{1f511}\u{1f511}\u{1f511}\u{1f511}\u{1f511}").contains("redacted"));
    }

    /// Pull a `frozenset({...})` literal out of the Python SDK's source.
    fn python_name_set(source: &str, binding: &str) -> Option<Vec<String>> {
        let body = source.split(&format!("{binding} = frozenset(")).nth(1)?;
        let body = body.split(')').next()?;
        let names: Vec<String> = body
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with('"'))
            .map(|line| line.trim_end_matches(',').trim_matches('"').to_string())
            .collect();
        Some(names)
    }

    #[test]
    fn the_name_lists_match_the_python_sdk() {
        // Requirement 5 says every SDK redacts using the SAME name lists. A
        // value redacted in one language and not another is a leak that
        // depends on which client someone happened to use, so the lists are
        // compared against the source rather than copied and hoped about.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../python/src/eventium/_redaction.py"
        );
        let Ok(source) = std::fs::read_to_string(path) else {
            // Absent in a packaged crate, where only this directory ships.
            return;
        };

        // Only the body-key list is compared. The other SDKs also keep a
        // SECRET_HEADERS list, which this crate deliberately does not: it
        // logs no header value at all, so there is nothing for such a list
        // to protect, and carrying one with no consumer would be a
        // cross-language "match" that asserts nothing about behaviour. What
        // this crate refuses as a caller-supplied header is asserted
        // separately, in tests/security.rs, against Python's own set.
        {
            let binding = "SECRET_BODY_KEYS";
            let ours = SECRET_BODY_KEYS;
            let theirs = python_name_set(&source, binding)
                .unwrap_or_else(|| panic!("{binding} moved in the Python source"));

            // The parser must have found something before its output is
            // compared, or an empty list would agree with nothing and pass.
            assert!(
                theirs.len() >= 5,
                "parsed only {} names for {binding}; the parser is broken, \
                 not the lists",
                theirs.len()
            );

            let mut ours: Vec<String> = ours.iter().map(|s| s.to_string()).collect();
            let mut theirs = theirs;
            ours.sort();
            theirs.sort();
            assert_eq!(ours, theirs, "{binding} has diverged from the Python SDK");
        }
    }

    #[test]
    fn nested_and_arrayed_secrets_are_redacted() {
        let body = serde_json::json!({
            "keys": [{"id": "k1", "key": "evk_secret"}],
            "nested": {"token": "t", "safe": "visible"}
        });
        let out = redact_body(&body);
        let text = out.to_string();
        assert!(!text.contains("evk_secret"));
        assert!(!text.contains("\"t\""));
        assert!(text.contains("visible"));
    }
}
