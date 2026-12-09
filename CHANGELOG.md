# Changelog

All notable changes to the `eventium` crate.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

Nothing yet.

## [0.1.0] - 2026-11-12

Initial release. **Published to crates.io as `eventium` 0.1.0** on 2026-12-09,
verified by a live registry probe and a clean-room install.

### Added

- A native async client for every operation in the published Eventium
  developer contract, pinned at version `2026-08-11` and embedded in the
  crate so `contract_version()` needs no network call.
- Twelve namespaces: `health`, `platform`, `me`, `api_keys`, `webhooks`,
  `chat`, `mcp`, `skills`, `marketplace`, `documents`, `media`, `workspaces`.
- One error type over the gateway's three wire dialects, carrying `code`,
  `retryable` and `retryable_stated` — the last of which records whether the
  *server* stated retryability or the SDK inferred it, because a 503 is
  returned both for a transient failure and for a permanently closed
  entitlement gate.
- NDJSON chat streaming with `Last-Event-ID` resumption, cancellation from
  another task, out-of-order detection, and a truncated-stream error: a 200
  is not a completed turn.
- Bounded, full-jitter retries that refuse to replay a non-idempotent
  request without an idempotency key or an explicit server statement.
- Credential handling that refuses plaintext outside loopback, refuses two
  credentials at once, refuses a credential in the URL, and refuses one
  supplied through the extra-header builder.
- Secret redaction using the same name lists as the other official SDKs,
  asserted against the Python source rather than copied.

### Notes

- `COLLECTION_KEYS` includes `keys` from the first release. The other four
  SDKs shipped release candidates without it (SDK-DEFECT-01), which made
  `api_keys.list()` return an empty collection from a successful response.
  This crate's guard derives the required set from the pinned contract
  rather than trusting that list, and was verified by reintroducing the
  defect.
