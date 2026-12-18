//! Check the node vocabulary emitted by the existing Tern view tests.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use tern_sdk::reconcile::{Doc, Tree};

/// What collab sends: web/src/tests/kind-fixtures.test.ts checks that the web library takes each kind and prop.
#[derive(serde::Deserialize)]
struct Registry {
    kinds: BTreeMap<String, BTreeSet<String>>,
    roles: BTreeSet<String>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| serde_json::from_str(include_str!("../../../../web/registry.json")).unwrap());

pub(super) fn check(view: &View<Msg>) {
    fn visit(node: &Tree, missing: &mut BTreeSet<String>) {
        let kind = node.kind();
        match REGISTRY.kinds.get(kind) {
            None => {
                missing.insert(format!("kind {kind}"));
            }
            Some(known) => missing.extend(node.props().keys().filter(|key| !known.contains(*key)).map(|key| format!("prop {kind}.{key}"))),
        }
        if let Some(role) = node.props().get("role").and_then(|value| value.as_str())
            && !REGISTRY.roles.contains(role)
        {
            missing.insert(format!("role {role}"));
        }
        for child in node.children() {
            visit(child, missing);
        }
    }

    let mut missing = BTreeSet::new();
    let doc = Doc::from_view(view.clone()).unwrap();
    for node in doc.regions().iter().flatten() {
        visit(node, &mut missing);
    }
    assert!(missing.is_empty(), "Missing from web/registry.json: {missing:?}");
}

/// Compare the registry with the SDK output, not just the Rust view before reconciliation.
pub(super) fn check_corpus(kinds: &BTreeMap<String, u64>, props: &BTreeMap<String, BTreeMap<String, u64>>, roles: &BTreeMap<String, u64>) -> serde_json::Value {
    let known_kinds = &REGISTRY.kinds;
    let known_roles = &REGISTRY.roles;
    let mut unknown = BTreeSet::new();
    for kind in kinds.keys() {
        if let Some(known) = known_kinds.get(kind) {
            unknown.extend(props.get(kind).into_iter().flat_map(|p| p.keys()).filter(|p| !known.contains(*p)).map(|p| format!("{kind}.{p}")));
        } else {
            unknown.insert(kind.clone());
        }
    }
    unknown.extend(roles.keys().filter(|role| !known_roles.contains(*role)).map(|role| format!("role {role}")));
    assert!(unknown.is_empty(), "SDK output missing from web/registry.json: {unknown:?}");

    let absent_kinds: Vec<_> = known_kinds.keys().filter(|kind| !kinds.contains_key(*kind)).collect();
    let mut absent_props = BTreeSet::new();
    for (kind, known) in known_kinds {
        for prop in known {
            if !props.get(kind).is_some_and(|observed| observed.contains_key(prop)) {
                absent_props.insert(format!("{kind}.{prop}"));
            }
        }
    }
    let exceptions: BTreeMap<String, String> = serde_json::from_str(include_str!("../../../../web/fixtures/corpus-exceptions.json")).unwrap();
    let allowed: BTreeSet<_> = exceptions.keys().cloned().collect();
    assert!(exceptions.values().all(|reason| !reason.trim().is_empty()));
    assert!(absent_kinds.is_empty(), "Kinds missing from the SDK recordings: {absent_kinds:?}");
    assert_eq!(
        absent_props, allowed,
        "Add a recording for each missing property or explain why it is not exercised. Remove exceptions once they are recorded."
    );
    serde_json::json!({
        "kinds": absent_kinds,
        "props": exceptions,
        "roles": known_roles.iter().filter(|role| !roles.contains_key(*role)).collect::<Vec<_>>(),
    })
}
