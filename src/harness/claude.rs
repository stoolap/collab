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

//! A Claude Code member: `claude -p` in stream-json, its messages a JSON
//! line each on its stdin.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::{Answer, Harness, Launch, Started, Turn, hook_command, own_env, read};
use crate::runtime::agents::{AgentEvent, Init, Limit, allowed, with_rule, workdir};
use crate::store::Paid;
use crate::trust::{self, Blocked, Snapshot};

/// Claude Code's switch for the claude.ai connectors (Claude Docs, Gmail...),
/// off in a member unless the person set it: the MCP servers of the project
/// and the user's own config still load.
pub(crate) const NO_CONNECTORS: (&str, &str) = ("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
const USER_SETTINGS: [&str; 2] = ["--setting-sources", "user"];

/// The built-in tools a member starts with: what its work uses. Each tool's
/// definition is in every call's prefix; Claude Code's full set made it 30k
/// tokens, this with skill descriptions cut 18k, skills kept.
/// collab's own tools come from its server, not this.
pub(crate) const TOOLS: &str = "Bash,Read,Edit,Write,EnterPlanMode,ExitPlanMode,ToolSearch,WebSearch,WebFetch,AskUserQuestion,TaskStop,Skill";

/// The person's own list in `COLLAB_TOOLS` (`set`) over [`TOOLS`];
/// `default` is Claude Code's full set, no `--tools` at all.
pub(crate) fn tools(set: Option<&str>) -> Option<&str> {
    match set {
        Some("default") => None,
        Some(t) => Some(t),
        None => Some(TOOLS),
    }
}

/// Claude Code as member `l` runs: its collab server, the group's hook,
/// its system prompt, model and effort; what its prompt cache is keyed on,
/// so a side question (/btw) reads the same cache. `server` is its
/// server's mode: --managed, or --btw, which joins nothing. With it, what
/// a resumed session keeps as it began: its settings, system prompt and
/// tool list, not its model, effort or what is only shown.
pub(crate) fn command(l: &Launch, server: &str) -> io::Result<(Command, String, Option<Blocked>)> {
    let exe = crate::platform::paths::exe()?;
    // its tools in the prompt from the start, not deferred behind tool
    // search: every wake would cost a ToolSearch first
    let mcp = json!({"mcpServers": {"collab": {
        "command": exe,
        "args": ["mcp", "--as", l.name, server, l.paths.root],
        "alwaysLoad": true,
    }}});
    // every call is checked against the group's rules before it runs; a
    // skill's description cut at 500 characters, when to use it, in
    // every call's prefix: a person's own skill is whole, a long bundled
    // one is cut
    let hooks = json!({
        "hooks": {"PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": hook_command(&exe, &l.paths.data, l.name)}]}]},
        "skillListingMaxDescChars": 500,
    });
    // the brief in the system prompt, where nothing cuts it, and not in
    // the server's instructions, which Claude Code cuts at 4096 chars
    // (16 KB came whole)
    let brief = crate::runtime::mcp::BRIEF.replace("{name}", l.name).replace("{idle}", crate::runtime::mcp::IDLE_MANAGED);
    let system = format!("{brief}\n\n{}", l.place);
    let asked = std::env::var("COLLAB_TOOLS").ok();
    let tools = tools(asked.as_deref());
    let mut prompt = format!("{hooks}\n{system}");
    if let Some(t) = tools {
        prompt.push('\n');
        prompt.push_str(t);
    }
    // thinking as summaries, which come empty without it; only shown, the
    // requests stay the same (cache read whole), so not in the prompt
    let mut settings = hooks;
    settings["showThinkingSummaries"] = json!(true);
    let mut cmd = Command::new(crate::platform::paths::claude());
    cmd.arg("--mcp-config").arg(mcp.to_string()).arg("--settings").arg(settings.to_string()).arg("--append-system-prompt").arg(system);
    if let Some(t) = tools {
        cmd.args(["--tools", t]);
    }
    if let Some(m) = l.model {
        cmd.args(["--model", m]);
    }
    if let Some(e) = l.effort {
        cmd.args(["--effort", e]);
    }
    // one that continues an outside session runs in the root, where its
    // session is; its worktree is its own to change, unasked
    let extra = l.origin.map(|_| workdir(l.paths, l.name)).filter(|w| w != &l.paths.root);
    if let Some(extra) = &extra {
        cmd.arg("--add-dir").arg(extra);
    }
    let blocked = match trust::decide(l.paths, trust_sources(&l.paths.root, l.dir, extra.as_deref())) {
        Ok(keys) => {
            for key in keys {
                let _ = write!(prompt, "\nproject settings: {key}");
            }
            None
        }
        Err(reason) => {
            cmd.args(USER_SETTINGS);
            prompt.push_str("\nproject settings: off");
            Some(reason)
        }
    };
    place(&mut cmd, l);
    Ok((cmd, prompt, blocked))
}

/// The same source selection for a member, the startup screen, and doctor.
/// A linked worktree can load its main checkout's local settings. Claude
/// Code does not stop its `.mcp.json` search at the Git root.
pub fn trust_sources(root: &Path, cwd: &Path, extra: Option<&Path>) -> io::Result<Vec<Snapshot>> {
    use crate::platform::paths::canonical;
    const SETTINGS: &[&str] = &[".mcp.json", ".claude/settings.json", ".claude/settings.local.json"];
    let root = canonical(root)?;
    let cwd = canonical(cwd)?;
    let extra = extra.map(canonical).transpose()?;
    let mut local = BTreeSet::from([root.as_path(), cwd.as_path()]);
    local.extend(extra.as_deref());
    let main = trust::checkout(&cwd)?;
    let checkout = main.as_deref().filter(|path| !local.contains(path));
    let above: BTreeSet<_> = std::iter::once(cwd.as_path()).chain(extra.as_deref()).flat_map(|dir| dir.ancestors().skip(1)).collect();
    let mut snapshots = Vec::new();
    for dir in &local {
        snapshots.extend(trust::scan(dir, SETTINGS, false)?);
    }
    if let Some(dir) = checkout {
        snapshots.extend(trust::scan(dir, SETTINGS, !dir.starts_with(&root))?);
    }
    for dir in above {
        if !local.contains(dir) && Some(dir) != checkout {
            snapshots.extend(trust::scan(dir, &[".mcp.json"], !dir.starts_with(&root))?);
        }
    }
    Ok(snapshots)
}

/// Where and with what environment Claude Code runs as member `l`: its
/// own process and the `claude auth status` beside it alike.
fn place(cmd: &mut Command, l: &Launch) {
    cmd.current_dir(l.dir).env("COLLAB_MEMBER", l.name);
    // no claude.ai connectors: they reconnect on most wakes, each time a
    // notice in its context (GitHub #2); the person's own setting wins
    if std::env::var_os(NO_CONNECTORS.0).is_none() {
        cmd.env(NO_CONNECTORS.0, NO_CONNECTORS.1);
    }
    own_env(cmd, l.paths, l.name);
}

/// How long `claude auth status` may take before its answer is unknown;
/// it took 39 ms locally (Claude Code 2.1.340).
const LOGIN_WAIT: Duration = Duration::from_secs(5);

/// How Claude Code pays with an init's "none" key source, from `claude auth
/// status --json`. Claude Code 2.1.340 as recorded: a subscription's login
/// is `authMethod` "claude.ai" and names its `subscriptionType`; a Console
/// (API) OAuth login is "oauth_token" and names none. Only `loggedIn`,
/// `authMethod`, `apiProvider` and `subscriptionType` are read: the output
/// also names the account. Anything else, a pairing not recorded too, is
/// Unknown.
pub(crate) fn login(out: &[u8]) -> Paid {
    let Ok(v) = serde_json::from_slice::<Value>(out) else { return Paid::Unknown };
    if v["loggedIn"] != true || v["apiProvider"] != "firstParty" {
        return Paid::Unknown;
    }
    let plan = matches!(&v["subscriptionType"], Value::String(s) if !s.is_empty());
    match (v["authMethod"].as_str(), &v["subscriptionType"]) {
        (Some("claude.ai" | "oauth_token"), _) if plan => Paid::Plan,
        (Some("oauth_token"), Value::Null) => Paid::Api,
        _ => Paid::Unknown,
    }
}

/// Runs `cmd auth status` beside a member's new process, once for the
/// process: its answer comes on `tx` as AgentEvent::Login with `ended`, the
/// process's flag. The member's stream does not wait for it; it is Unknown
/// until then. After LOGIN_WAIT, or once `ended` is set (the process is
/// stopped or killed), the command is ended and nothing is sent.
fn ask_login(cmd: Command, name: &str, ix: usize, tx: &Sender<(usize, AgentEvent)>, ended: Arc<AtomicBool>) -> io::Result<()> {
    let tx = tx.clone();
    thread::Builder::new().name(format!("login-{name}")).spawn(move || {
        let deadline = std::time::Instant::now() + LOGIN_WAIT;
        let out = crate::cli::doctor::auth_status(cmd, deadline, &ended);
        if ended.load(Ordering::Relaxed) {
            return;
        }
        let paid = out.ok().flatten().map_or(Paid::Unknown, |o| login(o.as_bytes()));
        let _ = tx.send((ix, AgentEvent::Login(paid, ended)));
    })?;
    Ok(())
}

/// The member's process as it starts, and what of it its session keeps.
pub(crate) fn member(l: &Launch) -> io::Result<(Command, String, Option<Blocked>)> {
    // a new session begins with this system prompt and tool list; one
    // it continues began with those kept in the data
    let (mut cmd, prompt, blocked) = command(l, "--managed")?;
    cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .arg("--include-partial-messages")
        // after each turn, what its user would write next: the person's
        // composer offers it
        .arg("--prompt-suggestions")
        .args(["--permission-prompts", "host", "--permission-prompt-tool", "stdio"])
        // collab's own tools need no card; every other rule stays the user's
        .args(["--allowedTools", "mcp__collab"])
        // and what the person allowed always, for any member
        .args(allowed(l.paths));
    if let Some(s) = l.session {
        cmd.args(resume_args(s, l.rewind_at));
    } else if let Some(s) = l.origin {
        cmd.args(["--resume", s, "--fork-session"]);
    }
    if let Some(n) = l.group {
        cmd.arg("--name").arg(format!("{n} · {}", l.name));
    }
    cmd.args(["--permission-mode", l.mode]);
    Ok((cmd, prompt, blocked))
}

/// Starts Claude Code for member `l`, stream-json both ways, its
/// permission requests asked of collab.
pub fn start(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    let (cmd, prompt, blocked) = member(l)?;
    let (child, stdin, stdout) = super::spawn(cmd, l, "claude")?;
    let _ = tx.send((ix, AgentEvent::ProjectSettings(blocked)));
    let proc = Claude::new(child, stdin, l.name);
    let mut status = Command::new(crate::platform::paths::claude());
    if blocked.is_some() {
        // Do not report an auth source from project settings the member is
        // not using. Even without running a helper, `auth status` reads it.
        status.args(USER_SETTINGS);
    }
    place(&mut status, l);
    // without its answer the member's route is Unknown, as before it came
    let _ = ask_login(status, l.name, ix, tx, proc.ended.clone());
    let tx = tx.clone();
    thread::Builder::new().name(format!("read-{}", l.name)).spawn(move || read(stdout, ix, tx, events))?;
    Ok(Started { proc: Box::new(proc), prompt: Some(prompt), resuming: l.session.is_some() })
}

/// A side question's process (/btw) on `l.session`: a fork of it that is
/// not kept, one turn, no tool (dontAsk with nothing allowed).
fn btw(l: &Launch, side: super::SideQuestion) -> io::Result<super::SideRun> {
    let prompt = super::side_prompt(&side);
    let session = side.session;
    // its collab server answers as the member but joins nothing: the
    // member's slot, tasks and reviews stay as they are
    let (mut cmd, _, _) = command(l, "--btw")?;
    cmd.args(["-p", "--output-format", "json", "--resume", session, "--fork-session", "--no-session-persistence", "--max-turns", "1"])
        .args(["--permission-mode", "dontAsk"])
        .arg(prompt);
    Ok(super::SideRun::Command(cmd, side_answer))
}

/// How a process goes on with `session`: whole, or (/rewind) a copy of it
/// that ends at reply `at`, so the session stays as it was.
pub(crate) fn resume_args(session: &str, at: Option<&str>) -> Vec<String> {
    let mut args = vec!["--resume".to_owned(), session.to_owned()];
    if let Some(u) = at {
        args.extend(["--resume-session-at".to_owned(), u.to_owned(), "--fork-session".to_owned()]);
    }
    args
}

pub(super) const FEATURES: super::Features = super::Features {
    prefix: "anthropic/",
    icon: "provider:anthropic",
    models: &["opus", "sonnet", "haiku", "fable"],
    listed: None,
    versions: &[("opus", "claude-opus-5-5"), ("sonnet", "claude-sonnet-5-5"), ("haiku", "claude-haiku-5-5"), ("fable", "claude-fable-5-2")],
    bare_aliases: true,
    diff_by_command: false,
    auto_compact: true,
    plan_price: None,
    plan_mode_tool: false,
    context: true,
    context_total_only: None,
    rewind: true,
    jobs: true,
    suggestions: true,
    side_chat: Some(&super::SideChat { prepare: btw }),
};

pub fn btw_result(out: &[u8]) -> Option<Value> {
    match serde_json::from_slice(out).ok()? {
        Value::Array(events) => events.into_iter().rfind(|e| e["type"] == "result"),
        r => Some(r),
    }
}

pub(crate) fn side_answer(out: &[u8]) -> Option<super::SideAnswer> {
    let mut r = btw_result(out)?;
    Some(match r.get_mut("result").map(Value::take).unwrap_or_default() {
        Value::String(text) if r["is_error"] != true && !text.trim().is_empty() => super::SideAnswer::Text {
            text,
            cost: Some(r["total_cost_usd"].as_f64().unwrap_or_default()),
            cached: r["usage"]["cache_read_input_tokens"].as_u64().unwrap_or_default(),
            limits: Vec::new(),
        },
        _ => super::SideAnswer::Empty(r["subtype"].as_str().unwrap_or("no answer").into()),
    })
}

/// The /compact collab sends, with what its summary keeps: what is lost is
/// read again after it, at a cost.
const COMPACT: &str = "/compact Keep: the tasks you hold or review (ids, titles, state), your branch and what on it is not merged, \
review findings not yet fixed, decisions the group made, and the files and line ranges you were working in. \
Drop tool output already acted on.";

/// A Claude Code member's running process.
pub struct Claude {
    child: Child,
    /// Closed first as it is killed.
    stdin: Option<ChildStdin>,
    /// The member's name: its Move Lines answers are kept as its own.
    name: String,
    /// Set as the process is stopped, killed or dropped: its login check
    /// ends, and an answer of it still queued changes nothing.
    ended: Arc<AtomicBool>,
}

impl Claude {
    pub fn new(child: Child, stdin: ChildStdin, name: &str) -> Claude {
        Claude { child, stdin: Some(stdin), name: name.to_owned(), ended: Arc::default() }
    }

    fn write(&mut self, msg: &Value) -> io::Result<()> {
        let Some(stdin) = &mut self.stdin else { return Err(io::Error::other("not running")) };
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()
    }
}

/// A process replaced without kill (it ended by itself) ends its check too.
impl Drop for Claude {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Relaxed);
    }
}

/// A user message: the group's, the person's, or a command of Claude
/// Code's alone in it (/compact, /context).
pub(crate) fn user(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": text}})
}

/// Claude Code's request to switch a running process to `model`; none:
/// its own default.
pub(crate) fn set_model(model: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "model", "request": {"subtype": "set_model", "model": model.unwrap_or("default")}})
}

/// Claude Code's request to set a running process's effort; none: its own
/// default.
pub(crate) fn set_effort(effort: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "effort", "request": {"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}})
}

/// Claude Code's request to stop the background task `id`.
pub(crate) fn stop_task(id: &str) -> Value {
    json!({"type": "control_request", "request_id": "stop_task", "request": {"subtype": "stop_task", "task_id": id}})
}

fn interrupt() -> Value {
    json!({"type": "control_request", "request_id": "stop", "request": {"subtype": "interrupt"}})
}

fn set_mode(mode: &str) -> Value {
    json!({"type": "control_request", "request_id": "mode", "request": {"subtype": "set_permission_mode", "mode": mode}})
}

/// The answer to a permission request: `always` also applies Claude Code's
/// suggested rules for the rest of the session.
fn answer(request_id: &str, answer: &Answer) -> Value {
    let response = match answer {
        Answer::Allow { input, suggestions, always } => {
            let mut r = json!({"behavior": "allow", "updatedInput": input});
            if *always && suggestions.as_array().is_some_and(|s| !s.is_empty()) {
                r["updatedPermissions"] = (*suggestions).clone();
            }
            r
        }
        Answer::Deny(message) => json!({"behavior": "deny", "message": message}),
    };
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id, "response": response}})
}

/// A line of Claude Code's stream-json, read.
pub(crate) fn events(m: Value) -> Vec<AgentEvent> {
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
            for b in m["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") if !s(&b["text"]).trim().is_empty() && !api_error(&s(&b["text"])) => out.push(AgentEvent::Text(s(&b["text"]))),
                    // the whole block, not its deltas: a line per thought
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
        Some("stream_event") if m["event"]["delta"]["type"] == "text_delta" => out.push(AgentEvent::Delta(s(&m["event"]["delta"]["text"]))),
        Some("user") => {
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
            // its answer is kept for this one call, which the server checks
            if r["tool_name"] == "mcp__collab__move_lines"
                && let Some(call) = r["tool_use_id"].as_str()
            {
                let mode = r["decision_reason"].as_str().and_then(|w| w.strip_prefix(crate::rules::MOVE_ASK));
                crate::runtime::move_lines::asked(&s(&m["request_id"]), call, mode);
            }
            out.push(AgentEvent::Ask {
                request_id: s(&m["request_id"]),
                tool: s(&r["tool_name"]),
                input: r["input"].clone(),
                suggestions: with_rule(r["permission_suggestions"].clone(), &s(&r["tool_name"]), &r["input"]),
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
            // this turn's requests and tokens: `usage` is the turn's own, as
            // recorded results show, where `modelUsage` adds up the session's
            // and the side calls'; `num_turns` counts its requests to the
            // model, near enough
            let u = &m["usage"];
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            let (cached, wrote) = (n("cache_read_input_tokens"), n("cache_creation_input_tokens"));
            let used = [m["num_turns"].as_u64().unwrap_or(0), n("input_tokens") + cached + wrote, cached, n("output_tokens")];
            if used != [0; 4] {
                out.push(AgentEvent::Used(used));
            }
            out.push(AgentEvent::TurnEnd {
                is_error: m["is_error"] == true,
                cost: m["total_cost_usd"].as_f64().unwrap_or(0.0),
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

impl Harness for Claude {
    /// Its model and effort are its process's, set apart from turns.
    fn send(&mut self, text: &str, _: &Turn) -> io::Result<()> {
        self.write(&user(text))
    }

    /// Claude Code's command, alone in its message: the brief waits.
    fn compact(&mut self) -> io::Result<()> {
        self.write(&user(COMPACT))
    }

    /// /stop ends its login check too: its route stays Unknown.
    fn interrupt(&mut self) -> io::Result<()> {
        self.ended.store(true, Ordering::Relaxed);
        crate::runtime::move_lines::revoke(&self.name);
        self.write(&interrupt())
    }

    fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        self.write(&set_model(model))
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.write(&set_effort(effort))
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        crate::runtime::move_lines::revoke(&self.name);
        self.write(&set_mode(mode))
    }

    fn answer(&mut self, request_id: &str, a: Answer) -> io::Result<()> {
        let input = match &a {
            Answer::Allow { input, .. } => Some(*input),
            Answer::Deny(_) => None,
        };
        // kept before the answer goes: Claude Code calls as soon as it reads it
        let allowed = crate::runtime::move_lines::answered(&self.name, request_id, input);
        let wrote = self.write(&answer(request_id, &a));
        if wrote.is_err()
            && let Some(call) = allowed
        {
            crate::runtime::move_lines::withdraw(&self.name, &call);
        }
        wrote
    }

    fn stop_job(&mut self, id: &str) -> io::Result<()> {
        self.write(&stop_task(id))
    }

    /// A local command: no model call, its table is the reply.
    fn ask_context(&mut self) -> io::Result<()> {
        self.write(&user("/context"))
    }

    fn kill(&mut self) {
        self.ended.store(true, Ordering::Relaxed);
        crate::runtime::move_lines::revoke(&self.name);
        self.stdin = None;
        crate::platform::proc::kill_tree(&mut self.child);
    }

    fn wait(&mut self) -> bool {
        self.child.wait().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What collab wrote to Claude Code before the harness split, byte for
    /// byte: a changed message would be a changed prompt.
    #[test]
    fn claude_code_is_sent_what_it_was_before_the_split() {
        let line = |v: Value| v.to_string();
        assert_eq!(line(user("hi")), r#"{"type":"user","message":{"role":"user","content":"hi"}}"#);
        assert!(line(user(COMPACT)).starts_with(r#"{"type":"user","message":{"role":"user","content":"/compact Keep: the tasks you hold"#));
        assert_eq!(line(interrupt()), r#"{"type":"control_request","request_id":"stop","request":{"subtype":"interrupt"}}"#);
        assert_eq!(line(set_mode("auto")), r#"{"type":"control_request","request_id":"mode","request":{"subtype":"set_permission_mode","mode":"auto"}}"#);
        let (input, rules) = (json!({"command": "ls"}), json!([{"type": "addRules"}]));
        let allow = |always| Answer::Allow { input: &input, suggestions: &rules, always };
        assert_eq!(
            line(answer("r1", &allow(false))),
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"allow","updatedInput":{"command":"ls"}}}}"#
        );
        // always: the suggested rules too, when there are any
        assert_eq!(answer("r1", &allow(true))["response"]["response"]["updatedPermissions"], rules);
        let none = json!([]);
        let bare = Answer::Allow { input: &input, suggestions: &none, always: true };
        assert!(answer("r1", &bare)["response"]["response"].get("updatedPermissions").is_none());
        assert_eq!(
            line(answer("r1", &Answer::Deny("The user denied this in collab."))),
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"deny","message":"The user denied this in collab."}}}"#
        );
    }

    /// A fake `claude`: `auth status` answers `json` after `wait` seconds.
    #[cfg(unix)]
    fn status(wait: &str, json: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &format!("sleep {wait}; printf '%s' '{json}'"), "sh"]);
        cmd
    }

    #[cfg(unix)]
    const PLAN: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","subscriptionType":"max"}"#;
    #[cfg(unix)]
    const API: &str = r#"{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}"#;

    /// A restarted member: the old process's slow Plan answer, its process
    /// killed while it runs, sends nothing; the new process's Api comes.
    /// A process stopped before its check starts runs no command and sends
    /// nothing either. The fake command is sh, sleep and touch: Unix only.
    #[cfg(unix)]
    #[test]
    fn a_login_check_ends_with_its_process() {
        let (tx, rx) = std::sync::mpsc::channel();
        let dir = tempfile::tempdir().unwrap();
        let old = Arc::new(AtomicBool::new(false));
        // it touches `ran` past its wait: the stop ends it before that
        let ran = dir.path().join("ran");
        ask_login(status(&format!("1 && touch {}", ran.display()), PLAN), "ann", 0, &tx, old.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        old.store(true, Ordering::Relaxed);
        let new = Arc::new(AtomicBool::new(false));
        ask_login(status("0.3", API), "ann", 0, &tx, new).unwrap();
        // it would touch `begun` at once: stopped first, it never starts
        let begun = dir.path().join("begun");
        let stopped = Arc::new(AtomicBool::new(true));
        ask_login(status(&format!("0; touch {}", begun.display()), PLAN), "bob", 1, &tx, stopped).unwrap();
        let started = std::time::Instant::now();
        let mut got = Vec::new();
        while let Ok((ix, e)) = rx.recv_timeout(Duration::from_millis(2500).saturating_sub(started.elapsed())) {
            let AgentEvent::Login(paid, ended) = e else { panic!("not a login") };
            got.push((ix, paid, ended.load(Ordering::Relaxed)));
        }
        assert_eq!(got, [(0, Paid::Api, false)]);
        assert!(!ran.exists(), "the old check ran on after its process ended");
        assert!(!begun.exists(), "a check stopped before it started ran its command");
    }
}
