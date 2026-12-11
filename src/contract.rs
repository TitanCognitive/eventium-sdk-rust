//! The pinned API contract, embedded in the binary.
//!
//! A copy of the document the gateway serves at `/api/openapi.json` is
//! compiled in, so a client can state which contract it implements without a
//! file or a network call. `sdk/contract/pipeline/pin_contract.py --check`
//! asserts this copy is byte-identical to the authoritative snapshot.

use serde_json::Value;
use std::sync::OnceLock;

/// The pinned document, as JSON text.
pub const CONTRACT_JSON: &str = include_str!("contract/openapi.json");

/// This crate's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn parsed() -> &'static Value {
    static PARSED: OnceLock<Value> = OnceLock::new();
    PARSED.get_or_init(|| {
        // The document is compiled in, so a parse failure is a build-time
        // mistake rather than anything a caller did. Failing loudly is
        // correct: a client that silently reports "contract unknown" is
        // worse than one that cannot start.
        serde_json::from_str(CONTRACT_JSON).expect("the embedded contract is not valid JSON")
    })
}

/// The whole document.
pub fn snapshot() -> &'static Value {
    parsed()
}

/// The contract's `info.version`, e.g. `"2026-12-10.1"`.
pub fn version() -> &'static str {
    static VERSION_STR: OnceLock<String> = OnceLock::new();
    VERSION_STR
        .get_or_init(|| {
            parsed()
                .get("info")
                .and_then(|info| info.get("version"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
        .as_str()
}

/// Every path the contract publishes.
pub fn paths() -> &'static Vec<String> {
    static PATHS: OnceLock<Vec<String>> = OnceLock::new();
    PATHS.get_or_init(|| {
        parsed()
            .get("paths")
            .and_then(Value::as_object)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    })
}

/// Whether the contract publishes `path`.
pub fn publishes(path: &str) -> bool {
    paths().iter().any(|known| known == path)
}
