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

//! A Codex member's stream: what `codex app-server` says over stdio, read
//! as the `AgentEvent`s a Claude Code member's stream-json gives (task
//! 763). What app-server sends is in tests/codex, from task 755's spike.

use serde_json::{Value, json};

use crate::agents::{AgentEvent, Init, Limit};

/// The id an Ask carries for a plan from plan mode: no request of
/// app-server's waits on it, so its answer is not sent (task 764).
pub const PLAN_ASK: &str = "plan:";

/// Reads app-server's lines one at a time; it keeps the context window the
/// last token count gave, which a turn's end carries.
#[derive(Default)]
pub struct Reader {
    window: u64,
}

impl Reader {
    pub fn events(&mut self, m: Value) -> Vec<AgentEvent> {
        let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let p = &m["params"];
        let item = &p["item"];
        let mut out = Vec::new();
        match m["method"].as_str().unwrap_or_default() {
            "thread/started" => {
                let t = &p["thread"];
                out.push(AgentEvent::Session(s(&t["id"])));
                out.push(AgentEvent::Init(Init { model: s(&t["model"]), version: s(&t["cliVersion"]), ..Init::default() }));
            }
            "item/agentMessage/delta" => out.push(AgentEvent::Delta(s(&p["delta"]))),
            "item/started" => {
                if let Some((name, input)) = call(item) {
                    out.push(AgentEvent::ToolUse { id: s(&item["id"]), name, input });
                }
            }
            "item/completed" => match item["type"].as_str() {
                Some("agentMessage") if !s(&item["text"]).trim().is_empty() => out.push(AgentEvent::Text(s(&item["text"]))),
                Some("reasoning") => {
                    let summary = item["summary"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
                    if !summary.trim().is_empty() {
                        out.push(AgentEvent::Thinking(summary));
                    }
                }
                Some("contextCompaction") => out.push(AgentEvent::Compacted { auto: true, before: 0, after: 0 }),
                // plan mode's plan, as Claude Code's ExitPlanMode asks it
                Some("plan") => out.push(AgentEvent::Ask {
                    request_id: format!("{PLAN_ASK}{}", s(&item["id"])),
                    tool: "ExitPlanMode".into(),
                    input: json!({ "plan": s(&item["text"]) }),
                    suggestions: Value::Null,
                }),
                Some(_) if call(item).is_some() => out.push(AgentEvent::ToolResult { id: s(&item["id"]), is_error: failed(item), text: result(item) }),
                _ => {}
            },
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let (tool, input) = match p["command"].as_str() {
                    Some(c) => ("Bash", json!({ "command": shell_command(p).unwrap_or(c) })),
                    None => ("Edit", json!({ "file_path": s(&p["grantRoot"]), "reason": s(&p["reason"]) })),
                };
                out.push(AgentEvent::Ask { request_id: m["id"].to_string(), tool: tool.into(), input, suggestions: Value::Null });
            }
            "thread/tokenUsage/updated" => {
                let u = &p["tokenUsage"];
                if let Some(w) = u["modelContextWindow"].as_u64() {
                    self.window = w;
                }
                if let Some(n) = u["last"]["inputTokens"].as_u64().filter(|&n| n > 0) {
                    out.push(AgentEvent::Context(n, None));
                }
            }
            "account/rateLimits/updated" => {
                let r = &p["rateLimits"];
                let reached = !r["rateLimitReachedType"].is_null();
                let limits = ["primary", "secondary"].iter().filter(|k| r[**k].is_object()).map(|k| {
                    let w = &r[*k];
                    Limit {
                        name: window_name(w["windowDurationMins"].as_u64().unwrap_or(0)),
                        used: w["usedPercent"].as_f64().unwrap_or(0.0) / 100.0,
                        resets: w["resetsAt"].as_i64().unwrap_or(0),
                        status: if reached { "rejected" } else { "allowed" }.into(),
                    }
                });
                out.push(AgentEvent::Limits(limits.collect()));
            }
            "turn/completed" => {
                let t = &p["turn"];
                // an interrupt (/stop, a steer) is no failure (alice #7305)
                let is_error = t["status"] == "failed";
                let error = if is_error { s(&t["error"]["message"]).lines().next().unwrap_or("turn failed").to_owned() } else { String::new() };
                out.push(AgentEvent::TurnEnd { is_error, cost: 0.0, window: self.window, error });
            }
            _ => {}
        }
        out
    }
}

/// An item that is a call, as Claude Code's tool names and inputs say it,
/// so its card reads the same: a shell command is Bash, a patch an Edit
/// of its first file, an MCP tool mcp__server__tool.
fn call(item: &Value) -> Option<(String, Value)> {
    match item["type"].as_str()? {
        "commandExecution" => Some(("Bash".into(), json!({ "command": shell_command(item).unwrap_or_else(|| item["command"].as_str().unwrap_or_default()) }))),
        "fileChange" => {
            let path = item["changes"][0]["path"].as_str().unwrap_or_default();
            Some(("Edit".into(), json!({ "file_path": path })))
        }
        "mcpToolCall" => {
            let name = format!("mcp__{}__{}", item["server"].as_str().unwrap_or_default(), item["tool"].as_str().unwrap_or_default());
            Some((name, item["arguments"].clone()))
        }
        _ => None,
    }
}

/// The command as the member wrote it, not wrapped in its shell (`zsh -lc '…'`).
fn shell_command(v: &Value) -> Option<&str> {
    match v["commandActions"].as_array()?.as_slice() {
        [one] => one["command"].as_str(),
        _ => None,
    }
}

fn failed(item: &Value) -> bool {
    item["status"] != "completed" || item["exitCode"].as_i64().is_some_and(|c| c != 0) || !item["error"].is_null()
}

fn result(item: &Value) -> String {
    match item["type"].as_str() {
        Some("mcpToolCall") => match &item["error"] {
            Value::Null => item["result"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"),
            e => e["message"].as_str().map_or_else(|| e.to_string(), str::to_owned),
        },
        Some("fileChange") => item["changes"].as_array().into_iter().flatten().filter_map(|c| c["path"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => item["aggregatedOutput"].as_str().unwrap_or_default().to_owned(),
    }
}

/// A rate limit's window by its length, as Claude Code's are named.
fn window_name(mins: u64) -> String {
    match mins {
        300 => "five_hour".into(),
        10080 => "seven_day".into(),
        m => format!("{m}_minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTS: &str = include_str!("../tests/codex/events.jsonl");

    fn read() -> Vec<AgentEvent> {
        let mut r = Reader::default();
        EVENTS.lines().flat_map(|l| r.events(serde_json::from_str(l).unwrap())).collect()
    }

    #[test]
    fn app_server_s_stream_reads_as_a_member_s_events() {
        let ev = read();
        let has = |f: &dyn Fn(&AgentEvent) -> bool| ev.iter().any(f);
        assert!(has(&|e| matches!(e, AgentEvent::Session(id) if id == "01a24fb6-0e6e-7f60-8f89-d2d3738f7296")));
        assert!(has(&|e| matches!(e, AgentEvent::Init(i) if i.model == "gpt-6.2-astra" && i.version == "0.172.0")));
        assert!(has(&|e| matches!(e, AgentEvent::Delta(d) if d == "I")));
        assert!(has(&|e| matches!(e, AgentEvent::Text(t) if t.starts_with("I’ll read the collab messages"))));
        assert!(has(&|e| matches!(e, AgentEvent::Context(17136, None))));
        // a shell command as written, not in its shell's wrapping
        assert!(has(&|e| matches!(e, AgentEvent::ToolUse { name, input, .. } if name == "Bash" && input["command"] == "echo hi > notes3.txt")));
        assert!(has(&|e| matches!(e, AgentEvent::ToolResult { id, is_error: false, .. } if id == "exec-51087a2f-6e87-40eb-9634-149bb05dcaff")));
        // collab's own tools, as Claude Code names them
        assert!(has(&|e| matches!(e, AgentEvent::ToolUse { name, .. } if name == "mcp__collab__read")));
        assert!(has(&|e| matches!(e, AgentEvent::ToolResult { text, .. } if text == "posted #34")));
        assert!(has(
            &|e| matches!(e, AgentEvent::ToolUse { name, input, .. } if name == "Edit" && input["file_path"].as_str().unwrap().ends_with("/SPIKE.md"))
        ));
        assert!(has(&|e| matches!(e, AgentEvent::Compacted { auto: true, .. })));
    }

    #[test]
    fn a_turn_s_end_carries_the_window_and_an_interrupt_is_no_failure() {
        let ends: Vec<_> = read()
            .into_iter()
            .filter_map(|e| if let AgentEvent::TurnEnd { is_error, window, error, .. } = e { Some((is_error, window, error)) } else { None })
            .collect();
        assert_eq!(ends, [(false, 258_400, String::new()), (false, 258_400, String::new())]);
        let failed = json!({"method": "turn/completed", "params": {"turn": {"status": "failed", "error": {"message": "usage limit reached\nmore"}}}});
        assert!(matches!(&Reader::default().events(failed)[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error == "usage limit reached"));
    }

    #[test]
    fn an_approval_and_a_plan_ask_as_claude_code_s_do() {
        let asks: Vec<_> = read()
            .into_iter()
            .filter_map(|e| if let AgentEvent::Ask { request_id, tool, input, .. } = e { Some((request_id, tool, input)) } else { None })
            .collect();
        let [(id, tool, input), (plan_id, plan_tool, plan)] = &asks[..] else { panic!("two asks: {}", asks.len()) };
        // the JSON-RPC id the answer goes back with
        assert_eq!((id.as_str(), tool.as_str()), ("0", "Bash"));
        assert_eq!(input["command"], "git add SPIKE.md && git commit -m 'spike commit'");
        assert_eq!((plan_id.as_str(), plan_tool.as_str()), ("plan:01a24fc1-816d-7850-8ed7-1577ce509d69", "ExitPlanMode"));
        assert!(plan["plan"].as_str().unwrap().starts_with("## Add `--quiet`"));
    }

    #[test]
    fn the_plan_s_rate_limit_reads_as_a_usage_window() {
        let limits = read().into_iter().find_map(|e| if let AgentEvent::Limits(l) = e { Some(l) } else { None }).unwrap();
        assert_eq!(limits, [Limit { name: "seven_day".into(), used: 0.85, resets: 1796895171, status: "allowed".into() }]);
    }
}
