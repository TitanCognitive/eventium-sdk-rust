//! Resolving the collection out of a page response.
//!
//! The gateway does not use one property name for every collection. Which
//! name a given operation uses is part of the contract, and a client that
//! hardcodes one is correct for one endpoint and silently empty for the
//! rest.

use serde_json::Value;

/// Keys the gateway has used for a page's collection, in precedence order.
///
/// New keys are **appended, never inserted**: precedence is observable
/// behaviour for a response that carries two of them, so inserting one would
/// silently change which collection an existing caller receives.
///
/// `keys` was missing from this list in all four official SDKs until
/// 2026-11-12 (SDK-DEFECT-01), which made `api_keys.list()` return an empty
/// collection from a perfectly good response — indistinguishable from an
/// account that has no keys. The guard against a repeat is not vigilance but
/// `tests/contract.rs::every_contract_collection_key_is_recognised`, which
/// derives the required set from the pinned contract instead of trusting
/// this list to be complete.
pub const COLLECTION_KEYS: &[&str] = &[
    "items",
    "data",
    "results",
    "threads",
    "scopes",
    "tools",
    "skills",
    "endpoints",
    "deliveries",
    "events",
    "listings",
    "keys",
    // Appended, never inserted: for a response carrying two recognised keys
    // precedence is observable behaviour. Found by this crate's own
    // contract-derived guard, independently of the identical guards in the
    // Python and TypeScript SDKs finding the identical pair.
    "api_key_scopes",
    "models",
    // Appended for the 2026-12-09.3 re-pin: CapabilityDocumentV1
    // (GET /api/me/capabilities) gained these two arrays. Same guard, same
    // append-never-insert rule. SDK-DEFECT-01.
    "access_overlays",
    "privileged_grants",
];

/// The collection inside a page response, or `None` if there is not one.
///
/// ```
/// use eventium::page_items;
/// use serde_json::json;
///
/// // GET /api/api-keys returns its collection under `keys`.
/// let body = json!({"keys": [{"id": "k1"}, {"id": "k2"}]});
/// assert_eq!(page_items(&body).map(Vec::len), Some(2));
///
/// // `keys` is an ordinary word, so a non-array value is not a page.
/// assert!(page_items(&json!({"keys": "piano"})).is_none());
/// ```
///
/// A bare array is a collection. An object is searched for the first
/// recognised key whose value is **an array** — the value check matters
/// because `keys` is an ordinary English word and some other response may
/// use it for a scalar or an object, which is not a page.
pub fn page_items(value: &Value) -> Option<&Vec<Value>> {
    match value {
        Value::Array(items) => Some(items),
        Value::Object(map) => {
            for key in COLLECTION_KEYS {
                if let Some(Value::Array(items)) = map.get(*key) {
                    return Some(items);
                }
            }
            None
        }
        _ => None,
    }
}

/// The collection, or an empty slice. For callers that treat "no collection"
/// and "an empty collection" the same way, which most do.
pub fn page_items_or_empty(value: &Value) -> &[Value] {
    page_items(value).map(|v| v.as_slice()).unwrap_or(&[])
}

/// The opaque cursor for the next page, if the response carries one.
pub fn next_cursor(value: &Value) -> Option<&str> {
    let map = value.as_object()?;
    for key in ["next_cursor", "nextCursor", "cursor", "next"] {
        if let Some(Value::String(cursor)) = map.get(key) {
            if !cursor.is_empty() {
                return Some(cursor);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_api_keys_collection_is_read() {
        // The SDK-DEFECT-01 shape. The assertion is on the COUNT, because
        // the defect returned an empty collection rather than a wrong one,
        // and an assertion on the first element cannot tell "empty" from
        // "absent".
        let body = json!({"keys": [{"id": "k1"}, {"id": "k2"}]});
        assert_eq!(page_items(&body).map(Vec::len), Some(2));
    }

    #[test]
    fn an_empty_keys_collection_is_still_a_collection() {
        let body = json!({"keys": []});
        assert_eq!(page_items(&body).map(Vec::len), Some(0));
    }

    #[test]
    fn a_non_array_keys_value_is_not_a_page() {
        // `keys` is an ordinary English word.
        assert!(page_items(&json!({"keys": "piano"})).is_none());
        assert!(page_items(&json!({"keys": {"a": 1}})).is_none());
        assert!(page_items(&json!({"keys": null})).is_none());
    }

    #[test]
    fn keys_has_the_lowest_precedence() {
        // Appended, not inserted: a response carrying both resolves exactly
        // as it did before `keys` existed.
        let body = json!({"items": [1], "keys": [1, 2, 3]});
        assert_eq!(page_items(&body).map(Vec::len), Some(1));
    }

    #[test]
    fn a_bare_array_is_a_collection_and_a_scalar_is_not() {
        assert_eq!(page_items(&json!([1, 2])).map(Vec::len), Some(2));
        assert!(page_items(&json!("nope")).is_none());
        assert!(page_items(&json!({"unrelated": 1})).is_none());
    }
}
