//! The official Rust client for the [Eventium API](https://api.eventium.ai).
//!
//! ```no_run
//! use eventium::Client;
//!
//! # async fn demo() -> eventium::Result<()> {
//! let client = Client::from_env()?;            // EVENTIUM_API_KEY
//! for scope in client.me().scopes().await? {
//!     println!("{} {}", scope["kind"], scope["id"]);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # What this crate covers
//!
//! One method per operation in the **published** Eventium developer
//! contract — the document the gateway serves at `/api/openapi.json`, a copy
//! of which is compiled in. Operations the platform implements but does not
//! publish are deliberately absent: an undocumented route carries no
//! compatibility guarantee, and a client that called one would break its
//! users on a deployment they could not see.
//!
//! There is no `projects` namespace, because the contract publishes no
//! projects collection. [`Client::me`] → `scopes()` is the discovery
//! operation.
//!
//! # Three things worth knowing before you rely on it
//!
//! **A 503 is not always transient.** The gateway answers 503 both for a
//! real outage and for a permanently closed entitlement gate. So
//! [`ApiError::retryable`] is paired with [`ApiError::retryable_stated`],
//! which records whether the *server* said it or this crate inferred it from
//! the status. Build a retry policy on the pair, not on the first field.
//!
//! **A 200 is not a completed turn.** `/api/chat/stream` sends its status
//! before the first token exists, so a failure arrives inside the stream.
//! After a clean loop, [`ChatStream::completed`] is what separates "the turn
//! finished" from "the connection stopped".
//!
//! **A write is not retried on a guess.** A non-idempotent request that
//! failed transiently may already have been applied, so it is replayed only
//! with an idempotency key or an explicit server statement.
//!
//! # Feature flags
//!
//! * `rustls-tls` *(default)* — no OpenSSL in the default graph.
//! * `native-tls` — the platform TLS stack instead.
//! * `blocking` — reqwest's blocking client, for non-async callers.

#![forbid(unsafe_code)]
#![warn(missing_docs, rust_2018_idioms, unreachable_pub)]
#![doc(html_root_url = "https://docs.rs/eventium/0.1.3")]

// The README's Rust blocks are compiled as doctests rather than merely
// displayed. A code sample nobody runs is a sample that rots, and this
// README is the first thing a user copies from.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;

pub mod client;
pub mod config;
pub mod contract;
pub mod error;
pub mod page;
pub mod paths;
mod redaction;
pub mod resources;
mod retry;
pub mod stream;

pub use client::{Client, Request};
pub use config::{Config, ConfigBuilder, Credential, Logger, RetryPolicy};
pub use contract::{CONTRACT_JSON, VERSION};
pub use error::{ApiError, Error, Result};
pub use page::{next_cursor, page_items, page_items_or_empty, COLLECTION_KEYS};
pub use stream::{CancelHandle, ChatEvent, ChatStream};

use resources::{
    ApiKeys, Chat, Documents, Health, Marketplace, Mcp, Me, Media, Platform, Skills, Webhooks,
    Workspaces,
};

macro_rules! accessor {
    ($method:ident, $ty:ident, $doc:literal) => {
        #[doc = $doc]
        pub fn $method(&self) -> $ty {
            $ty {
                client: self.clone(),
            }
        }
    };
}

impl Client {
    accessor!(health, Health, "Liveness and dependency status.");
    accessor!(platform, Platform, "Public configuration.");
    accessor!(me, Me, "Identity, scopes and capabilities.");
    accessor!(api_keys, ApiKeys, "Developer API keys.");
    accessor!(webhooks, Webhooks, "Webhook endpoints and deliveries.");
    accessor!(chat, Chat, "Threads and streamed turns.");
    accessor!(mcp, Mcp, "MCP tools.");
    accessor!(skills, Skills, "Installable skills.");
    accessor!(marketplace, Marketplace, "Listings and installation.");
    accessor!(documents, Documents, "Document ingestion.");
    accessor!(media, Media, "Media uploads.");
    accessor!(workspaces, Workspaces, "Agent and memory selection.");

    /// The contract version this build implements, e.g. `"2026-12-10.1"`.
    pub fn contract_version(&self) -> &'static str {
        contract::version()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_twelve_namespaces_are_reachable() {
        let client = Client::with_api_key("evk_x").unwrap();
        // Constructed rather than merely named, so a namespace that fails
        // to build is a failure here. The count is asserted because
        // "the same twelve" is the cross-language requirement.
        let built: Vec<&str> = vec![
            stringify!(client.health()),
            stringify!(client.platform()),
            stringify!(client.me()),
            stringify!(client.api_keys()),
            stringify!(client.webhooks()),
            stringify!(client.chat()),
            stringify!(client.mcp()),
            stringify!(client.skills()),
            stringify!(client.marketplace()),
            stringify!(client.documents()),
            stringify!(client.media()),
            stringify!(client.workspaces()),
        ];
        let _ = (
            client.health(),
            client.platform(),
            client.me(),
            client.api_keys(),
            client.webhooks(),
            client.chat(),
        );
        let _ = (
            client.mcp(),
            client.skills(),
            client.marketplace(),
            client.documents(),
            client.media(),
            client.workspaces(),
        );
        assert_eq!(built.len(), 12);
    }

    #[test]
    fn the_contract_version_is_the_pinned_one() {
        assert_eq!(contract::version(), "2026-12-10.1");
        assert!(
            !contract::paths().is_empty(),
            "the embedded contract parsed to no paths"
        );
    }
}
