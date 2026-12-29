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

//! Claude Code's stream-json, read line by line into a member's events,
//! its permission requests included.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::{SKILL_INVENTORY, search, session_env, tasks};
use crate::harness::{McpAsk, native};
use crate::runtime::forward;
use crate::runtime::hub::Hub;
use crate::runtime::member::{AgentEvent, CONTEXT_HEADING, Init, Limit, PartialCall, Preview, RequestState, TurnRetry, permissions::with_rule};
use crate::runtime::move_lines;

/// The events of member `name`'s process, its lines one by one. A Bash
/// call whose shell did not start for its command line's size: the person
/// hears it once a process, with `env`, its session's env files.
#[cfg(test)]
pub(crate) fn process_events(name: String, mcp: Option<std::path::PathBuf>, env: Option<std::path::PathBuf>) -> impl FnMut(Value) -> Vec<AgentEvent> {
    events_for(Arc::default(), Arc::default(), name, mcp, env, false)
}

#[cfg(test)]
pub(crate) fn process_search_events(name: String) -> impl FnMut(Value) -> Vec<AgentEvent> {
    events_for(Arc::default(), Arc::default(), name, None, None, true)
}

pub(super) fn events_for(
    moves: Arc<move_lines::State>,
    forward: Arc<forward::State>,
    name: String,
    mcp: Option<std::path::PathBuf>,
    env: Option<std::path::PathBuf>,
    search_enabled: bool,
) -> impl FnMut(Value) -> Vec<AgentEvent> {
    let mut told = false;
    // the Bash calls with no result yet
    let mut bash: Vec<String> = Vec::new();
    let mut held = None;
    let mut partials = Partials::default();
    let mut descriptions = BTreeMap::new();
    // One assistant line per content block. Take the parsed IDs without
    // copying them. Keep the set's capacity between turns.
    let mut requests = HashSet::new();
    let mut tasks = tasks::Tasks::default();
    let mut search = search_enabled.then(search::Usage::default);
    move |m| {
        with_summary(&mut held, m, |mut m| {
            // a lookup costs: the line's type is read once for both
            let kind = m["type"].as_str();
            let first = match kind {
                Some("stream_event") => partials.read(&m),
                Some("control_request") => ask_call(&m),
                Some("control_response") if m["response"]["request_id"] == SKILL_INVENTORY => {
                    descriptions = m["response"]["response"]["commands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|cmd| {
                            let name = cmd["name"].as_str()?;
                            let description = cmd["menuDescription"].as_str().or_else(|| cmd["description"].as_str()).unwrap_or_default();
                            Some((name.to_owned(), description.to_owned()))
                        })
                        .collect();
                    return Vec::new();
                }
                // initialize lists application commands as well. Only init identifies skills.
                Some("system") if m["subtype"] == "init" && m["parent_tool_use_id"].is_null() => m["skills"].as_array().map(|names| {
                    AgentEvent::Skills(
                        names
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|name| native::skills::valid_name(name))
                            .map(|name| (name.to_owned(), descriptions.get(name).cloned().unwrap_or_default()))
                            .collect(),
                    )
                }),
                _ => None,
            };
            let mut out = match kind {
                Some("result") if m["parent_tool_use_id"].is_null() => {
                    let measurement = if let Some(search) = &mut search {
                        if search.repeated(&m) {
                            return Vec::new();
                        }
                        Some((search.window(&m), search.take(&m)))
                    } else {
                        None
                    };
                    let count = requests.len() as u64;
                    requests.clear();
                    let mut out = events_with_requests(m, count);
                    if let Some((window, used)) = measurement
                        && let Some(AgentEvent::TurnEnd { window: w, .. }) = out.last_mut()
                    {
                        *w = window;
                        if let Some(used) = used {
                            out.insert(out.len() - 1, AgentEvent::SubAgentUsed(used));
                        }
                    }
                    out
                }
                Some("system") => {
                    let lost = tasks.read(&mut m);
                    if let Some(search) = &mut search {
                        search.system(&m);
                        search.lost |= !lost.is_empty();
                    }
                    let mut out = member_events(&moves, &forward, &name, mcp.as_deref(), m);
                    out.extend(lost);
                    out
                }
                _ => {
                    if kind == Some("assistant")
                        && m["parent_tool_use_id"].is_null()
                        && m["isReplay"] != true
                        && m["message"]["model"] != "<synthetic>"
                        && let Some(id) = m.get_mut("message").and_then(|message| message.get_mut("id"))
                    {
                        if let Value::String(id) = id
                            && !id.is_empty()
                        {
                            requests.insert(std::mem::take(id));
                        }
                        if let Some(search) = &mut search {
                            search.main_model(&m);
                        }
                    }
                    member_events(&moves, &forward, &name, mcp.as_deref(), m)
                }
            };
            // a piece's one event takes one event's room
            match first {
                Some(e) if out.is_empty() => out = vec![e],
                Some(e) => out.insert(0, e),
                None => {}
            }
            if told {
                return out;
            }
            let mut refused = false;
            for e in &out {
                match e {
                    AgentEvent::ToolUse { id, name, .. } if name == "Bash" => bash.push(id.clone()),
                    AgentEvent::ToolResult { id, is_error, text } => {
                        if let Some(i) = bash.iter().position(|b| b == id) {
                            bash.swap_remove(i);
                            refused |= session_env::too_long(*is_error, text);
                        }
                    }
                    // Background tasks have their own task IDs. These IDs only
                    // match command start failures reported during the turn.
                    AgentEvent::TurnEnd { .. } => bash.clear(),
                    _ => {}
                }
            }
            if refused {
                told = true;
                out.push(AgentEvent::Notice(session_env::not_started(&name, env.as_deref())));
            }
            out
        })
    }
}

/// The tool calls the model writes in the message streamed now, by their
/// block's index. Each one's card shows what is whole of its input.
#[derive(Default)]
struct Partials(Vec<(u64, String, String, PartialCall)>);

impl Partials {
    /// The preview stream line `m` gives, if any. A subagent's calls show
    /// in its sheet once whole, not here. Each piece of a call comes as a
    /// line: only the fields it needs are looked up.
    fn read(&mut self, m: &Value) -> Option<AgentEvent> {
        let event = &m["event"];
        let mine = || m["parent_tool_use_id"].is_null();
        match event["type"].as_str()? {
            "message_start" if mine() => {
                self.0.clear();
                None
            }
            "content_block_start" if event["content_block"]["type"] == "tool_use" && mine() => {
                let (block, index) = (&event["content_block"], event["index"].as_u64()?);
                let (id, tool) = (block["id"].as_str().filter(|id| !id.is_empty())?, block["name"].as_str()?);
                self.0.retain(|(i, ..)| *i != index);
                let mut call = PartialCall::new(tool);
                let event = call.preview(id, tool.into(), true);
                self.0.push((index, id.to_owned(), tool.to_owned(), call));
                Some(event)
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                if delta["type"] != "input_json_delta" || self.0.is_empty() || !mine() {
                    return None;
                }
                let index = event["index"].as_u64();
                let (_, id, tool, call) = self.0.iter_mut().find(|(i, ..)| Some(*i) == index)?;
                if !call.feed(delta["partial_json"].as_str().unwrap_or_default()) {
                    return Some(AgentEvent::RequestState(RequestState::Progress));
                }
                Some(call.preview(id, tool.clone(), false))
            }
            "content_block_stop" if !self.0.is_empty() && mine() => {
                let index = event["index"].as_u64();
                self.0.retain(|(i, ..)| Some(*i) != index);
                None
            }
            _ => None,
        }
    }
}

/// The call a permission request `m`, a control request, is for, where
/// Claude Code names it.
fn ask_call(m: &Value) -> Option<AgentEvent> {
    let r = &m["request"];
    if r["subtype"] != "can_use_tool" {
        return None;
    }
    let call = r["tool_use_id"].as_str()?.to_owned();
    Some(AgentEvent::AskCall { request_id: m["request_id"].as_str()?.to_owned(), call })
}

/// Claude Code's synthetic message after a compaction: this preamble, then
/// `Summary:`, the summary, and last a pointer to the whole transcript.
pub(super) const SUMMARY_PREAMBLE: &str = "This session is being continued from a previous conversation";
pub(super) const SUMMARY_END: &str = "\n\nIf you need specific details from before compaction";

/// Line `m` through `parse`. A compaction's end waits for the next line,
/// which may be its summary: it goes out first, with the summary or none.
/// Nothing else waits. `Value::Null`: the output ended.
fn with_summary(held: &mut Option<(AgentEvent, Value)>, m: Value, parse: impl FnOnce(Value) -> Vec<AgentEvent>) -> Vec<AgentEvent> {
    let released = held.take().map(|(mut e, session)| {
        if let AgentEvent::Compacted { summary, .. } = &mut e {
            *summary = compact_summary(&m, &session);
        }
        e
    });
    if m.is_null() {
        return released.into_iter().collect();
    }
    let session = (m["type"] == "system" && m["subtype"] == "compact_boundary").then(|| m["session_id"].clone());
    let mut out = parse(m);
    if let Some(session) = session
        && let Some(i) = out.iter().position(|e| matches!(e, AgentEvent::Compacted { .. }))
    {
        *held = Some((out.remove(i), session));
    }
    if let Some(e) = released {
        out.insert(0, e);
    }
    out
}

/// The summary on line `m`, if it is the synthetic message of the main
/// conversation of `session` that follows its compaction.
fn compact_summary(m: &Value, session: &Value) -> Option<String> {
    let main = m["parent_tool_use_id"].is_null() && session.is_string() && m["session_id"] == *session;
    if m["type"] != "user" || m["isSynthetic"] != true || m["isReplay"] == true || !main {
        return None;
    }
    let (_, rest) = m["message"]["content"].as_str()?.strip_prefix(SUMMARY_PREAMBLE)?.split_once("\nSummary:\n")?;
    // the summary may quote the pointer an earlier compaction left
    let summary = rest.rfind(SUMMARY_END).map_or(rest, |i| &rest[..i]).trim();
    Some(summary.to_owned()).filter(|s| !s.is_empty())
}

/// Why a turn did not run in fast mode, as its record `m` says; none: it
/// did. `fast_mode_disabled_reason` comes with some of them.
fn not_fast(m: &Value) -> Option<String> {
    let state = m["fast_mode_state"].as_str().unwrap_or("not reported");
    (state != "on").then(|| m["fast_mode_disabled_reason"].as_str().unwrap_or(state).to_owned())
}

/// A line of member `name`'s stream-json, read: a permission request for
/// a person's MCP tool that collab's server lists is pinned for its card
/// (runtime::forward), with the MCP servers' settings in `mcp`; one
/// that cannot be pinned, or has no call id, is refused. A Move Lines
/// request's answer is kept for that one call, which the server checks;
/// a request withdrawn allows nothing.
pub(crate) fn member_events(moves: &move_lines::State, forward: &forward::State, name: &str, mcp: Option<&std::path::Path>, m: Value) -> Vec<AgentEvent> {
    let request_id = m["request_id"].as_str().unwrap_or_default().to_owned();
    if m["type"] == "control_cancel_request" {
        crate::runtime::grant::unask(moves, forward, name, &request_id);
    }
    let r = &m["request"];
    let (Some("control_request"), Some("can_use_tool"), Some(tool)) = (m["type"].as_str(), r["subtype"].as_str(), r["tool_name"].as_str()) else {
        return events(m);
    };
    if tool == "AskUserQuestion" {
        return vec![AgentEvent::Refused { request_id, why: crate::mcp::ASK_FALLBACK.into() }];
    }
    let Some(call) = r["tool_use_id"].as_str() else {
        if crate::mcp::is_forwarded(tool) {
            return vec![AgentEvent::Refused { request_id, why: format!("{tool} refused: collab could not pin this call.") }];
        }
        return events(m);
    };
    // as `events` reads it: a rule's ask of the person is not Move Lines'
    let rule = r["decision_reason_type"] == "hook" && r["decision_reason"].as_str().is_some_and(|w| w.starts_with(crate::rules::RULE_ASK));
    if tool == "mcp__collab__move_lines" && !rule {
        let mode = r["decision_reason"].as_str().and_then(|w| w.strip_prefix(crate::rules::MOVE_ASK));
        moves.asked(name, &request_id, call, mode);
    }
    // Claude Code 2.1.346's plan mode asks of collab's own tools, its
    // --allowedTools aside: the screen may answer it with no card
    if r["decision_reason_type"] == "mode" && tool.starts_with("mcp__collab__") && tool != "mcp__collab__move_lines" && !crate::mcp::is_forwarded(tool) {
        return events(m).into_iter().map(|e| if matches!(e, AgentEvent::Ask { .. }) { AgentEvent::ModeAsk(Box::new(e)) } else { e }).collect();
    }
    if !crate::mcp::is_forwarded(tool) {
        return events(m);
    }
    let (tool, input) = (tool.to_owned(), r["input"].clone());
    vec![match forward::asked(forward, name, mcp, &request_id, call, &tool, &input) {
        Ok((server, target, name)) => AgentEvent::McpAsk { request_id, tool, input, server, target, name, warning: false },
        Err(why) => AgentEvent::Refused { request_id, why: format!("{tool} refused: {why}.") },
    }]
}

/// What collab does with member `name`'s pinned ask `request_id` of a
/// person's MCP tool `tool` with `input`, before a card: refused while
/// `blocked`; a card that shows the warning of an unknown result; or
/// once under its saved approval. The store read ends before the saved
/// approval takes the grants lock.
pub(crate) fn mcp_ask(hub: &Hub, name: &str, request_id: &str, tool: &str, input: &Value, blocked: impl FnOnce() -> bool) -> McpAsk {
    if blocked() {
        return McpAsk::Refuse("A personal MCP tool cannot run here.".into());
    }
    let session = crate::store::mcp_calls(name);
    match hub.read(|s| s.mcp_warning(&session, tool)) {
        Ok(Some(call)) => McpAsk::Card(Some(call)),
        Ok(None) if forward::use_saved(&hub.personal_mcp, name, request_id, input) => McpAsk::Saved,
        Ok(None) => McpAsk::Card(None),
        Err(e) => McpAsk::Refuse(format!("Collab cannot read its calls: {e}")),
    }
}

/// Whether result `m` ends no turn: a resumed Claude Code says so of a
/// background command its last process left, before it reads the message
/// collab started it with. That message's turn has its own result.
pub(super) fn nothing_ran(m: &Value) -> bool {
    m["origin"]["kind"] == "task-notification" && m["num_turns"] == 0 && m["is_error"] != true
}

/// A line of Claude Code's stream-json, read.
pub(crate) fn events(m: Value) -> Vec<AgentEvent> {
    events_with_requests(m, 0)
}

fn events_with_requests(m: Value, requests: u64) -> Vec<AgentEvent> {
    let mut out = Vec::new();
    // a subagent's own steps: its calls, their results and its words, under
    // the Agent call that runs it; its context and partial text are not
    // the member's
    if let Some(parent) = m.get("parent_tool_use_id").and_then(Value::as_str).map(str::to_owned) {
        let mut m = m;
        m["parent_tool_use_id"] = Value::Null;
        return events(m)
            .into_iter()
            .filter(|e| matches!(e, AgentEvent::ToolUse { .. } | AgentEvent::ToolResult { .. } | AgentEvent::Text(_)))
            .map(|e| AgentEvent::Step { parent: parent.clone(), event: Box::new(e) })
            .collect();
    }
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    match m["type"].as_str() {
        Some("assistant") => {
            let u = &m["message"]["usage"];
            let tokens: u64 = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| u[k].as_u64()).sum();
            if tokens > 0 {
                let wrote = |k: &str| u["cache_creation"][k].as_u64().is_some_and(|n| n > 0);
                let ttl = if wrote("ephemeral_1h_input_tokens") {
                    Some(Duration::from_secs(3600))
                } else if wrote("ephemeral_5m_input_tokens") {
                    Some(Duration::from_secs(300))
                } else {
                    None
                };
                out.push(AgentEvent::Context(tokens, ttl));
            }
            // Claude Code's own "API Error: …" line, which the failed turn's
            // card says again, read
            let api_error = |t: &str| m["message"]["model"] == "<synthetic>" && t.starts_with("API Error");
            // what a command of Claude Code's own printed, not the model's
            // words; the heading tells /context's in a version without the field
            let command = |t: &str| m["message"]["model"] == "<synthetic>" && (m["local_command_source"].is_string() || t.starts_with(CONTEXT_HEADING));
            for b in m["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") if !s(&b["text"]).trim().is_empty() && !api_error(&s(&b["text"])) => {
                        let text = s(&b["text"]);
                        out.push(if command(&text) { AgentEvent::CommandReply(text) } else { AgentEvent::Text(text) });
                    }
                    Some("thinking") if !s(&b["thinking"]).trim().is_empty() => out.push(AgentEvent::Thinking(s(&b["thinking"]))),
                    Some("tool_use") => out.push(AgentEvent::ToolUse { id: s(&b["id"]), name: s(&b["name"]), input: b["input"].clone() }),
                    _ => {}
                }
            }
            // a point to fork at; never a call, whose result would be missing
            let calls = m["message"]["content"].as_array().into_iter().flatten().any(|b| b["type"] == "tool_use");
            if let Some(u) = m["uuid"].as_str().filter(|_| !calls) {
                out.push(AgentEvent::Reply(u.to_owned()));
            }
        }
        Some("stream_event") => {
            let event = &m["event"];
            let delta = &event["delta"];
            match delta["type"].as_str() {
                Some("text_delta") => out.push(AgentEvent::Delta(s(&delta["text"]))),
                Some("thinking_delta") => out.push(AgentEvent::Preview(Preview::ThoughtDelta(s(&delta["thinking"])))),
                _ if event["type"] == "message_start" => out.push(AgentEvent::Preview(Preview::Reset)),
                _ => {}
            }
        }
        Some("user") if m["isReplay"] != true => {
            for b in m["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] == "tool_result" {
                    out.push(AgentEvent::ToolResult { id: s(&b["tool_use_id"]), is_error: b["is_error"] == true, text: result_text(&b["content"]) });
                }
            }
        }
        Some("control_response") if m["response"]["request_id"] == "model" => {
            if let Some(model) = m["response"]["response"]["model"].as_str() {
                out.push(AgentEvent::Model(model.to_owned()));
            }
        }
        Some("control_response") if m["response"]["request_id"] == "stop_task" && m["response"]["subtype"] == "error" => {
            out.push(AgentEvent::StopRefused(s(&m["response"]["error"])))
        }
        // the hook asks the person of an edit of a file of theirs
        // (rules::RULE_ASK): Claude Code 2.1.340 sends its reason on
        Some("control_request")
            if m["request"]["subtype"] == "can_use_tool"
                && m["request"]["decision_reason_type"] == "hook"
                && m["request"]["decision_reason"].as_str().is_some_and(|r| r.starts_with(crate::rules::RULE_ASK)) =>
        {
            let r = &m["request"];
            out.push(AgentEvent::RuleAsk {
                request_id: s(&m["request_id"]),
                tool: s(&r["tool_name"]),
                input: r["input"].clone(),
                rule: r["decision_reason"].as_str().unwrap_or_default().trim_start_matches(crate::rules::RULE_ASK).to_owned(),
            });
        }
        Some("control_request") if m["request"]["subtype"] == "can_use_tool" => {
            let r = &m["request"];
            out.push(AgentEvent::Ask {
                request_id: s(&m["request_id"]),
                tool: s(&r["tool_name"]),
                input: r["input"].clone(),
                suggestions: with_rule(r["permission_suggestions"].clone(), &s(&r["tool_name"]), &r["input"]),
                why: match (r["decision_reason_type"].as_str(), r["decision_reason"].as_str()) {
                    (Some(t), Some(w)) => format!("{t}: {w}"),
                    (t, w) => t.or(w).unwrap_or_default().to_owned(),
                },
            });
        }
        Some("system") if m["subtype"] == "init" && m["session_id"].is_string() => {
            out.push(AgentEvent::Session(s(&m["session_id"])));
            out.push(AgentEvent::Init(Init {
                model: s(&m["model"]),
                version: s(&m["claude_code_version"]),
                mode: s(&m["permissionMode"]),
                servers: m["mcp_servers"].as_array().into_iter().flatten().map(|v| (s(&v["name"]), s(&v["status"]))).collect(),
                key_source: s(&m["apiKeySource"]),
                not_fast: not_fast(&m),
            }));
        }
        Some("rate_limit_event") => {
            let windows = m["rate_limit_info"]["unifiedWindows"].as_object().into_iter().flatten();
            out.push(AgentEvent::Limits(
                windows
                    .map(|(name, w)| Limit {
                        name: name.clone(),
                        used: w["utilization"].as_f64().unwrap_or(0.0),
                        resets: w["resetsAt"].as_i64().unwrap_or(0),
                        status: s(&w["status"]),
                    })
                    .collect(),
            ));
        }
        Some("system") if m["subtype"] == "compact_boundary" => out.push(AgentEvent::Compacted {
            auto: m["compact_metadata"]["trigger"] != "manual",
            before: m["compact_metadata"]["pre_tokens"].as_u64().unwrap_or(0),
            after: m["compact_metadata"]["post_tokens"].as_u64().unwrap_or(0),
            summary: None,
        }),
        Some("system") if m["subtype"] == "background_tasks_changed" => out.push(AgentEvent::Jobs(
            m["tasks"].as_array().into_iter().flatten().filter(|t| t["task_type"] == "local_bash").map(|t| (s(&t["task_id"]), s(&t["description"]))).collect(),
        )),
        Some("system") if m["subtype"] == "task_progress" && m["tool_use_id"].is_string() => out.push(AgentEvent::SubAgent {
            id: s(&m["tool_use_id"]),
            doing: s(&m["description"]),
            last: s(&m["last_tool_name"]),
            calls: m["usage"]["tool_uses"].as_u64().unwrap_or(0),
        }),
        Some("system") if m["subtype"] == "task_notification" && m["tool_use_id"].is_string() => {
            out.push(AgentEvent::SubAgentDone { id: s(&m["tool_use_id"]), is_error: m["status"] != "completed", report: s(&m["summary"]) })
        }
        Some("control_cancel_request") => out.push(AgentEvent::AskWithdrawn { request_id: s(&m["request_id"]) }),
        Some("prompt_suggestion") if m["suggestion"].is_string() => out.push(AgentEvent::Suggestion(s(&m["suggestion"]))),
        Some("result") => {
            // `usage` covers this turn's main responses. `modelUsage` and cost
            // also include subagents. `num_turns` is not a response count.
            let u = &m["usage"];
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            let (cached, wrote) = (n("cache_read_input_tokens"), n("cache_creation_input_tokens"));
            let used = [if u.is_object() { requests } else { 0 }, n("input_tokens") + cached + wrote, cached, n("output_tokens")];
            if used != [0; 4] {
                out.push(AgentEvent::Used(used));
            }
            if let Some(status) = m["api_error_status"].as_u64().and_then(|s| u16::try_from(s).ok()).filter(|_| m["is_error"] == true) {
                out.push(AgentEvent::FailStatus(status));
            }
            // the speed can change within the turn; one that says no state
            // said it in its init
            if m["fast_mode_state"].is_string()
                && let Some(why) = not_fast(&m)
            {
                out.push(AgentEvent::NotFast(why));
            }
            out.push(AgentEvent::TurnEnd {
                is_error: m["is_error"] == true,
                cost: m["total_cost_usd"].as_f64(),
                retry: TurnRetry::ProviderText,
                window: m["modelUsage"].as_object().into_iter().flatten().filter_map(|(_, u)| u["contextWindow"].as_u64()).max().unwrap_or(0),
                error: match m["is_error"] == true {
                    true => api_error(s(&m["result"]).lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim()),
                    false => String::new(),
                },
            });
        }
        _ => {}
    }
    out
}

/// "API Error: 529 {json}", as Claude Code ends a failed turn, read as
/// "API Error: 529 Overloaded": the body's message in place of its JSON.
fn api_error(line: &str) -> String {
    if let Some((head, body)) = line.split_once(" {")
        && let Ok(v) = serde_json::from_str::<Value>(&format!("{{{body}"))
        && let Some(message) = v["error"]["message"].as_str()
    {
        return format!("{head} {message}");
    }
    line.to_owned()
}

fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}
