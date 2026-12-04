// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The group's rules (after omp's rulebook): a tool call a
//! member is about to make is checked against them before it runs, by
//! Claude Code's PreToolUse hook (`collab hook`), and one that matches is
//! refused with the rule's words, so a correction said once holds.
//!
//! The rules file is the group's (`rules` in its data directory), a rule a
//! line: `TOOL | TEXT | MESSAGE`. A call of TOOL whose input holds TEXT is
//! refused with MESSAGE; an empty TEXT refuses every call of TOOL. For Bash
//! the input is its command, for another tool its arguments as JSON. Lines
//! starting with `#` and blank lines are left out.

use std::path::Path;

pub const FILE: &str = "rules";

/// What a new group's rules file holds: the corrections said most often.
pub const DEFAULT: &str = "\
# A rule a line: TOOL | TEXT | MESSAGE. A member's call of TOOL whose input
# holds TEXT is refused with MESSAGE before it runs; an empty TEXT refuses
# every call of TOOL. For Bash the input is its command, for another tool its
# arguments as JSON. Members see a change from their next call on.
Bash | sed -i | Change files with your Edit or Write tool, not sed: each change then stays one exact, reviewable edit.
Bash | sed --in-place | Change files with your Edit or Write tool, not sed: each change then stays one exact, reviewable edit.
Bash | perl -pi | Change files with your Edit or Write tool, not perl: each change then stays one exact, reviewable edit.
Bash | git stash pop | Never pop the shared stash: another session's entry may be on top. Set work aside with a WIP commit.
";

/// The message of the first rule `tool`'s call with `input` breaks.
pub fn broken(rules: &str, tool: &str, input: &serde_json::Value) -> Option<String> {
    let text = match (tool, input["command"].as_str()) {
        ("Bash", Some(c)) => c.to_owned(),
        _ => input.to_string(),
    };
    rules.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).find_map(|l| {
        let mut parts = l.splitn(3, '|').map(str::trim);
        let (t, needle, message) = (parts.next()?, parts.next()?, parts.next()?);
        (t == tool && text.contains(needle)).then(|| message.to_owned())
    })
}

/// The hook: Claude Code's PreToolUse event in, a refusal out when a rule
/// is broken; nothing (the call goes on) otherwise, also when the rules or
/// the event cannot be read: a rule never stops the work by failing.
pub fn hook(data: &Path, event: &str) -> Option<String> {
    let rules = std::fs::read_to_string(data.join(FILE)).ok()?;
    let e: serde_json::Value = serde_json::from_str(event).ok()?;
    let message = broken(&rules, e["tool_name"].as_str()?, &e["tool_input"])?;
    Some(
        serde_json::json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": format!("collab's rule: {message}"),
        }})
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_call_that_holds_a_rule_s_text_is_refused_with_its_words() {
        let bash = |c: &str| json!({ "command": c });
        assert!(broken(DEFAULT, "Bash", &bash("sed -i 's/a/b/' src/x.rs")).is_some_and(|m| m.contains("not sed")));
        // reading with sed is no change
        assert_eq!(broken(DEFAULT, "Bash", &bash("sed -n 1,20p src/x.rs")), None);
        // only the rule's tool: an edit whose text says "sed -i" goes on
        assert_eq!(broken(DEFAULT, "Edit", &json!({ "new_string": "sed -i" })), None);
        // an empty text refuses every call of its tool; comments are no rules
        let rules = "# Bash | ls | no\nmcp__collab__wait |  | End your turn instead.";
        assert_eq!(broken(rules, "mcp__collab__wait", &json!({})).as_deref(), Some("End your turn instead."));
        assert_eq!(broken(rules, "Bash", &bash("ls")), None);
    }

    #[test]
    fn the_hook_refuses_as_claude_code_reads_it_and_else_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let event = json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": "git stash pop" } }).to_string();
        // no rules file: the call goes on
        assert_eq!(hook(dir.path(), &event), None);
        std::fs::write(dir.path().join(FILE), DEFAULT).unwrap();
        let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), &event).unwrap()).unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().starts_with("collab's rule: Never pop"));
        assert_eq!(hook(dir.path(), "not json"), None);
    }
}
