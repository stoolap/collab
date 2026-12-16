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
