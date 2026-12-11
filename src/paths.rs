//! Every gateway path this SDK calls, named once.
//!
//! `tests/contract.rs` asserts each one is published by the pinned document,
//! so a typo or an operation that was never published cannot reach a
//! release. It also asserts this table does not diverge from the Python
//! SDK's, which is the cross-language check requirement 8 asks for.
//!
//! There is deliberately **no** `/projects` entry: the published contract
//! has no projects collection. Addressable workspace, project and channel
//! contexts come back from `/api/me/scopes`.

/// A `(name, path)` table. Paths containing a `{placeholder}` are filled in
/// by this crate, percent-encoding the value.
pub const PATHS: &[(&str, &str)] = &[
    ("health", "/api/health"),
    ("health_deps", "/api/health/deps"),
    ("public_config", "/api/public-config"),
    ("auth_session", "/api/auth/session"),
    ("auth_logout", "/api/auth/logout"),
    ("me_scopes", "/api/me/scopes"),
    ("me_capabilities", "/api/me/capabilities"),
    ("api_keys", "/api/api-keys"),
    ("api_key_item", "/api/api-keys/{key_id}"),
    ("chat_threads", "/api/chat/threads"),
    ("chat_stream", "/api/chat/stream"),
    ("webhook_events", "/api/webhooks/events"),
    ("webhook_endpoints", "/api/webhooks/endpoints"),
    (
        "webhook_endpoint_item",
        "/api/webhooks/endpoints/{endpoint_id}",
    ),
    ("webhook_deliveries", "/api/webhooks/deliveries"),
    ("webhook_test", "/api/webhooks/test"),
    ("mcp_tools", "/api/mcp/tools"),
    ("mcp_tools_install", "/api/mcp/tools/install"),
    ("mcp_tools_invoke", "/api/mcp/tools/invoke"),
    ("skills", "/api/skills"),
    ("skills_install", "/api/skills/install"),
    ("marketplace_listings", "/api/marketplace/listings"),
    (
        "marketplace_install",
        "/api/marketplace/listings/{listing_id}/install",
    ),
    ("documents_ingest", "/api/documents/ingest"),
    ("media_uploads_init", "/api/media/uploads/init"),
    (
        "workspace_agent_selection",
        "/api/workspaces/{workspace_id}/agent-selection",
    ),
    (
        "workspace_memory_selection",
        "/api/workspaces/{workspace_id}/memory-selection",
    ),
    ("dev_agent_models", "/api/dev/agent/models"),
    ("dev_agent_turn", "/api/dev/agent/turn"),
    ("developer_mcp_test_catalog", "/api/developer/mcp-test/catalog"),
];

/// The path registered under `name`.
///
/// # Panics
/// If `name` is not in the table. Every call site is a literal in this
/// crate, so a miss is a programming error here and not something a caller
/// can cause.
pub fn path(name: &str) -> &'static str {
    PATHS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, value)| *value)
        .unwrap_or_else(|| panic!("unknown path name: {name}"))
}

/// Substitute one `{placeholder}`, percent-encoding the value.
pub(crate) fn fill(template: &str, placeholder: &str, value: &str) -> String {
    template.replace(&format!("{{{placeholder}}}"), &percent_encode(value))
}

/// Percent-encode a path segment.
///
/// Encodes everything outside the unreserved set of RFC 3986. `/` is encoded
/// too: an identifier containing a slash must not be able to add a path
/// segment, which is how a crafted id reaches an endpoint the caller never
/// addressed.
pub(crate) fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_in_an_id_cannot_add_a_path_segment() {
        let filled = fill("/api/api-keys/{key_id}", "key_id", "../admin");
        assert_eq!(filled, "/api/api-keys/..%2Fadmin");
        assert!(!filled.contains("/admin"));
    }

    #[test]
    fn the_table_has_no_duplicate_names() {
        // A duplicate would make `path()` return whichever came first, and
        // the later entry would be silently unreachable.
        let mut names: Vec<&str> = PATHS.iter().map(|(name, _)| *name).collect();
        let before = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(before, names.len(), "duplicate path name in the table");
        assert!(before > 0, "the path table is empty");
    }
}
