use std::path::Path;

use serde_json::{Value, json};

use crate::rules::CLAUDE_SEARCH_AGENT;

pub(super) const ATTESTATION: &str = "\ncollab search agent: v1";
pub(super) const BRIEF: &str =
    "Use the read-only collab-search agent in the foreground to search many files when you need only a short summary with file and line references.";

/// The marker is between launch settings and the saved MCP tool set, not
/// part of the model's instructions.
pub(super) fn enabled_in(kept: &str) -> bool {
    kept.rsplit_once("\ncollab tool set: ").is_some_and(|(before, _)| before.ends_with(ATTESTATION))
}

pub(super) fn wanted(data: &Path, name: &str) -> bool {
    crate::runtime::worktree::vars_in(data, name).iter().rfind(|(k, _)| k == "COLLAB_CLAUDE_SEARCH").is_some_and(|(_, v)| v == "1")
}

pub(super) fn definition() -> Value {
    json!({(CLAUDE_SEARCH_AGENT): {
        "description": "Search many files in the worktree.",
        "prompt": "Use Read, Grep, and Glob in this worktree. Return at most 20 lines with file and line references.",
        "tools": ["Read", "Grep", "Glob"],
        "model": "haiku",
        "permissionMode": "dontAsk",
        "background": false,
        "maxTurns": 4,
    }})
}
