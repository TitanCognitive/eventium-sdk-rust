//! The twelve namespaces, one method per published operation.
//!
//! Operations the platform implements but does not publish are **absent**.
//! That is a boundary, not an omission: an undocumented route carries no
//! compatibility guarantee, and an SDK that called one would break its users
//! on a deployment they could not see. `tests/contract.rs` asserts every
//! path here is in the pinned document.
//!
//! There is no `projects` namespace, because the published contract has no
//! projects collection. [`Me::scopes`] is the discovery operation.

use serde_json::{json, Value};

use crate::client::{Client, Request};
use crate::error::{Error, Result};
use crate::page;
use crate::paths::{fill, path};
use crate::stream::ChatStream;

fn require_text(value: &str, name: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(Error::InvalidArgument(format!("{name} must not be empty")));
    }
    Ok(())
}

fn require_uuid(value: &str, name: &str) -> Result<()> {
    require_text(value, name)?;
    let parts: Vec<&str> = value.split('-').collect();
    let shaped = parts.len() == 5
        && [8, 4, 4, 4, 12]
            .iter()
            .zip(&parts)
            .all(|(expected, part)| part.len() == *expected)
        && value.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if !shaped {
        return Err(Error::InvalidArgument(format!(
            "{name} must be a UUID, got {value:?}"
        )));
    }
    Ok(())
}

macro_rules! namespace {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug)]
        pub struct $name {
            pub(crate) client: Client,
        }
    };
}

namespace!(
    Health,
    "Liveness and dependency status. No credential required."
);
namespace!(Platform, "Public configuration. No credential required.");
namespace!(Me, "Who this credential is, and what it may address.");
namespace!(ApiKeys, "Developer API keys.");
namespace!(Webhooks, "Webhook endpoints, event types and deliveries.");
namespace!(Chat, "Threads and streamed turns.");
namespace!(Mcp, "MCP tools.");
namespace!(Skills, "Installable skills.");
namespace!(Marketplace, "Listings and installation.");
namespace!(Documents, "Document ingestion.");
namespace!(Media, "Media uploads.");
namespace!(Workspaces, "Per-workspace agent and memory selection.");

impl Health {
    /// `GET /api/health`.
    pub async fn check(&self) -> Result<Value> {
        self.client.send(Request::new("GET", path("health"))).await
    }

    /// `GET /api/health/deps`.
    pub async fn dependencies(&self) -> Result<Value> {
        self.client
            .send(Request::new("GET", path("health_deps")))
            .await
    }

    /// Whether the gateway reported healthy.
    ///
    /// `/api/health` has answered both `{"status":"ok"}` and `{"ok":true}`
    /// across releases, so both are accepted and anything else reads as not
    /// healthy rather than being guessed at.
    pub fn is_ok(document: &Value) -> bool {
        if document.get("ok").and_then(Value::as_bool) == Some(true) {
            return true;
        }
        matches!(
            document.get("status").and_then(Value::as_str),
            Some("ok") | Some("healthy")
        )
    }
}

impl Platform {
    /// `GET /api/public-config`.
    pub async fn config(&self) -> Result<Value> {
        self.client
            .send(Request::new("GET", path("public_config")))
            .await
    }
}

impl Me {
    /// `GET /api/me/scopes` — the contexts this credential can address.
    ///
    /// This is the project-discovery operation. The published contract has
    /// no `/projects` collection; addressable workspace, project and channel
    /// contexts are what this returns.
    pub async fn scopes(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("me_scopes")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `GET /api/me/capabilities`.
    ///
    /// Answers 404 for a scope the credential does not own, and **503 when
    /// the entitlement authority is unreachable** — it fails closed, so do
    /// not read a 503 as "no access".
    pub async fn capabilities(&self, workspace_id: Option<&str>) -> Result<Value> {
        if let Some(id) = workspace_id {
            require_uuid(id, "workspace_id")?;
        }
        self.client
            .send(
                Request::new("GET", path("me_capabilities"))
                    .query_opt("workspace_id", workspace_id),
            )
            .await
    }

    /// Confirm the configured credential is accepted, cheaply.
    ///
    /// `Ok(false)` only for a genuine 401. Any other failure is an `Err`,
    /// because "the gateway is down" and "your key is wrong" are different
    /// answers, and collapsing them is how a service tells someone to rotate
    /// a key that was fine.
    pub async fn verify_credential(&self) -> Result<bool> {
        match self
            .client
            .send(Request::new("GET", path("me_scopes")))
            .await
        {
            Ok(_) => Ok(true),
            Err(Error::Api(api)) if api.status == 401 => Ok(false),
            Err(other) => Err(other),
        }
    }

    /// Whether a capability document grants `capability`.
    pub fn allows(document: &Value, capability: &str) -> bool {
        let granted = document
            .get("capabilities")
            .map(|value| page::page_items_or_empty(value).to_vec())
            .unwrap_or_default();
        granted
            .iter()
            .filter_map(Value::as_str)
            .any(|name| name == capability)
    }
}

impl ApiKeys {
    /// `GET /api/api-keys`.
    ///
    /// The response carries its collection under `"keys"`, which is read
    /// through [`crate::page::page_items`] rather than by naming the key
    /// here. Reaching past that abstraction is how SDK-DEFECT-01 happened.
    pub async fn list(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("api_keys")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `POST /api/api-keys`.
    ///
    /// The response carries the secret **once and never again**. Store it
    /// before dropping the value, and do not log the whole response.
    pub async fn create(&self, name: &str, scopes: &[&str]) -> Result<Value> {
        require_text(name, "name")?;
        let mut body = json!({ "name": name });
        if !scopes.is_empty() {
            body["scopes"] = json!(scopes);
        }
        self.client
            .send(Request::new("POST", path("api_keys")).json(body))
            .await
    }

    /// `DELETE /api/api-keys/{key_id}`.
    pub async fn delete(&self, key_id: &str) -> Result<Value> {
        require_text(key_id, "key_id")?;
        self.client
            .send(Request::new(
                "DELETE",
                fill(path("api_key_item"), "key_id", key_id),
            ))
            .await
    }
}

impl Webhooks {
    /// `GET /api/webhooks/events`.
    pub async fn event_types(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("webhook_events")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `GET /api/webhooks/endpoints`.
    pub async fn list_endpoints(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("webhook_endpoints")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `POST /api/webhooks/endpoints`.
    pub async fn create_endpoint(&self, url: &str, events: &[&str]) -> Result<Value> {
        require_text(url, "url")?;
        if !url.starts_with("https://") {
            return Err(Error::InvalidArgument(
                "a webhook destination must be https://: the gateway posts \
                 signed payloads to it"
                    .to_string(),
            ));
        }
        self.client
            .send(
                Request::new("POST", path("webhook_endpoints"))
                    .json(json!({ "url": url, "events": events })),
            )
            .await
    }

    /// `PATCH /api/webhooks/endpoints/{endpoint_id}`.
    pub async fn update_endpoint(&self, endpoint_id: &str, patch: Value) -> Result<Value> {
        require_text(endpoint_id, "endpoint_id")?;
        self.client
            .send(
                Request::new(
                    "PATCH",
                    fill(path("webhook_endpoint_item"), "endpoint_id", endpoint_id),
                )
                .json(patch),
            )
            .await
    }

    /// `DELETE /api/webhooks/endpoints/{endpoint_id}`.
    pub async fn delete_endpoint(&self, endpoint_id: &str) -> Result<Value> {
        require_text(endpoint_id, "endpoint_id")?;
        self.client
            .send(Request::new(
                "DELETE",
                fill(path("webhook_endpoint_item"), "endpoint_id", endpoint_id),
            ))
            .await
    }

    /// `GET /api/webhooks/deliveries`.
    pub async fn deliveries(&self, endpoint_id: Option<&str>) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(
                Request::new("GET", path("webhook_deliveries"))
                    .query_opt("endpoint_id", endpoint_id),
            )
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `POST /api/webhooks/test`.
    pub async fn send_test(&self, event_type: &str) -> Result<Value> {
        require_text(event_type, "event_type")?;
        self.client
            .send(
                Request::new("POST", path("webhook_test"))
                    .json(json!({ "event_type": event_type })),
            )
            .await
    }
}

impl Chat {
    /// `GET /api/chat/threads`.
    pub async fn list_threads(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("chat_threads")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `POST /api/chat/threads`.
    ///
    /// `client_thread_id` is stored by the gateway as the thread's
    /// `source_id`, so re-sending the same value returns the existing thread
    /// rather than creating a second one — which is what makes a retried
    /// create safe. One is minted when `None`.
    pub async fn create_thread(
        &self,
        mode: Option<&str>,
        client_thread_id: Option<&str>,
        title: Option<&str>,
        workspace_id: Option<&str>,
    ) -> Result<Value> {
        let mode = mode.unwrap_or("single");
        if !matches!(mode, "single" | "multi") {
            return Err(Error::InvalidArgument(format!(
                "mode must be \"single\" or \"multi\", got {mode:?}"
            )));
        }
        if let Some(id) = workspace_id {
            require_uuid(id, "workspace_id")?;
        }
        let client_thread_id = client_thread_id
            .map(str::to_string)
            .unwrap_or_else(new_client_thread_id);

        let mut body = json!({ "mode": mode, "client_thread_id": client_thread_id });
        if let Some(title) = title {
            body["title"] = json!(title);
        }
        if let Some(workspace) = workspace_id {
            body["workspace_id"] = json!(workspace);
        }
        // No Idempotency-Key header, matching the Python and C SDKs. The
        // idempotency here is the gateway's: it stores client_thread_id as
        // the thread's source_id and returns the existing thread for a
        // repeat. Sending the header as well would additionally unlock
        // automatic retry for this write in THIS SDK only, and an operation
        // that retries in one language and not another is a portability
        // trap. Worth proposing for the whole family; not worth doing
        // unilaterally.
        let _ = client_thread_id;
        self.client
            .send(Request::new("POST", path("chat_threads")).json(body))
            .await
    }

    /// `POST /api/chat/stream` — open a streamed turn.
    ///
    /// The HTTP status is checked before this returns, so an authentication
    /// or entitlement failure is an error here rather than an empty stream.
    pub async fn stream(
        &self,
        message: &str,
        thread_id: Option<&str>,
        workspace_id: Option<&str>,
        last_event_id: Option<&str>,
    ) -> Result<ChatStream> {
        require_text(message, "message")?;
        if let Some(id) = workspace_id {
            require_uuid(id, "workspace_id")?;
        }
        let mut body = json!({ "message": message });
        if let Some(thread) = thread_id {
            body["thread_id"] = json!(thread);
        }
        if let Some(workspace) = workspace_id {
            body["workspace_id"] = json!(workspace);
        }

        let url = format!("{}{}", self.client.base_url(), path("chat_stream"));
        let mut request = Request::new("POST", path("chat_stream"));
        // Set ON the request rather than added afterwards. reqwest's
        // `.header()` APPENDS, so adding it after apply_headers sent two
        // conflicting Accept values and let the gateway pick.
        request.accept = "application/x-ndjson";
        let mut builder = self.client.http.post(&url).json(&body);
        builder = self.client.apply_headers(builder, &request);
        if let Some(id) = last_event_id {
            builder = builder.header("Last-Event-ID", id);
        }

        let response = builder.send().await.map_err(Error::Transport)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let request_id = response
                .headers()
                .get("x-request-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let text = response.text().await.unwrap_or_default();
            let parsed = serde_json::from_str(&text).unwrap_or(Value::Null);
            return Err(Error::Api(Box::new(crate::error::ApiError::from_response(
                status, &parsed, request_id,
            ))));
        }
        Ok(ChatStream::new(response, self.client.config.stream_timeout))
    }
}

/// A client-side thread id, used as the gateway's `source_id`.
///
/// UUIDv4 from the OS entropy source. Not a `uuid` dependency: one function
/// is not worth a crate in a library other people's builds must compile.
fn new_client_thread_id() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant 1
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

impl Mcp {
    /// `GET /api/mcp/tools`.
    pub async fn list_tools(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("mcp_tools")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `POST /api/mcp/tools/install`.
    pub async fn install_tool(&self, tool: &str, scope: Option<&str>) -> Result<Value> {
        require_text(tool, "tool")?;
        let mut body = json!({ "tool": tool });
        if let Some(scope) = scope {
            body["scope"] = json!(scope);
        }
        self.client
            .send(Request::new("POST", path("mcp_tools_install")).json(body))
            .await
    }

    /// `POST /api/mcp/tools/invoke`.
    pub async fn invoke_tool(&self, tool: &str, arguments: Value) -> Result<Value> {
        require_text(tool, "tool")?;
        self.client
            .send(
                Request::new("POST", path("mcp_tools_invoke"))
                    .json(json!({ "tool": tool, "arguments": arguments })),
            )
            .await
    }
}

impl Skills {
    /// `GET /api/skills`.
    pub async fn list(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("skills")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `POST /api/skills/install`.
    pub async fn install(&self, skill: &str) -> Result<Value> {
        require_text(skill, "skill")?;
        self.client
            .send(Request::new("POST", path("skills_install")).json(json!({ "skill": skill })))
            .await
    }
}

impl Marketplace {
    /// `GET /api/marketplace/listings`.
    pub async fn listings(&self) -> Result<Vec<Value>> {
        let body = self
            .client
            .send(Request::new("GET", path("marketplace_listings")))
            .await?;
        Ok(page::page_items_or_empty(&body).to_vec())
    }

    /// `POST /api/marketplace/listings`.
    pub async fn create_listing(&self, listing: Value) -> Result<Value> {
        self.client
            .send(Request::new("POST", path("marketplace_listings")).json(listing))
            .await
    }

    /// `POST /api/marketplace/listings/{listing_id}/install`.
    pub async fn install(&self, listing_id: &str) -> Result<Value> {
        require_text(listing_id, "listing_id")?;
        self.client
            .send(Request::new(
                "POST",
                fill(path("marketplace_install"), "listing_id", listing_id),
            ))
            .await
    }
}

impl Documents {
    /// `POST /api/documents/ingest`.
    pub async fn ingest(&self, document: Value) -> Result<Value> {
        self.client
            .send(Request::new("POST", path("documents_ingest")).json(document))
            .await
    }
}

impl Media {
    /// `POST /api/media/uploads/init`.
    pub async fn init_upload(&self, filename: &str, content_type: &str) -> Result<Value> {
        require_text(filename, "filename")?;
        require_text(content_type, "content_type")?;
        self.client
            .send(
                Request::new("POST", path("media_uploads_init"))
                    .json(json!({ "filename": filename, "content_type": content_type })),
            )
            .await
    }
}

impl Workspaces {
    /// `PUT /api/workspaces/{workspace_id}/agent-selection`.
    pub async fn select_agent(&self, workspace_id: &str, agent_id: &str) -> Result<Value> {
        require_uuid(workspace_id, "workspace_id")?;
        require_text(agent_id, "agent_id")?;
        self.client
            .send(
                Request::new(
                    "PUT",
                    fill(
                        path("workspace_agent_selection"),
                        "workspace_id",
                        workspace_id,
                    ),
                )
                .json(json!({ "agent_id": agent_id })),
            )
            .await
    }

    /// `PUT /api/workspaces/{workspace_id}/memory-selection`.
    pub async fn select_memory(&self, workspace_id: &str, memory_id: &str) -> Result<Value> {
        require_uuid(workspace_id, "workspace_id")?;
        require_text(memory_id, "memory_id")?;
        self.client
            .send(
                Request::new(
                    "PUT",
                    fill(
                        path("workspace_memory_selection"),
                        "workspace_id",
                        workspace_id,
                    ),
                )
                .json(json!({ "memory_id": memory_id })),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minted_thread_id_is_a_v4_uuid() {
        let id = new_client_thread_id();
        assert!(require_uuid(&id, "id").is_ok(), "not a uuid: {id}");
        assert_eq!(id.chars().nth(14), Some('4'), "version nibble");
        assert!(matches!(id.chars().nth(19), Some('8' | '9' | 'a' | 'b')));
        // Two draws must differ, or it is not entropy.
        assert_ne!(id, new_client_thread_id());
    }

    #[test]
    fn a_non_uuid_workspace_is_refused_before_a_request() {
        assert!(require_uuid("not-a-uuid", "workspace_id").is_err());
        assert!(require_uuid("", "workspace_id").is_err());
    }
}
