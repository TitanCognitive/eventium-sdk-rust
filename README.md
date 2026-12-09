# Eventium Rust SDK

The official Rust client for the [Eventium API](https://api.eventium.ai).

```toml
[dependencies]
eventium = "0.1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

```rust,no_run
use eventium::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::from_env()?;          // EVENTIUM_API_KEY

    for scope in client.me().scopes().await? {
        println!("{} {}", scope["kind"], scope["id"]);
    }
    Ok(())
}
```

Rust 1.88 or newer. That floor comes from the dependency graph — `encoding_rs`
and the ICU crates — not from this crate's own syntax, and CI compiles against
it rather than taking the number on trust.

TLS is [rustls](https://github.com/rustls/rustls) by default, so there is no
OpenSSL in the default dependency graph and no C toolchain needed to build.

---

## What this crate covers

One method per operation in the **published Eventium developer contract** —
the document the gateway serves at `https://api.eventium.ai/api/openapi.json`.
A byte-identical copy is compiled into the crate, so `contract_version()`
answers without a file or a network call.

Operations the platform implements but does not publish are **not** wrapped.
That is a deliberate boundary, not an omission: an undocumented route has no
compatibility guarantee, and an SDK that called one would break its users on
a deployment they could not see. `sdk/python/docs/API-SUPPORT-MATRIX.md`
governs that boundary for every official SDK.

| Namespace | Operations |
|---|---|
| `client.health()` | `check`, `dependencies` |
| `client.platform()` | `config` |
| `client.me()` | `scopes`, `capabilities`, `verify_credential` |
| `client.api_keys()` | `list`, `create`, `delete` |
| `client.webhooks()` | `event_types`, `list_endpoints`, `create_endpoint`, `update_endpoint`, `delete_endpoint`, `deliveries`, `send_test` |
| `client.chat()` | `list_threads`, `create_thread`, `stream` |
| `client.mcp()` | `list_tools`, `install_tool`, `invoke_tool` |
| `client.skills()` | `list`, `install` |
| `client.marketplace()` | `listings`, `create_listing`, `install` |
| `client.documents()` | `ingest` |
| `client.media()` | `init_upload` |
| `client.workspaces()` | `select_agent`, `select_memory` |

There is **no `projects` namespace**, because the published contract has no
projects collection. `client.me().scopes()` is the discovery operation, and
it returns the addressable workspace, project and channel contexts.

`Client::send` with a hand-built `Request` is public for the same reason: an
operation added to the contract after this release stays reachable without
waiting for a new version of this crate.

## Why this is native and not a binding to the C SDK

There is an Eventium C library, and wrapping it was considered and rejected.
The deciding reason is `Send`/`Sync`: with a native client the compiler
*proves* the client is safe to share across tasks, whereas over FFI the
author *asserts* it, and an incorrect assertion is a data race the type
system can no longer catch. `#![forbid(unsafe_code)]` is only meaningful
because of that choice.

The other three reasons: a wrapper's `unsafe` count scales with its API
surface; `rustls` + `hyper` cross-compile cleanly to every tier-1 target and
to `wasm32`, while a C library plus a system TLS needs a working C toolchain
per target; and `Result` would be a translation layer over error codes rather
than the error type itself, so `?` would stop working naturally.

## Authentication

`Client::from_env()` reads `EVENTIUM_API_KEY`, `EVENTIUM_BEARER_TOKEN` and
`EVENTIUM_BASE_URL`. Explicit builder calls win over the environment.

Four refusals, all at build time, before any request exists:

- a credential over plaintext `http://` outside loopback;
- an API key *and* a bearer token together — the gateway applies one, and
  silently ignoring the other is worse than refusing;
- a credential in the URL's userinfo;
- a credential header supplied through `.header()`, which would bypass the
  first three checks and would not be redacted from logs.

`client.is_authenticated()` reports whether a credential is **configured**,
not whether it is **accepted**. Only a request establishes that, and
`client.me().verify_credential()` is the cheap way to ask — it returns
`Ok(false)` only for a genuine 401, because "the gateway is down" and "your
key is wrong" are different answers, and collapsing them is how a service
tells someone to rotate a key that was fine.

## Errors

The gateway speaks three error dialects and documents one. The contract
describes `eventium.error.v1`; the credential layer answers before any
handler runs with a flat `{"error": "..."}` — every 401 looks like this — and
an unrouted path returns the framework's `{"code": 405, "message": "..."}`.
All three normalise to `ApiError`, so an auth failure is not reported as
"unknown error".

```rust
# use eventium::{Client, Error};
# async fn demo(client: Client) -> Result<(), Box<dyn std::error::Error>> {
match client.api_keys().list().await {
    Ok(keys) => println!("{} keys", keys.len()),
    Err(Error::Api(api)) if api.status == 401 => eprintln!("credential rejected"),
    Err(error) if error.is_retryable() => eprintln!("try again: {error}"),
    Err(error) => return Err(error.into()),
}
# Ok(())
# }
```

**Read `retryable` together with `retryable_stated`.** The gateway answers
`503` for a permanently closed entitlement gate as well as for a transient
failure. `retryable_stated` is `true` only when the *server* said so; when it
is `false`, this crate inferred the value from the status. Building a retry
policy on the first field alone is how a client retries forever against a
gate that will never open.

## Timeouts and retries

Separate connect, request and stream timeouts, because a streamed turn is
legitimately long while a connect that takes as long is broken.

A failed request is retried with **full jitter** — uniform over
`[0, capped_exponential]`, not `half + jitter`, which leaves every client
waking in the same half of the window. `Retry-After` is honoured and capped,
so a mistaken or hostile header cannot park a caller for an hour.

A **non-idempotent** request without an idempotency key is **not** replayed
on a transient failure unless the server itself said `retryable: true`: it
may already have been applied, and a silent duplicate is worse than a visible
error. `Request::idempotency_key` opts a write into retrying.

## Streaming chat

`/api/chat/stream` is NDJSON, not SSE, and it carries failures *inside* a
200: the status is sent before the first token exists.

```rust
# use eventium::Client;
# async fn demo(client: Client) -> Result<(), Box<dyn std::error::Error>> {
let mut stream = client.chat().stream("hello", None, None, None).await?;

while let Some(event) = stream.next_event().await? {
    print!("{}", event.text());
}

if !stream.completed() {
    eprintln!("incomplete; resume from {}", stream.last_event_id());
}
# Ok(())
# }
```

`next_event` returns an error for an in-stream `error` event, for events out
of sequence, and for a stream that ended without its terminal `done`. After a
clean loop, `completed()` is what separates "the turn finished" from "the
connection stopped" — a 200 is not evidence a turn finished.

`stream.cancel_handle()` gives a handle that is safe to move to another task;
cancelling makes the in-flight `next_event` return `Error::Cancelled`.

## Logging and secrets

`ConfigBuilder::logger` takes a callback. At debug level a request logs as:

```text
eventium request method=GET url=https://api.eventium.ai/api/health
    credential=X-Api-Key:evk_...[redacted, len=21] body_bytes=0 attempt=0
```

**No header value is ever logged**, secret or not. That is deliberately
stronger than redacting a list of known-secret header names: a header this
crate has never heard of still cannot leak, and `tests/security.rs` asserts
both the secret and the non-secret case. **Body content is never logged** —
only its length. **The URL is logged in full**, so do not put a secret in a
query parameter.

`Debug` on `Config`, `Client` and `Credential` is hand-written for the same
reason; deriving it anywhere in that chain would undo this, which a test
checks.

## Feature flags

| Feature | Default | What it does |
|---|---|---|
| `rustls-tls` | yes | TLS via rustls. No OpenSSL in the graph. |
| `native-tls` | no | The platform TLS stack instead. |
| `blocking` | no | reqwest's blocking client, for non-async callers. |

## Contract pinning

`src/contract/openapi.json` is a byte-identical copy of the authoritative
snapshot; `sdk/contract/pipeline/pin_contract.py --check` asserts that, and
`check_drift.py` compares the pin against the live gateway.

`tests/contract.rs` asserts every path this crate calls is published, that
the path table has not diverged from the Python SDK's, and — the part that
matters — it **derives** the set of page collection keys from the contract
rather than trusting the crate's own list. That guard exists because of
SDK-DEFECT-01, where a hand-kept list silently omitted `keys` in all four
official SDKs, `api_keys.list()` returned an empty collection from a
perfectly good response, and three green test suites certified the bug
because every fixture had been written from the code instead of from the
contract.

## Development

```bash
cargo test                       # 76 tests, no network required
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo doc --no-deps
```

The transport tests run a real HTTP server on a real loopback port and talk
to it through the same reqwest path used in production, because a stubbed
transport would test the stub.

## Status

**Published to crates.io as `eventium` 0.1.0** (2026-12-09). Install with
`cargo add eventium`.

Published from the maintainer workstation, not through CI: the bytes are the
qualified bytes -- re-packaging the qualified source reproduces the published
checksum exactly. The artifact is the one that was tested; it simply did not
travel through a CI pipeline.
`0.1.0` is pre-release: the API may change before `1.0`.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
