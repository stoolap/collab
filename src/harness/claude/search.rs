use std::path::Path;

use serde_json::{Value, json};

use crate::rules::CLAUDE_SEARCH_AGENT;

pub(super) const BRIEF: &str =
    "Use the read-only collab-search agent in the foreground to search many files when you need only a short summary with file and line references.";

const TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Version {
    V1,
    V2,
}

impl Version {
    pub(super) fn attestation(self) -> &'static str {
        match self {
            Self::V1 => "\ncollab search agent: v1",
            Self::V2 => "\ncollab search agent: v2",
        }
    }
}

/// The marker is between launch settings and the saved MCP tool set, not
/// part of the model's instructions.
pub(super) fn version_in(kept: &str) -> Option<Version> {
    let (before, _) = kept.rsplit_once("\ncollab tool set: ")?;
    [Version::V1, Version::V2].into_iter().find(|v| before.ends_with(v.attestation()))
}

pub(super) fn add_tools(chosen: &mut Vec<&str>, version: Version) {
    if !chosen.iter().any(|name| matches!(name.trim(), "Agent" | "Task")) {
        chosen.push("Agent");
    }
    // Claude Code applies the parent's --tools restrictions to the child.
    if version == Version::V2 {
        for tool in TOOLS {
            if !chosen.iter().any(|name| name.trim() == tool) {
                chosen.push(tool);
            }
        }
    }
}

pub(super) fn wanted(data: &Path, name: &str) -> bool {
    crate::runtime::worktree::vars_in(data, name).iter().rfind(|(k, _)| k == "COLLAB_CLAUDE_SEARCH").is_some_and(|(_, v)| v == "1")
}

pub(super) fn definition() -> Value {
    json!({(CLAUDE_SEARCH_AGENT): {
        "description": "Search many files in the worktree.",
        "prompt": "Use Read, Grep, and Glob in this worktree. Return at most 20 lines with file and line references.",
        "tools": TOOLS,
        "model": "haiku",
        "permissionMode": "dontAsk",
        "background": false,
        "maxTurns": 4,
    }})
}

#[test]
fn a_claude_search_adds_only_missing_tools_to_a_custom_list() {
    let mut tools = vec!["Bash", "Task", " Glob"];
    add_tools(&mut tools, Version::V2);
    assert_eq!(tools, ["Bash", "Task", " Glob", "Read", "Grep"]);
}

#[derive(Default)]
pub(super) struct Usage {
    model: String,
    last_result: Option<u64>,
    started: bool,
    pub(super) lost: bool,
}

impl Usage {
    pub(super) fn main_model(&mut self, m: &Value) {
        if let Some(model) = m["message"]["model"].as_str().filter(|m| *m != self.model) {
            self.model.clear();
            self.model.push_str(model);
        }
    }

    pub(super) fn system(&mut self, m: &Value) {
        if m["subtype"] == "task_started" && m["subagent_type"] == CLAUDE_SEARCH_AGENT {
            self.started = true;
        } else if self.started && m["subtype"] == "task_notification" && m["status"] == "stopped" {
            self.lost = true;
        }
    }

    pub(super) fn repeated(&mut self, m: &Value) -> bool {
        if m["isReplay"] == true {
            return true;
        }
        let Some(index) = m["result_index"].as_u64() else { return false };
        if self.last_result.is_some_and(|last| last >= index) {
            return true;
        }
        self.last_result = Some(index);
        false
    }

    pub(super) fn window(&self, m: &Value) -> u64 {
        m["modelUsage"][self.model.as_str()]["contextWindow"].as_u64().unwrap_or(0)
    }

    pub(super) fn take(&mut self, m: &Value) -> Option<[u64; 3]> {
        let lost = std::mem::take(&mut self.lost);
        let started = std::mem::take(&mut self.started);
        // Killed counts persist into later successful results. Only use them
        // as the fallback when this result reports an aborted tool.
        let aborted = m["terminal_reason"] == "aborted_tools"
            && m["subagent_stats"]["killed"].as_object().is_some_and(|counts| counts.values().any(|n| n.as_u64().is_some_and(|n| n > 0)));
        if lost || aborted || self.model.contains("haiku") {
            return None;
        }
        // Unlike modelUsage, this ledger does not carry tokens from earlier
        // turns or earlier processes of this session. A hand-back counts only
        // the child's last request. Haiku may also serve auxiliary requests.
        let ledger = m["model_usage_since_last_result"].as_object()?;
        let mut total = [0u64; 3];
        let mut found = false;
        for (model, u) in ledger {
            if !u["canonicalModel"].as_str().unwrap_or(model).contains("haiku") {
                continue;
            }
            if self.model.is_empty() {
                return None;
            }
            found = true;
            let cached = u["cacheReadInputTokens"].as_u64()?;
            let input = u["inputTokens"].as_u64()?.saturating_add(u["cacheCreationInputTokens"].as_u64()?).saturating_add(cached);
            for (sum, value) in total.iter_mut().zip([input, cached, u["outputTokens"].as_u64()?]) {
                *sum = sum.saturating_add(value);
            }
        }
        (found || !started).then_some(total)
    }
}
