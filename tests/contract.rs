//! The SDK is checked against the pinned contract, not against itself.
//!
//! The guard in `every_contract_collection_key_is_recognised` is the one
//! that matters. It **derives** the set of collection keys from the
//! document rather than trusting `COLLECTION_KEYS` to be complete, because
//! that list being trusted is exactly how SDK-DEFECT-01 happened: `keys`
//! was missing from it in all four official SDKs, `api_keys.list()`
//! returned an empty collection from a perfectly good response, and three
//! green test suites certified the bug because each fixture had been
//! written from the implementation instead of from the contract.

use std::collections::BTreeSet;

use eventium::{contract, page, paths, Client, COLLECTION_KEYS};
use serde_json::Value;

/// How deep `$ref` chains are followed. A cycle in the document must fail
/// the test rather than the stack.
const MAX_REF_DEPTH: usize = 8;

fn resolve<'a>(root: &'a Value, schema: &'a Value, depth: usize) -> Option<&'a Value> {
    if depth > MAX_REF_DEPTH {
        return None;
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let name = reference.strip_prefix("#/components/schemas/")?;
        let target = root.get("components")?.get("schemas")?.get(name)?;
        return resolve(root, target, depth + 1);
    }
    Some(schema)
}

/// Every property of a 2xx response body that the contract types as an
/// array. These are the page collections a client must be able to read.
fn contract_collection_keys() -> BTreeSet<String> {
    let root = contract::snapshot();
    let mut found = BTreeSet::new();

    let Some(paths) = root.get("paths").and_then(Value::as_object) else {
        return found;
    };

    for (_, item) in paths {
        let Some(operations) = item.as_object() else {
            continue;
        };
        for (_, operation) in operations {
            let Some(responses) = operation.get("responses").and_then(Value::as_object) else {
                continue;
            };
            for (status, response) in responses {
                if !status.starts_with('2') {
                    continue;
                }
                let Some(schema) = response
                    .get("content")
                    .and_then(|content| content.get("application/json"))
                    .and_then(|json| json.get("schema"))
                else {
                    continue;
                };
                let Some(resolved) = resolve(root, schema, 0) else {
                    continue;
                };
                let Some(properties) = resolved.get("properties").and_then(Value::as_object) else {
                    continue;
                };
                for (name, property) in properties {
                    let Some(property) = resolve(root, property, 0) else {
                        continue;
                    };
                    if property.get("type").and_then(Value::as_str) == Some("array") {
                        found.insert(name.clone());
                    }
                }
            }
        }
    }
    found
}

#[test]
fn the_contract_still_declares_collections_to_find() {
    // Guard the guard, and assert it FIRST rather than relying on a
    // neighbouring test to notice. A derivation that silently stops
    // matching the document's shape requires nothing, and a requirement of
    // nothing is satisfied by anything -- which reads as green and is worse
    // than having no guard at all.
    let derived = contract_collection_keys();
    assert!(
        derived.len() >= 5,
        "the derivation found only {} collection keys ({derived:?}); it has \
         stopped matching the document's shape, so the guard below would \
         require nothing",
        derived.len()
    );
    assert!(
        derived.contains("keys"),
        "the contract declares GET /api/api-keys with a `keys` array; a \
         derivation that cannot see it cannot protect against SDK-DEFECT-01"
    );
}

#[test]
fn every_contract_collection_key_is_recognised() {
    let derived = contract_collection_keys();
    assert!(
        !derived.is_empty(),
        "nothing derived; see the companion test"
    );

    let missing: Vec<&String> = derived
        .iter()
        .filter(|key| !COLLECTION_KEYS.contains(&key.as_str()))
        .collect();

    assert!(
        missing.is_empty(),
        "the page reader does not recognise {missing:?}, so those operations \
         would return an empty collection from a successful response. Append \
         them to COLLECTION_KEYS -- append, never insert, because precedence \
         is observable for a response carrying two."
    );
}

#[test]
fn the_recognised_set_is_a_superset_not_an_equal_set() {
    // Deliberately NOT an equality check. Several entries in COLLECTION_KEYS
    // are observed gateway behaviour the contract does not type, and
    // tightening this to equality would delete tolerance the SDK needs.
    let derived = contract_collection_keys();
    assert!(
        COLLECTION_KEYS.len() > derived.len(),
        "COLLECTION_KEYS should also carry untyped-but-observed keys"
    );
}

#[test]
fn the_api_keys_collection_is_read_by_count() {
    // The defect returned an EMPTY collection rather than a wrong one, so
    // the assertion is on the count. Checking `[0]["id"]` cannot tell
    // "empty" from "absent".
    let body = serde_json::json!({"keys": [{"id": "k1"}, {"id": "k2"}]});
    assert_eq!(page::page_items(&body).map(Vec::len), Some(2));
}

#[test]
fn every_path_this_sdk_calls_is_published() {
    assert!(!paths::PATHS.is_empty(), "the path table is empty");
    for (name, template) in paths::PATHS {
        assert!(
            contract::publishes(template),
            "{name} -> {template} is not in the published contract"
        );
    }
}

#[test]
fn the_contract_publishes_thirty_four_paths() {
    assert_eq!(
        contract::paths().len(),
        34,
        "the pinned contract changed shape; re-pin deliberately rather than \
         relaxing this number"
    );
    assert_eq!(contract::version(), "2026-08-11");
}

#[test]
fn no_projects_operation_is_claimed_anywhere() {
    // The contract has no /projects collection. If this SDK ever grows one
    // without the contract growing the operation, this fails -- which is
    // the point.
    let published = contract::paths();
    assert!(
        !published.is_empty(),
        "no paths parsed; this assertion would be vacuous"
    );
    assert!(
        !published.iter().any(|path| path.contains("project")),
        "the contract now publishes a project path; the SDK may add one"
    );
    assert!(
        !paths::PATHS.iter().any(|(_, p)| p.contains("/projects")),
        "this SDK claims a /projects path the contract does not publish"
    );
}

#[test]
fn the_path_table_matches_the_python_sdk() {
    // Requirement 8: the path tables must not diverge between languages.
    // Parsed out of the Python source rather than copied, so a change there
    // that is not mirrored here fails rather than drifting.
    let python = match std::fs::read_to_string("../python/src/eventium/resources/_shared.py") {
        Ok(text) => text,
        // Absent in a packaged crate, where only this directory ships.
        Err(_) => return,
    };
    let table = python
        .split("PATHS: Dict[str, str] = {")
        .nth(1)
        .expect("the Python PATHS table moved");
    // Terminate on a `}` in the first column, not on the first `}` in the
    // text. Several values contain a `{placeholder}`, so splitting on the
    // character truncated the table at the ninth entry and silently compared
    // a third of it -- which the floor assertion below is what caught.
    let body: String = table
        .lines()
        .take_while(|line| *line != "}")
        .collect::<Vec<_>>()
        .join("\n");

    let mut python_paths = BTreeSet::new();
    for line in body.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        let mut parts = line.splitn(2, ':');
        let name = parts.next().unwrap().trim().trim_matches('"');
        let value = parts
            .next()
            .unwrap()
            .trim()
            .trim_end_matches(',')
            .trim_matches('"');
        python_paths.insert((name.to_string(), value.to_string()));
    }

    assert!(
        python_paths.len() >= 20,
        "parsed only {} entries from the Python table; the parser is broken, \
         not the tables",
        python_paths.len()
    );

    let rust_paths: BTreeSet<(String, String)> = paths::PATHS
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();

    assert_eq!(
        rust_paths, python_paths,
        "the Rust and Python path tables have diverged"
    );
}

#[test]
fn the_client_reports_the_pinned_contract() {
    let client = Client::with_api_key("evk_x").unwrap();
    assert_eq!(client.contract_version(), "2026-08-11");
}
