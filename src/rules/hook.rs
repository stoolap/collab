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

//! Claude Code's PreToolUse hook: its event read, the turn and the search
//! agent checked, and the rules' verdict given in the hook's own format.

use std::path::Path;

use super::shell::direct_lock;
use super::{Denial, UNREAD, Verdict, browser_plan_refusal, refusals, task_gate, verdict};

/// The refusals of a Move Lines call, in `main_turn_refusal`'s order.
const MOVE_REFUSALS: [&str; 4] = [
    "Move Lines requires a verified main turn.",
    "Use Move Lines in the main turn, not in a subagent.",
    "Move Lines cannot edit files in plan mode.",
    "Move Lines cannot verify the edit permission mode.",
];

/// The refusals of a call of a person's MCP tool that collab's server
/// lists, in `main_turn_refusal`'s order.
const MCP_REFUSALS: [&str; 4] = [
    "MCP tools require a verified main turn.",
    "Use MCP tools in the main turn, not in a subagent.",
    "MCP tools do not run in plan mode.",
    "MCP tools cannot verify the permission mode.",
];

/// Why Claude Code's PreToolUse event for a Move Lines call or a person's
/// MCP tool is refused before any rule, from `said`: it is not a main
/// turn's call, it is a subagent's, its mode is plan, or its mode is
/// unknown (Claude Code 2.1.340 sends `permission_mode` and `tool_use_id`
/// with each event, and `agent_id` in a subagent's).
fn main_turn_refusal(event: &serde_json::Value, said: [&'static str; 4]) -> Option<&'static str> {
    let present = |key: &str| event[key].as_str().is_some_and(|v| !v.is_empty());
    if event["hook_event_name"] != "PreToolUse" || !present("session_id") || !present("tool_use_id") {
        return Some(said[0]);
    }
    if !event["agent_id"].is_null() || !event["agent_type"].is_null() {
        return Some(said[1]);
    }
    match event["permission_mode"].as_str() {
        Some("default" | "acceptEdits" | "auto") => None,
        Some("plan") => Some(said[2]),
        _ => Some(said[3]),
    }
}

/// The hook's reason when it asks collab about a Move Lines call, the
/// mode it saw after it: Claude Code passes it on in the request's
/// `decision_reason`, and collab answers as the stricter of that mode and
/// its own.
pub(crate) const MOVE_ASK: &str = "collab answers each Move Lines call; mode ";

/// The hook's reason when it asks collab about a call of a person's MCP
/// tool: the person answers each on a card, in every mode.
pub(crate) const MCP_ASK: &str = "collab asks the person of each MCP call; mode ";

/// The hook's reason when it asks the person about an edit of a file of
/// theirs (`asked`), the rule's refusal after it: Claude Code passes it on
/// in the request's `decision_reason`, and collab shows it on the card.
pub(crate) const RULE_ASK: &str = "collab asks the person: ";

/// The hook: Claude Code's PreToolUse event in, a refusal out when a rule
/// is broken, a file of collab's is edited by member `name`, or `name`
/// makes the call it loops on once more; nothing (the
/// call goes on) otherwise, also when there is no rules file. A rules
/// file it cannot read (`unread_rules`) and an event it cannot read
/// (`unread`) are refused: collab cannot say what the call does. A Move Lines call that
/// passes is asked of collab, which answers it as the member's mode says
/// and keeps the answer for that one call (`move_lines::grant`); with no
/// answer kept, the server refuses the call. So is a call of a person's
/// MCP tool that collab's server lists, which the person answers on a
/// card in every mode (`forward`). An edit of a file of the
/// person's is asked of the person in a main turn out of plan mode, and
/// refused as before in a subagent or in plan mode.
pub fn hook(data: &Path, name: Option<&str>, event: &str) -> Option<String> {
    hook_with_lock(data, name, event, |_, _| None)
}

/// The Claude hook with a nonblocking query for the current resource lock holder.
pub fn hook_with_lock(data: &Path, name: Option<&str>, event: &str, held: impl FnOnce(&str, &Path) -> Option<String>) -> Option<String> {
    // each refusal of a member's call is kept (`refusals`)
    let keep = |tool: &str, input: &serde_json::Value, rule: &str, reason: &str| {
        if let Some(name) = name {
            refusals::record(data, name, "claude", tool, input, rule, reason);
        }
    };
    let unread_event = |why: &str| {
        keep("", &serde_json::Value::Null, "unread", UNREAD);
        Some(unread(why))
    };
    let e: serde_json::Value = match serde_json::from_str(event) {
        Ok(e) => e,
        Err(why) => return unread_event(&format!("the event is not JSON: {why}")),
    };
    let Some(tool) = e["tool_name"].as_str() else { return unread_event("the event has no tool_name") };
    let input = &e["tool_input"];
    if let Some(reason) = name.and_then(|name| task_gate::refusal(data, name)) {
        keep(tool, input, "task-gate", &reason);
        return Some(decided("deny", &reason));
    }
    if name.is_some() && tool == "AskUserQuestion" {
        return Some(decided("deny", crate::mcp::ASK_FALLBACK));
    }
    let cwd = Path::new(e["cwd"].as_str().unwrap_or(""));
    let moving = tool == "mcp__collab__move_lines";
    let forwarded = crate::mcp::is_forwarded(tool);
    let refused = match (moving, forwarded) {
        (true, _) => main_turn_refusal(&e, MOVE_REFUSALS),
        (_, true) => main_turn_refusal(&e, MCP_REFUSALS),
        _ => None,
    };
    let refused = refused.map(|m| Verdict::Deny(Denial { reason: m.to_owned(), rule: "turn", focus: None }));
    let main_turn = e["permission_mode"] != "plan" && e["agent_id"].is_null() && e["agent_type"].is_null();
    let mode = e["permission_mode"].as_str().unwrap_or_default();
    if tool == "mcp__collab__browser"
        && mode == "plan"
        && let Some(reason) = browser_plan_refusal(input)
    {
        keep(tool, input, "turn", reason);
        return Some(decided("deny", reason));
    }
    let (decision, reason) = match refused.or_else(|| verdict(data, name, tool, input, cwd, false, false)) {
        Some(Verdict::Ask(why)) if main_turn => ("ask", format!("{RULE_ASK}collab's rule: {why}")),
        Some(Verdict::Deny(denial)) => {
            if let Some(name) = name {
                denial.keep(data, name, "claude", tool, input);
            }
            ("deny", format!("collab's rule: {}", denial.reason))
        }
        Some(Verdict::Ask(message)) => {
            keep(tool, input, "person-file", &message);
            ("deny", format!("collab's rule: {message}"))
        }
        None if moving => ("ask", format!("{MOVE_ASK}{mode}")),
        None if forwarded => ("ask", format!("{MCP_ASK}{mode}")),
        None => {
            if name.is_none() || tool != "Bash" || e["hook_event_name"] != "PreToolUse" || input["run_in_background"] != true || input.get("timeout").is_some()
            {
                return None;
            }
            let argv = direct_lock(input["command"].as_str()?)?;
            let lock = &argv[2];
            let holder = held(lock, cwd)?;
            let reason = format!("Lock {lock} is held by {holder}. Set timeout (ms) to your run budget plus the estimated wait. The release time is unknown.");
            keep(tool, input, "resource-lock-timeout", &reason);
            ("deny", reason)
        }
    };
    Some(decided(decision, &reason))
}

/// The hook's refusal of a call it could not read, `why` in collab's log
/// for the person: the member is told to tell them.
pub fn unread(why: &str) -> String {
    crate::log!("collab hook: a tool call was refused: {why}");
    decided("deny", &format!("collab's rule: {UNREAD}"))
}

fn decided(decision: &str, reason: &str) -> String {
    serde_json::json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": decision,
        "permissionDecisionReason": reason,
    }})
    .to_string()
}
