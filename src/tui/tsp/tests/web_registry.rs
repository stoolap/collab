//! Check the node vocabulary emitted by the existing Tern view tests.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use tern_sdk::reconcile::{Doc, Tree};

#[derive(serde::Deserialize)]
struct Registry {
    kinds: BTreeMap<String, BTreeSet<String>>,
    roles: BTreeSet<String>,
}

#[derive(serde::Deserialize)]
struct WebRegistry {
    #[serde(flatten)]
    supported: Registry,
    pending: Registry,
}

static REGISTRY: LazyLock<WebRegistry> = LazyLock::new(|| serde_json::from_str(include_str!("../../../../web/registry.json")).unwrap());

pub(super) fn check(view: &View<Msg>) {
    fn visit(node: &Tree, missing: &mut BTreeSet<String>) {
        let kind = node.kind();
        let supported = REGISTRY.supported.kinds.get(kind);
        let pending = REGISTRY.pending.kinds.get(kind);
        if supported.is_none() && pending.is_none() {
            missing.insert(format!("kind {kind}"));
        } else {
            for key in node.props().keys() {
                if ![supported, pending].into_iter().flatten().any(|props| props.contains(key)) {
                    missing.insert(format!("prop {kind}.{key}"));
                }
            }
        }
        if let Some(role) = node.props().get("role").and_then(|value| value.as_str())
            && !REGISTRY.supported.roles.contains(role)
            && !REGISTRY.pending.roles.contains(role)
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

/// The registered vocabulary is the union of what the web draws and what collab can emit.
/// Compare that union with the SDK output, not just the Rust view before reconciliation.
pub(super) fn check_corpus(kinds: &BTreeMap<String, u64>, props: &BTreeMap<String, BTreeMap<String, u64>>, roles: &BTreeMap<String, u64>) -> serde_json::Value {
    let mut known_kinds = REGISTRY.supported.kinds.clone();
    for (kind, props) in &REGISTRY.pending.kinds {
        known_kinds.entry(kind.clone()).or_default().extend(props.iter().cloned());
    }
    let known_roles: BTreeSet<_> = REGISTRY.supported.roles.union(&REGISTRY.pending.roles).collect();
    let mut unknown = BTreeSet::new();
    for kind in kinds.keys() {
        if let Some(known) = known_kinds.get(kind) {
            unknown.extend(props.get(kind).into_iter().flat_map(|p| p.keys()).filter(|p| !known.contains(*p)).map(|p| format!("{kind}.{p}")));
        } else {
            unknown.insert(kind.clone());
        }
    }
    unknown.extend(roles.keys().filter(|role| !known_roles.contains(role)).map(|role| format!("role {role}")));
    assert!(unknown.is_empty(), "SDK output missing from web/registry.json: {unknown:?}");

    let absent_kinds: Vec<_> = known_kinds.keys().filter(|kind| !kinds.contains_key(*kind)).collect();
    let mut absent_props = BTreeSet::new();
    for (kind, known) in &known_kinds {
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
        "roles": known_roles.into_iter().filter(|role| !roles.contains_key(*role)).collect::<Vec<_>>(),
    })
}
