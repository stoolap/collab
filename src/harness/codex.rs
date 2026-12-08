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

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[cfg(not(windows))]
pub(crate) use super::hook_command;
use super::{Answer, Harness, Launch, Started, Turn, own_env, read};
use crate::agents::{AgentEvent, Init, Limit};

pub(super) const FEATURES: super::Features = super::Features {
    prefix: "openai/",
    icon: "provider:openai",
    models: &["openai/gpt-6.2-astra", "openai/gpt-6.2-sol", "openai/gpt-6-luna"],
    listed: None,
    versions: &[],
    bare_aliases: false,
    diff_by_command: true,
    plan_price: Some("on Codex's plan"),
    plan_mode_tool: true,
    context: false,
    rewind: true,
    jobs: false,
    suggestions: false,
    side_chat: Some(&super::SideChat { prepare: btw }),
};

/// The id an Ask carries for a plan from plan mode: no request of
/// app-server's waits on it, so its answer is not sent (task 764).
pub const PLAN_ASK: &str = "plan:";

/// An approval of a patch, by its request id: "always" is not passed on
/// for one, as it may grant writes under a whole root for the session.
const FILE_ASK: &str = "file:";

/// codex app-server as member `l` runs it (task 764): collab's MCP
/// server with its tools unasked, and the group's hook, which the
/// thread trusts (`Rpc`). It has full access, as a Claude Code member
/// has: a sandbox kept the worktree's git dir read-only, so a commit
/// asked each time (task 755); the hook is the guard.
pub(crate) fn command(l: &Launch) -> io::Result<Command> {
    Ok(server(l, false)?.0)
}

/// PowerShell needs the call operator before a quoted executable path.
#[cfg(windows)]
pub(crate) fn hook_command(exe: &std::path::Path, data: &std::path::Path, name: &str) -> String {
    let quote = |word: &str| {
        let mut quoted = String::from("'");
        for ch in word.chars() {
            if matches!(ch, '\'' | '‘' | '’' | '‚' | '‛') {
                quoted.push('\'');
            }
            quoted.push(ch);
        }
        quoted.push('\'');
        quoted
    };
    format!("& {} hook {} {}", quote(&exe.to_string_lossy()), quote(&data.to_string_lossy()), quote(name))
}

fn server(l: &Launch, side: bool) -> io::Result<(Command, String)> {
    let exe = crate::paths::exe()?;
    // TOML's basic strings read JSON's
    let s = |v: &str| Value::from(v).to_string();
    let root = l.paths.root.to_string_lossy();
    let args = ["mcp", "--as", l.name].into_iter().chain(side.then_some("--btw")).chain(["--codex", &root]).map(s).collect::<Vec<_>>().join(",");
    let mut hook_cmd = hook_command(&exe, &l.paths.data, l.name);
    if side {
        hook_cmd.push_str(" --btw");
    }
    let hook = s(&hook_cmd);
    let mut cmd = Command::new("codex");
    cmd.args(["app-server", "--listen", "stdio://"]);
    for c in [
        format!("mcp_servers.collab.command={}", s(&exe.to_string_lossy())),
        format!("mcp_servers.collab.args=[{args}]"),
        r#"mcp_servers.collab.default_tools_approval_mode="approve""#.to_owned(),
        // codex gives an MCP server only a few of its variables: these
        // two say where the group's socket is
        r#"mcp_servers.collab.env_vars=["COLLAB_HOME","XDG_RUNTIME_DIR"]"#.to_owned(),
        format!(r#"hooks.PreToolUse=[{{matcher=".*",hooks=[{{type="command",command={hook}}}]}}]"#),
        // no command gets a terminal: each runs with its input closed, so
        // none waits to be typed into by a write_stdin, which the hook is
        // not shown (`cat | sh`, vim, any REPL: Fable via semih #8020 §2;
        // unified_exec itself cannot be turned off in codex 0.172)
        "features.unified_exec_tty=false".to_owned(),
    ] {
        cmd.arg("-c").arg(c);
    }
    cmd.current_dir(l.dir).env("COLLAB_MEMBER", l.name);
    own_env(&mut cmd, l.paths, l.name);
    Ok((cmd, hook_cmd))
}

fn btw(l: &Launch, side: super::SideQuestion) -> io::Result<super::SideRun> {
    let (_, mut fork) = open(l);
    if side.active {
        if side.last_reply.is_empty() {
            return Err(io::Error::other("wait for the member's first turn to finish"));
        }
        fork["lastTurnId"] = side.last_reply.into();
    }
    fork["ephemeral"] = true.into();
    // Omits history from the RPC response. The fork still inherits the conversation.
    fork["excludeTurns"] = true.into();
    fork["approvalPolicy"] = "never".into();
    fork["sandbox"] = "read-only".into();
    let turn = turn_start(&super::side_prompt(&side), &Turn { model: l.model, effort: l.effort, planning: false, suggest: None });
    let (command, hook) = server(l, true)?;
    Ok(super::SideRun::Exchange(Box::new(move || side_run(command, hook, fork, turn, Duration::from_secs(90)))))
}

fn side_run(mut cmd: Command, hook: String, fork: Value, turn: Value, timeout: Duration) -> io::Result<super::SideAnswer> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let stdout = child.stdout.take().expect("piped");
    let stdin = child.stdin.take().expect("piped");
    let (tx, rx) = mpsc::channel();
    // Own the child outside the exchange so the deadline covers both pipe writes and reads.
    let worker = std::thread::Builder::new().name("btw-codex".into()).spawn(move || {
        let _ = tx.send(side_exchange(stdin, stdout, hook, fork, turn));
    });
    let answer = worker.and_then(|_| rx.recv_timeout(timeout).map_err(io::Error::other));
    crate::proc::kill_tree(&mut child);
    answer?
}

fn side_exchange(stdin: std::process::ChildStdin, stdout: std::process::ChildStdout, hook: String, fork: Value, turn: Value) -> io::Result<super::SideAnswer> {
    let source = fork["threadId"].clone();
    let mut rpc = Rpc::new(Box::new(stdin), hook, ("thread/fork", fork))?;
    let mut pending = Some(turn);
    let mut text = String::new();
    let mut cached = 0;
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        let m: Value = serde_json::from_str(&line)?;
        let p = &m["params"];
        if m.get("method").is_some() && m.get("id").is_some() {
            return Err(io::Error::other("a side question runs no tool"));
        }
        if m.get("method").is_some() && (rpc.thread.is_none() || p["threadId"].as_str() != rpc.thread.as_deref()) {
            continue;
        }
        if m["method"] == "turn/completed" {
            if rpc.turn.is_none() || p["turn"]["id"].as_str() != rpc.turn.as_deref() {
                continue;
            }
            if p["turn"]["status"] != "completed" {
                return Err(io::Error::other(p["turn"]["error"]["message"].as_str().unwrap_or("side turn interrupted").to_owned()));
            }
            if let Some(answer) = p["turn"]["items"].as_array().into_iter().flatten().rev().find_map(side_text) {
                text = answer.to_owned();
            }
            return Ok(if text.trim().is_empty() {
                super::SideAnswer::Empty("no answer".into())
            } else {
                super::SideAnswer::Text { text, cached, cost: None, limits: Vec::new() }
            });
        }
        if rpc.turn.is_some() && p["turnId"].as_str() == rpc.turn.as_deref() {
            if m["method"] == "item/completed"
                && let Some(answer) = side_text(&p["item"])
            {
                text = answer.to_owned();
            }
            if m["method"] == "thread/tokenUsage/updated" {
                cached = p["tokenUsage"]["last"]["cachedInputTokens"].as_u64().unwrap_or_default();
                crate::log!("codex /btw: {} input tokens, {cached} cached", p["tokenUsage"]["last"]["inputTokens"]);
            }
        }
        for event in rpc.heard(&m)? {
            match event {
                AgentEvent::Session(id) => {
                    if id.is_empty() || source == id {
                        return Err(io::Error::other("codex did not return a separate fork"));
                    }
                    if let Some(turn) = pending.take() {
                        rpc.request("turn/start", turn)?;
                    }
                }
                AgentEvent::TurnEnd { error, .. } => return Err(io::Error::other(error)),
                _ => {}
            }
        }
    }
    Err(io::Error::other("codex ended before answering the side question"))
}

fn side_text(item: &Value) -> Option<&str> {
    (item["type"] == "agentMessage" && item["phase"] != "commentary").then(|| item["text"].as_str()).flatten()
}

/// What the user tells every Claude Code session, ~/.claude/CLAUDE.md:
/// codex reads only AGENTS.md, so a Codex member has it from collab.
pub(super) fn users() -> Option<String> {
    // a test's threads do not open with the file of who runs it
    if cfg!(test) {
        return None;
    }
    std::fs::read_to_string(std::env::home_dir()?.join(".claude/CLAUDE.md")).ok()
}

/// A thread's developer instructions: the member's brief, its place, and
/// what the user tells every session, when they wrote any.
pub(super) fn instructions(brief: &str, place: &str, users: Option<&str>) -> String {
    match users.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => format!("{brief}\n\n{place}\n\nThe user's own instructions for every project (their ~/.claude/CLAUDE.md):\n\n{u}"),
        None => format!("{brief}\n\n{place}"),
    }
}

/// Its thread's opening: thread/resume of its session, or (/rewind)
/// thread/fork, a copy of it that ends with turn `rewind_at`, so the
/// thread stays as it was; else thread/start. Its brief and place are the
/// developer instructions.
pub(crate) fn open(l: &Launch) -> (&'static str, Value) {
    let brief = crate::mcp::codex_brief(crate::mcp::BRIEF).replace("{name}", l.name).replace("{idle}", crate::mcp::IDLE_MANAGED);
    let mut open = json!({
        "cwd": l.dir,
        "sandbox": "danger-full-access",
        "approvalPolicy": "on-request",
        "developerInstructions": instructions(&brief, l.place, users().as_deref()),
    });
    if let Some(m) = l.model.and_then(|m| m.strip_prefix("openai/")) {
        open["model"] = m.into();
    }
    match l.session {
        Some(s) => {
            open["threadId"] = s.into();
            match l.rewind_at {
                Some(turn) => {
                    open["lastTurnId"] = turn.into();
                    ("thread/fork", open)
                }
                None => ("thread/resume", open),
            }
        }
        None => ("thread/start", open),
    }
}

/// Starts member `l`'s codex app-server on its thread, or a new one if it
/// has none or that one cannot be resumed. What collab sends waits in
/// `Rpc` until the thread is open.
pub fn start(l: &Launch, ix: usize, tx: &mpsc::Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    let cmd = command(l)?;
    let open = open(l);
    let (mut child, stdin, stdout) = super::spawn(cmd, l, "codex")?;
    let hook = hook_command(&crate::paths::exe()?, &l.paths.data, l.name);
    let rpc = match Rpc::new(Box::new(stdin), hook, open) {
        Ok(rpc) => Arc::new(Mutex::new(rpc)),
        Err(e) => {
            crate::proc::kill_tree(&mut child);
            return Err(e);
        }
    };
    let (shared, tx, mut reader) = (rpc.clone(), tx.clone(), Reader::default());
    let name = l.name.to_owned();
    let parse = move |m: Value| {
        let mut rpc = shared.lock().unwrap_or_else(|e| e.into_inner());
        if rpc.others(&m) {
            // a sub-agent's patch is still asked of the person, with its files
            reader.patched(&m);
            return Vec::new();
        }
        let mut out = rpc.heard(&m).unwrap_or_else(|e| {
            crate::log!("collab: writing to @{name}'s codex: {e}");
            Vec::new()
        });
        drop(rpc);
        out.extend(reader.events(m));
        out
    };
    std::thread::Builder::new().name(format!("read-{}", l.name)).spawn(move || read(stdout, ix, tx, parse))?;
    // Rpc starts a new thread itself when the resume fails; a thread
    // keeps no Claude Code prompt to compare
    Ok(Started { proc: Box::new(Codex::new(child, rpc)), prompt: None, resuming: false })
}

/// A Codex member's running app-server: its requests go through `Rpc`,
/// which its reader thread shares.
pub struct Codex {
    child: Child,
    rpc: Arc<Mutex<Rpc>>,
}

impl Codex {
    pub fn new(child: Child, rpc: Arc<Mutex<Rpc>>) -> Codex {
        Codex { child, rpc }
    }

    fn rpc(&self, method: &str, params: Value) -> io::Result<()> {
        self.rpc.lock().unwrap_or_else(|e| e.into_inner()).request(method, params)
    }
}

/// A turn's turn/start: its model and effort go with each turn; plan mode
/// too, and its end once the plan is approved.
fn turn_start(text: &str, turn: &Turn) -> Value {
    let mut t = json!({
        "input": [{"type": "text", "text": text}],
        "collaborationMode": if turn.planning { "plan" } else { "default" },
    });
    if let Some(m) = turn.model.and_then(|m| m.strip_prefix("openai/")) {
        t["model"] = m.into();
    }
    if let Some(e) = turn.effort {
        t["effort"] = e.into();
    }
    t
}

/// An approval's decision: always is for the session.
fn decision(answer: &Answer) -> &'static str {
    match answer {
        Answer::Allow { always: false, .. } => "accept",
        Answer::Allow { always: true, .. } => "acceptForSession",
        Answer::Deny(_) => "decline",
    }
}

/// The answer to approval `request_id`: app-server's id for it, and the
/// decision; a patch allowed "always" is allowed this once.
fn ruling(request_id: &str, answer: &Answer) -> (Value, &'static str) {
    let (id, patch) = request_id.strip_prefix(FILE_ASK).map_or((request_id, false), |id| (id, true));
    let decision = if patch && matches!(answer, Answer::Allow { .. }) { "accept" } else { decision(answer) };
    (serde_json::from_str(id).unwrap_or_else(|_| id.into()), decision)
}

impl Harness for Codex {
    fn send(&mut self, text: &str, turn: &Turn) -> io::Result<()> {
        self.rpc("turn/start", turn_start(text, turn))
    }

    /// A turn of its own, which ends as any does.
    fn compact(&mut self) -> io::Result<()> {
        self.rpc("thread/compact/start", json!({}))
    }

    fn interrupt(&mut self) -> io::Result<()> {
        self.rpc("turn/interrupt", json!({}))
    }

    /// Its next turn carries it.
    fn set_model(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }

    /// Its next turn carries it.
    fn set_effort(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }

    /// Its next turn leaves plan mode.
    fn set_mode(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }

    /// The approval request's JSON-RPC id is its Ask's id, as text; its
    /// plan's Ask is no request: nothing waits for the answer.
    fn answer(&mut self, request_id: &str, answer: Answer) -> io::Result<()> {
        if matches!(answer, Answer::Deny(_)) && request_id.starts_with(PLAN_ASK) {
            return Ok(());
        }
        let (id, decision) = ruling(request_id, &answer);
        self.rpc.lock().unwrap_or_else(|e| e.into_inner()).respond(id, json!({"decision": decision}))
    }

    fn kill(&mut self) {
        crate::proc::kill_tree(&mut self.child);
    }

    fn wait(&mut self) {
        let _ = self.child.wait();
    }
}

/// Reads app-server's lines one at a time; it keeps the context window the
/// last token count gave, which a turn's end carries, and what it said of
/// itself so far: its model, and each MCP server's status as it starts.
#[derive(Default)]
pub struct Reader {
    window: u64,
    /// Its context at the last call, in tokens.
    context: u64,
    /// The thread's tokens in all as the last count gave them: input,
    /// cached, output.
    total: Option<[u64; 3]>,
    init: Init,
    /// The patches under way, the member's and its sub-agents': by thread
    /// and item, the files each changes, which an approval asked for it
    /// shows.
    patches: HashMap<(String, String), Vec<String>>,
}

impl Reader {
    /// Keeps a patch's files from its start to its end, of any thread: a
    /// sub-agent's other news is dropped (`Rpc::others`), its approval not.
    pub fn patched(&mut self, m: &Value) {
        let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let (p, item) = (&m["params"], &m["params"]["item"]);
        if item["type"] != "fileChange" {
            return;
        }
        let key = (s(&p["threadId"]), s(&item["id"]));
        match m["method"].as_str() {
            Some("item/started") => {
                self.patches.insert(key, item["changes"].as_array().into_iter().flatten().map(|c| s(&c["path"])).collect());
            }
            Some("item/completed") => {
                self.patches.remove(&key);
            }
            _ => {}
        }
    }

    pub fn events(&mut self, m: Value) -> Vec<AgentEvent> {
        let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let p = &m["params"];
        let item = &p["item"];
        let mut out = Vec::new();
        self.patched(&m);
        match m["method"].as_str().unwrap_or_default() {
            "thread/started" => {
                let t = &p["thread"];
                // The open request's successful reply confirms the session.
                (self.init.model, self.init.version) = (s(&t["model"]), s(&t["cliVersion"]));
                out.push(AgentEvent::Init(self.init.clone()));
            }
            // a collab server that failed leaves it none of the group's
            // tools: said as Claude Code's init says it
            "mcpServer/startupStatus/updated" => {
                let (name, status) = (s(&p["name"]), s(&p["status"]));
                match self.init.servers.iter_mut().find(|(n, _)| *n == name) {
                    Some(server) => server.1 = status,
                    None => self.init.servers.push((name, status)),
                }
                out.push(AgentEvent::Init(self.init.clone()));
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
                // what it was before is the last call's; what is left, the next one's
                Some("contextCompaction") => out.push(AgentEvent::Compacted { auto: true, before: std::mem::take(&mut self.context), after: 0 }),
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
            "item/commandExecution/requestApproval" => {
                let command = shell_command(p).map(str::to_owned).unwrap_or_else(|| s(&p["command"]));
                out.push(AgentEvent::Ask {
                    request_id: m["id"].to_string(),
                    tool: "Bash".into(),
                    input: json!({ "command": command }),
                    suggestions: Value::Null,
                });
            }
            // the files its item named, not the root it may ask for with them
            "item/fileChange/requestApproval" => {
                let files = match self.patches.get(&(s(&p["threadId"]), s(&p["itemId"]))) {
                    Some(files) => files.join(", "),
                    None => s(&p["grantRoot"]),
                };
                let input = json!({ "file_path": files, "reason": s(&p["reason"]) });
                out.push(AgentEvent::Ask { request_id: format!("{FILE_ASK}{}", m["id"]), tool: "Edit".into(), input, suggestions: Value::Null });
            }
            "thread/tokenUsage/updated" => {
                let u = &p["tokenUsage"];
                if let Some(w) = u["modelContextWindow"].as_u64().filter(|&w| w > 0 && w != self.window) {
                    self.window = w;
                    out.push(AgentEvent::Window(w));
                }
                if let Some(n) = u["last"]["inputTokens"].as_u64().filter(|&n| n > 0) {
                    self.context = n;
                    out.push(AgentEvent::Context(n, None));
                }
                // a request is a count whose total grew by its `last`: a
                // count sent again (with new limits) adds nothing, and the
                // first after a start or resume is its `last` (task 952)
                let of = |t: &Value| ["inputTokens", "cachedInputTokens", "outputTokens"].map(|k| t[k].as_u64().unwrap_or(0));
                let total = of(&u["total"]);
                let last = match self.total.replace(total) {
                    Some(was) => [0, 1, 2].map(|k| total[k].saturating_sub(was[k])),
                    None => of(&u["last"]),
                };
                if last != [0; 3] {
                    out.push(AgentEvent::Used([1, last[0], last[1], last[2]]));
                }
            }
            // each update is of one bucket: only the plan's own ("codex", or
            // unnamed by an older codex) is the account's limit shown, and
            // another's would be written over it (Fable via semih #8035 §2)
            "account/rateLimits/updated" if p["rateLimits"]["limitId"].as_str().is_none_or(|id| id == "codex") => {
                out.push(AgentEvent::Limits(limits(&p["rateLimits"])))
            }
            "turn/completed" => {
                let t = &p["turn"];
                // an interrupt (/stop, a steer) is no failure (alice #7305)
                let is_error = t["status"] == "failed";
                let error = if is_error { s(&t["error"]["message"]).lines().next().unwrap_or("turn failed").to_owned() } else { String::new() };
                // a turn ended is a point /rewind forks its thread at
                if let Some(id) = t["id"].as_str() {
                    out.push(AgentEvent::Reply(id.to_owned()));
                }
                out.push(AgentEvent::TurnEnd { is_error, cost: 0.0, window: self.window, error });
            }
            _ => {}
        }
        out
    }
}

/// The server requests `Reader` turns into Asks, which the person answers;
/// app-server's other requests are refused at once, as nothing would
/// answer them and its turn would wait for ever.
const ASKED: [&str; 2] = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];

/// What thread/resume's error says of a thread that is not there (codex
/// 0.172): no rollout of that id, or an id that is none of codex's.
const GONE: [&str; 2] = ["no rollout found", "invalid session id"];

/// A Codex member's requests to its app-server, JSON-RPC over its stdin
/// (task 764). The UI thread asks; the reader thread hands it each line
/// app-server sends (`heard`), whose answers give the thread and the turn
/// the next requests name. A request that needs one not yet known waits
/// for it: the first turn for the thread, an interrupt for its turn.
///
/// Opening: initialize, then hooks/list for the hash of collab's hook,
/// which the thread's config trusts (app-server ignores
/// --dangerously-bypass-hook-trust), then thread/start or thread/resume.
pub struct Rpc {
    out: Box<dyn Write + Send>,
    next: u64,
    /// The method of each request not yet answered, by its id.
    asked: HashMap<u64, String>,
    thread: Option<String>,
    turn: Option<String>,
    /// The thread's model, which a turn's collaborationMode names.
    model: String,
    /// collab's hook command, as hooks/list gives it back.
    hook: String,
    /// thread/start or thread/resume, sent once the hook is trusted.
    open: Option<(String, Value)>,
    waiting: Vec<(String, Value)>,
    /// Its thread did not open: its stdin is closed, and nothing more is sent.
    closed: bool,
}

impl Rpc {
    /// Starts the opening: `open` is thread/start or thread/resume with its
    /// params, `hook` the PreToolUse command it must trust.
    pub fn new(out: Box<dyn Write + Send>, hook: String, open: (&str, Value)) -> io::Result<Rpc> {
        let cwd = open.1["cwd"].clone();
        let mut rpc = Rpc {
            out,
            next: 0,
            asked: HashMap::new(),
            thread: None,
            turn: None,
            model: String::new(),
            hook,
            open: Some((open.0.to_owned(), open.1)),
            waiting: Vec::new(),
            closed: false,
        };
        let client = json!({"name": "collab", "title": "collab", "version": env!("CARGO_PKG_VERSION")});
        // plan mode's collaborationMode is experimental
        rpc.request("initialize", json!({"clientInfo": client, "capabilities": {"experimentalApi": true}}))?;
        rpc.line(&json!({"jsonrpc": "2.0", "method": "initialized"}))?;
        rpc.request("hooks/list", json!({"cwds": [cwd]}))?;
        Ok(rpc)
    }

    /// Sends `method` now, or once the thread (and, for an interrupt, the
    /// turn) it names is known. A turn's `collaborationMode` is given as
    /// its mode alone ("plan", "default"); the thread's model fills it in.
    pub fn request(&mut self, method: &str, params: Value) -> io::Result<()> {
        if self.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "codex is ending: its thread did not open"));
        }
        let ready = match method {
            "initialize" | "hooks/list" | "thread/start" | "thread/resume" | "thread/fork" => true,
            "turn/interrupt" => self.thread.is_some() && self.turn.is_some(),
            _ => self.thread.is_some(),
        };
        if !ready {
            // an interrupt waits for a turn that is coming; with none, as
            // after its turn ended, it would stop the member's next turn
            let turns = ["turn/start", "thread/compact/start"];
            let coming = self.waiting.iter().map(|(m, _)| m).chain(self.asked.values()).any(|m| turns.contains(&m.as_str()));
            if method == "turn/interrupt" && !coming {
                return Ok(());
            }
            self.waiting.push((method.to_owned(), params));
            return Ok(());
        }
        let mut params = params;
        if let (Some(t), Some(p)) = (&self.thread, params.as_object_mut()) {
            p.entry("threadId").or_insert(t.as_str().into());
            if method == "turn/interrupt"
                && let Some(turn) = &self.turn
            {
                p.insert("turnId".into(), turn.as_str().into());
            }
            if let Some(mode) = p.get("collaborationMode").and_then(Value::as_str).map(str::to_owned) {
                let model = p.get("model").and_then(Value::as_str).unwrap_or(&self.model).to_owned();
                // the mode's settings go before the turn's own effort
                let mut settings = json!({"model": model});
                if let Some(effort) = p.get("effort").filter(|e| !e.is_null()) {
                    settings["reasoning_effort"] = effort.clone();
                }
                p.insert("collaborationMode".into(), json!({"mode": mode, "settings": settings}));
            }
        }
        self.next += 1;
        self.asked.insert(self.next, method.to_owned());
        self.line(&json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}))
    }

    /// Answers app-server's request `id` (an approval) with `result`.
    pub fn respond(&mut self, id: Value, result: Value) -> io::Result<()> {
        self.line(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn line(&mut self, msg: &Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        self.out.write_all(&line)?;
        self.out.flush()
    }

    /// Whether `m` is news of another thread than the member's: one of a
    /// sub-agent it spawned (codex's multi_agent). Its start is not the
    /// member's session, its turn's end not the member's, nor its tokens.
    /// A request of it (an approval) is still asked, or its turn would
    /// wait for ever.
    pub fn others(&self, m: &Value) -> bool {
        let p = &m["params"];
        let of = p["threadId"].as_str().or_else(|| p["thread"]["id"].as_str());
        m.get("id").is_none() && matches!((of, &self.thread), (Some(of), Some(mine)) if of != mine)
    }

    /// Ends app-server, whose thread did not open: it exits when its stdin
    /// closes, so the member's next message starts it again. Left alive
    /// with no thread, each turn would wait for one for ever.
    fn close(&mut self) {
        self.out = Box::new(io::sink());
        self.closed = true;
        self.waiting.clear();
    }

    /// Sends what waited and can go now, in the order it was asked.
    fn flush(&mut self) -> io::Result<()> {
        for (method, params) in std::mem::take(&mut self.waiting) {
            self.request(&method, params)?;
        }
        Ok(())
    }

    /// Takes in a line from app-server: an answer to a request, the turn
    /// starting or ending, or a request of its own. What it means for the
    /// member beyond `Reader`'s events: its thread (`Session`), or a turn
    /// that cannot run (`TurnEnd` with the error).
    pub fn heard(&mut self, m: &Value) -> io::Result<Vec<AgentEvent>> {
        let fail = |error: String| vec![AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error }];
        let error = m["error"]["message"].as_str().map(str::to_owned);
        match (m["method"].as_str(), m.get("id")) {
            (Some("turn/started"), _) => {
                self.turn = m["params"]["turn"]["id"].as_str().map(str::to_owned);
                self.flush()?;
            }
            (Some("turn/completed"), _) => self.turn = None,
            (Some(method), Some(id)) if !ASKED.contains(&method) => {
                self.line(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "collab does not answer this request"}}))?;
            }
            (None, Some(id)) => match self.asked.remove(&id.as_u64().unwrap_or(0)).as_deref() {
                Some("hooks/list") => {
                    let hooks = m["result"]["data"].as_array().into_iter().flatten().flat_map(|d| d["hooks"].as_array().into_iter().flatten());
                    let ours = hooks.into_iter().find(|h| h["command"] == self.hook.as_str());
                    // unguarded, a member would run what collab's rules refuse
                    let Some(h) = ours.filter(|h| ["key", "currentHash"].iter().all(|k| h[*k].as_str().is_some_and(|v| !v.is_empty()))) else {
                        self.close();
                        return Ok(fail(format!("codex did not load collab's hook, so the member does not start: {}", error.unwrap_or_default())));
                    };
                    let Some((method, mut params)) = self.open.take() else { return Ok(Vec::new()) };
                    params["config"] = json!({"hooks.state": {h["key"].as_str().unwrap_or_default(): {"trusted_hash": h["currentHash"]}}});
                    // a resume that fails starts a new thread with these
                    self.open = Some(("thread/start".into(), params.clone()));
                    self.request(&method, params)?;
                }
                Some(open @ ("thread/start" | "thread/resume" | "thread/fork")) => {
                    let Some(e) = error else {
                        let r = &m["result"];
                        self.thread = r["thread"]["id"].as_str().map(str::to_owned);
                        self.model = r["model"].as_str().unwrap_or_default().to_owned();
                        self.open = None;
                        self.flush()?;
                        return Ok(self.thread.clone().map(AgentEvent::Session).into_iter().collect());
                    };
                    match self.open.take() {
                        // only a thread that is not there is left for a
                        // new one: another error may pass, and its
                        // conversation is kept for the next start
                        Some((method, mut params))
                            if (open == "thread/resume" || (open == "thread/fork" && params["ephemeral"] != true)) && GONE.iter().any(|g| e.contains(g)) =>
                        {
                            if let Some(p) = params.as_object_mut() {
                                p.remove("threadId");
                                p.remove("lastTurnId");
                            }
                            self.request(&method, params)?;
                            crate::log!("codex: {open}: {e}");
                            return Ok(vec![AgentEvent::SessionGone(String::new())]);
                        }
                        _ => {
                            self.close();
                            return Ok(fail(format!("codex could not start a thread: {e}")));
                        }
                    }
                }
                Some("turn/start" | "thread/compact/start") if error.is_some() => {
                    // no turn comes to end the member's work, nor for an
                    // interrupt to wait for
                    self.waiting.retain(|(m, _)| m != "turn/interrupt");
                    return Ok(fail(error.unwrap_or_default()));
                }
                // the answer names the turn, which turn/started may not have yet
                Some("turn/start") if self.turn.is_none() => {
                    self.turn = m["result"]["turn"]["id"].as_str().map(str::to_owned);
                    self.flush()?;
                }
                Some(method) if error.is_some() => crate::log!("codex: {method}: {}", error.unwrap_or_default()),
                _ => {}
            },
            _ => {}
        }
        Ok(Vec::new())
    }
}

/// An item that is a call, as Claude Code's tool names and inputs say it,
/// so its card reads the same: a shell command is Bash, a patch an Edit
/// of its first file, an MCP tool mcp__server__tool.
fn call(item: &Value) -> Option<(String, Value)> {
    match item["type"].as_str()? {
        "commandExecution" => Some(super::bash(shell_command(item).unwrap_or_else(|| item["command"].as_str().unwrap_or_default()))),
        "fileChange" => Some(super::edit(item["changes"][0]["path"].as_str().unwrap_or_default(), &[])),
        "mcpToolCall" => Some(super::mcp(item["server"].as_str().unwrap_or_default(), item["tool"].as_str().unwrap_or_default(), item["arguments"].clone())),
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

/// The plan's limits in app-server's `rateLimits`: its primary and
/// secondary windows, each reached once any is.
fn limits(r: &Value) -> Vec<Limit> {
    let reached = !r["rateLimitReachedType"].is_null();
    let windows: Vec<&Value> = ["primary", "secondary"].iter().map(|k| &r[*k]).filter(|w| w.is_object()).collect();
    let full = |w: &Value| w["usedPercent"].as_f64().unwrap_or(0.0) >= 100.0;
    // a limit reached names no window: the full one is, the other still has
    // room; with none full (credits, a workspace's limit), each is
    let any_full = windows.iter().any(|w| full(w));
    windows
        .into_iter()
        .map(|w| Limit {
            name: window_name("codex", w["windowDurationMins"].as_u64().unwrap_or(0)),
            used: w["usedPercent"].as_f64().unwrap_or(0.0) / 100.0,
            resets: w["resetsAt"].as_i64().unwrap_or(0),
            status: if reached && (full(w) || !any_full) { "rejected" } else { "allowed" }.into(),
        })
        .collect()
}

/// The plan's limits now, asked of a `codex app-server` of its own, for
/// /spend when no Codex member has said them (semih #7431). It opens no
/// thread, so it uses none of the plan; one that does not answer in
/// `wait` is stopped. `codex` is its program: "codex", or a test's.
pub fn read_limits(codex: &str, wait: Duration) -> io::Result<Vec<Limit>> {
    let r = ask(codex, "account/rateLimits/read", wait)?;
    match r["rateLimits"].is_object() {
        true => Ok(limits(&r["rateLimits"])),
        false => Err(io::Error::other("no rate limits")),
    }
}

/// The effort levels each model takes, by its id (gpt-6-luna takes no
/// ultra, Fable via semih #8035), asked of a `codex app-server` of its own
/// as `read_limits`: a level a model does not take fails its every turn.
pub fn read_efforts(codex: &str, wait: Duration) -> io::Result<HashMap<String, Vec<String>>> {
    let r = ask(codex, "model/list", wait)?;
    let models = r["data"].as_array().ok_or_else(|| io::Error::other("no models"))?;
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    Ok(models
        .iter()
        .map(|m| (s(&m["id"]), m["supportedReasoningEfforts"].as_array().into_iter().flatten().map(|e| s(&e["reasoningEffort"])).collect()))
        .collect())
}

/// `method`'s result, asked of a `codex app-server` started for it alone,
/// stopped after its answer or `wait`.
fn ask(codex: &str, method: &str, wait: Duration) -> io::Result<Value> {
    let mut child =
        Command::new(codex).args(["app-server", "--listen", "stdio://"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let out = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut stdin = child.stdin.take().ok_or_else(|| io::Error::other("no stdin"))?;
    let client = json!({"name": "collab", "title": "collab", "version": env!("CARGO_PKG_VERSION")});
    for msg in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": client}}),
        json!({"jsonrpc": "2.0", "method": "initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": method}),
    ] {
        // one that will not listen is ended as one that will not answer
        if let Err(e) = writeln!(stdin, "{msg}") {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    }
    let end = Instant::now() + wait;
    let answer = loop {
        let Ok(line) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) else {
            break Err(io::Error::other(format!("codex app-server gave no answer to {method}")));
        };
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        if m["id"] == 2 {
            break match m["result"].is_object() {
                true => Ok(m["result"].clone()),
                false => Err(io::Error::other(m["error"]["message"].as_str().unwrap_or("no answer").to_owned())),
            };
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    answer
}

/// A rate limit's window by its length, as Claude Code's are named, with
/// `of` and "_" before it ("codex_"): another account's, kept apart from
/// Claude's; a native member's ("native_") can be another account again
/// (astra #10149).
pub(super) fn window_name(of: &str, mins: u64) -> String {
    match mins {
        300 => format!("{of}_five_hour"),
        10080 => format!("{of}_seven_day"),
        m => format!("{of}_{m}_minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTS: &str = include_str!("../../tests/codex/events.jsonl");

    fn read() -> Vec<AgentEvent> {
        let mut r = Reader::default();
        EVENTS.lines().flat_map(|l| r.events(serde_json::from_str(l).unwrap())).collect()
    }

    #[test]
    fn app_server_s_stream_reads_as_a_member_s_events() {
        let ev = read();
        let has = |f: &dyn Fn(&AgentEvent) -> bool| ev.iter().any(f);
        assert!(!has(&|e| matches!(e, AgentEvent::Session(_))));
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
    fn token_usage_sends_a_new_window_before_its_context() {
        let mut r = Reader::default();
        let first = EVENTS.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).find(|m| m["method"] == "thread/tokenUsage/updated").unwrap();
        let ev = r.events(first.clone());
        assert!(matches!(&ev[..], [AgentEvent::Window(258_400), AgentEvent::Context(17_136, None), AgentEvent::Used(_)]));
        for window in [Some(258_400), None, Some(0), Some(258_400), Some(200_000), None, Some(0)] {
            let mut m = first.clone();
            let usage = m["params"]["tokenUsage"].as_object_mut().unwrap();
            usage.remove("modelContextWindow");
            if let Some(w) = window {
                usage.insert("modelContextWindow".into(), json!(w));
            }
            let ev = r.events(m);
            if window == Some(200_000) {
                assert!(matches!(&ev[..], [AgentEvent::Window(200_000), AgentEvent::Context(17_136, None)]));
            } else {
                assert!(matches!(&ev[..], [AgentEvent::Context(17_136, None)]));
            }
        }
        let ev = r.events(json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}}));
        assert!(matches!(&ev[..], [AgentEvent::TurnEnd { window: 200_000, .. }]));
    }

    #[test]
    #[ignore]
    fn wrapper_usage_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let n = std::env::var("N").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(30_000);
        let m = EVENTS.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).find(|m| m["method"] == "thread/tokenUsage/updated").unwrap();
        let inputs = vec![m; n as usize];
        let mut r = Reader::default();
        let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = std::time::Instant::now();
        for m in inputs {
            std::hint::black_box(r.events(m));
        }
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
        println!("wrapper usage: {allocs} allocations, {bytes} bytes, {:?} per event ({n} events)", start.elapsed() / n.max(1));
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
    fn a_patch_s_approval_shows_its_files_and_always_is_this_once() {
        let mut r = Reader::default();
        let changes = json!([{"path": "/w/a.rs"}, {"path": "/w/b.rs"}]);
        r.events(json!({"method": "item/started", "params": {"item": {"type": "fileChange", "id": "p1", "changes": changes}}}));
        // it has no command: a patch by its method, and the files of its item, not the root asked for
        let ask = r.events(json!({"id": 9, "method": "item/fileChange/requestApproval", "params": {"itemId": "p1", "grantRoot": "/w", "reason": "outside"}}));
        let [AgentEvent::Ask { request_id, tool, input, .. }] = &ask[..] else { panic!("one ask") };
        assert_eq!((tool.as_str(), input["file_path"].as_str(), input["reason"].as_str()), ("Edit", Some("/w/a.rs, /w/b.rs"), Some("outside")));
        // "always" would let it write under the root for the session
        let v = Value::Null;
        let allow = |always| Answer::Allow { input: &v, suggestions: &v, always };
        assert_eq!(ruling(request_id, &allow(true)), (json!(9), "accept"));
        assert_eq!(ruling(request_id, &Answer::Deny("no")), (json!(9), "decline"));
        assert_eq!(ruling("7", &allow(true)), (json!(7), "acceptForSession"));
        // a command with no shell wrapper is still a command
        let ask = r.events(json!({"id": 10, "method": "item/commandExecution/requestApproval", "params": {"itemId": "c1"}}));
        assert!(matches!(&ask[..], [AgentEvent::Ask { tool, .. }] if tool == "Bash"));
    }

    #[test]
    fn a_sub_agent_s_patch_is_asked_with_its_own_files() {
        let mut r = Reader::default();
        let patch = |method: &str, thread: &str, path: &str| json!({"method": method, "params": {"threadId": thread, "item": {"type": "fileChange", "id": "p1", "changes": [{"path": path}]}}});
        let asked = |r: &mut Reader, thread: &str| {
            let ask =
                r.events(json!({"id": 9, "method": "item/fileChange/requestApproval", "params": {"threadId": thread, "itemId": "p1", "grantRoot": null}}));
            let [AgentEvent::Ask { input, .. }] = &ask[..] else { panic!("one ask") };
            input["file_path"].as_str().unwrap().to_owned()
        };
        // the member's own patch, and its sub-agent's of the same item id at
        // once: the sub-agent's start is kept, and is no event of the member
        assert_eq!(r.events(patch("item/started", "t1", "/w/a.rs")).len(), 1);
        r.patched(&patch("item/started", "child", "/w/b.rs"));
        assert_eq!((asked(&mut r, "t1"), asked(&mut r, "child")), ("/w/a.rs".into(), "/w/b.rs".into()));
        // one ended is kept no longer, and the other still is
        r.patched(&patch("item/completed", "child", "/w/b.rs"));
        assert_eq!((asked(&mut r, "t1"), asked(&mut r, "child")), ("/w/a.rs".into(), String::new()));
        r.events(patch("item/completed", "t1", "/w/a.rs"));
        assert!(r.patches.is_empty());
    }

    #[test]
    fn only_the_plan_s_own_bucket_is_the_account_s_limit() {
        let mut r = Reader::default();
        let update = |id: Value, used: u64| {
            let window = json!({"usedPercent": used, "windowDurationMins": 10080, "resetsAt": 1});
            json!({"method": "account/rateLimits/updated", "params": {"rateLimits": {"limitId": id, "primary": window, "rateLimitReachedType": if used >= 100 { json!("rate_limit_reached") } else { Value::Null }}}})
        };
        let used = |events: Vec<AgentEvent>| match &events[..] {
            [AgentEvent::Limits(l)] => Some((l[0].name.clone(), l[0].used, l[0].status.clone())),
            _ => None,
        };
        assert_eq!(used(r.events(update(json!("codex"), 40))), Some(("codex_seven_day".into(), 0.4, "allowed".into())));
        // another bucket's update, full, is not written over it
        assert_eq!(used(r.events(update(json!("codex_other_model"), 100))), None);
        // an older codex names none: the account's
        assert_eq!(used(r.events(update(Value::Null, 55))), Some(("codex_seven_day".into(), 0.55, "allowed".into())));
    }

    #[test]
    fn a_limit_reached_is_the_full_window_s() {
        let window = |used: u64, mins: u64| json!({"usedPercent": used, "windowDurationMins": mins, "resetsAt": 1});
        let status = |r: Value| limits(&r).into_iter().map(|l| l.status).collect::<Vec<_>>();
        let reached = |a, b| json!({"primary": window(a, 300), "secondary": window(b, 10080), "rateLimitReachedType": "rate_limit_reached"});
        assert_eq!(status(reached(100, 40)), ["rejected", "allowed"]);
        // none full (credits, a workspace's limit): each
        assert_eq!(status(reached(60, 40)), ["rejected", "rejected"]);
        assert_eq!(status(json!({"primary": window(100, 300), "rateLimitReachedType": null})), ["allowed"]);
    }

    #[test]
    fn the_plan_s_rate_limit_reads_as_a_usage_window() {
        let limits = read().into_iter().find_map(|e| if let AgentEvent::Limits(l) = e { Some(l) } else { None }).unwrap();
        assert_eq!(limits, [Limit { name: "codex_seven_day".into(), used: 0.85, resets: 1796895171, status: "allowed".into() }]);
    }

    /// What an Rpc wrote, a line each, taken as it is read.
    #[derive(Clone, Default)]
    struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Sink {
        fn take(&self) -> Vec<Value> {
            let out = std::mem::take(&mut *self.0.lock().unwrap());
            String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        }
    }

    #[cfg(windows)]
    #[test]
    fn powershell_invokes_the_hook_with_its_literal_arguments() {
        use std::path::Path;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("member's hook.ps1");
        std::fs::write(&exe, "ConvertTo-Json -Compress -InputObject $args").unwrap();
        let data = Path::new(r"C:\it's $data\one & two");
        let cmd = hook_command(&exe, data, "alice");
        let output = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &cmd]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(serde_json::from_slice::<Value>(&output.stdout).unwrap(), json!(["hook", data, "alice"]));
    }

    /// app-server's hooks/list answer (request 2), as task 764 saw it.
    fn hooks(command: &str) -> Value {
        let hook =
            json!({"key": "/<session-flags>/config.toml:pre_tool_use:0:0", "command": command, "currentHash": "sha256:4cff", "trustStatus": "untrusted"});
        json!({"id": 2, "result": {"data": [{"cwd": "/w", "hooks": [hook]}]}})
    }

    #[cfg(unix)]
    #[test]
    fn side_turn_only_runs_on_the_trusted_fork() {
        let script = r#"
            read -r init && read -r initialized && read -r list || exit 1
            echo "$HOOKS"
            read -r fork || exit 1
            case "$fork" in *'"method":"thread/fork"'*'"threadId":"parent"'*) ;; *) exit 1 ;; esac
            echo "$OPEN"
            read -r turn || exit 1
            case "$turn" in *'"method":"turn/start"'*'"threadId":"fork"'*) ;; *) exit 1 ;; esac
            echo '{"id":4,"result":{"turn":{"id":"t"}}}'
            echo '{"method":"item/completed","params":{"threadId":"fork","turnId":"t","item":{"type":"agentMessage","text":"answer"}}}'
            echo '{"method":"item/completed","params":{"threadId":"parent","turnId":"t","item":{"type":"agentMessage","text":"unrelated"}}}'
            echo '{"method":"turn/completed","params":{"threadId":"fork","turn":{"id":"t","status":"completed"}}}'
        "#;
        let run = |script: &str, list: Value, open: Value, timeout| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script]).env("HOOKS", list.to_string()).env("OPEN", open.to_string());
            side_run(cmd, "guard".into(), json!({"cwd":"/w","threadId":"parent","ephemeral":true}), json!({"input":[]}), timeout)
        };
        let ok = json!({"id":3,"result":{"thread":{"id":"fork"}}});
        let wait = Duration::from_secs(3);
        assert!(matches!(run(script, hooks("guard"), ok.clone(), wait).unwrap(), super::super::SideAnswer::Text{text,..} if text=="answer"));
        for (list, reply, reason) in [
            (hooks("other"), ok.clone(), "hook"),
            (hooks("guard"), json!({"id":3,"error":{"message":"fork refused"}}), "fork refused"),
            (hooks("guard"), json!({"id":3,"error":{"message":"no rollout found for thread id parent"}}), "no rollout found"),
            (hooks("guard"), json!({"id":3,"result":{"thread":{"id":"parent"}}}), "separate fork"),
        ] {
            assert!(run(script, list, reply, wait).unwrap_err().to_string().contains(reason));
        }
        assert!(run("exec sleep 5", hooks("guard"), ok, Duration::from_millis(50)).is_err());
    }

    #[test]
    fn a_rewind_s_fork_is_the_member_s_new_thread_and_one_refused_starts_none() {
        let hook = "'collab' hook '/d' 'carol'";
        let open = || json!({"cwd": "/w", "threadId": "old", "lastTurnId": "u3"});
        let sink = Sink::default();
        let mut rpc = Rpc::new(Box::new(sink.clone()), hook.into(), ("thread/fork", open())).unwrap();
        rpc.request("turn/start", json!({"input": []})).unwrap();
        rpc.heard(&hooks(hook)).unwrap();
        let fork = sink.take().pop().unwrap();
        assert_eq!((&fork["method"], &fork["params"]["threadId"], &fork["params"]["lastTurnId"]), (&json!("thread/fork"), &json!("old"), &json!("u3")));
        // the copy's id is its session from now, and its turns go to it
        let opened = rpc.heard(&json!({"id": 3, "result": {"thread": {"id": "new"}, "model": "gpt-6.2-astra"}})).unwrap();
        assert!(matches!(&opened[..], [AgentEvent::Session(id)] if id == "new"));
        assert_eq!(sink.take()[0]["params"]["threadId"], "new");
        // a fork refused is told; no empty thread stands in for the conversation
        let mut rpc = Rpc::new(Box::new(sink.clone()), hook.into(), ("thread/fork", open())).unwrap();
        rpc.heard(&hooks(hook)).unwrap();
        sink.take();
        let failed = rpc.heard(&json!({"id": 3, "error": {"code": -1, "message": "no such turn"}})).unwrap();
        assert!(matches!(&failed[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error.contains("no such turn")));
        assert!(sink.take().is_empty());

        let mut rpc = Rpc::new(Box::new(sink.clone()), hook.into(), ("thread/fork", open())).unwrap();
        rpc.request("turn/start", json!({"input": ["wake"]})).unwrap();
        rpc.heard(&hooks(hook)).unwrap();
        sink.take();
        let gone = rpc.heard(&json!({"id":3,"error":{"message":"no rollout found for thread id old"}})).unwrap();
        assert!(matches!(&gone[..], [AgentEvent::SessionGone(_)]));
        let start = sink.take();
        assert_eq!(start.len(), 1);
        assert_eq!(start[0]["method"], "thread/start");
        assert!(start[0]["params"].get("threadId").is_none() && start[0]["params"].get("lastTurnId").is_none());
        rpc.heard(&json!({"id":4,"result":{"thread":{"id":"new"}}})).unwrap();
        let sent = sink.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["params"]["threadId"], "new");
        assert_eq!(sent[0]["params"]["input"], json!(["wake"]));
    }

    #[test]
    fn a_sub_agent_s_thread_is_not_the_member_s() {
        let mut rpc = Rpc::new(Box::new(Sink::default()), "h".into(), ("thread/start", json!({"cwd": "/w"}))).unwrap();
        // its own thread's start may come before the answer that names it
        let started = |id: &str| json!({"method": "thread/started", "params": {"thread": {"id": id}}});
        assert!(!rpc.others(&started("t1")));
        rpc.heard(&hooks("h")).unwrap();
        rpc.heard(&json!({"id": 3, "result": {"thread": {"id": "t1"}, "model": "m"}})).unwrap();
        // a sub-agent's thread: its start, its turn's end and its tokens are not the member's
        assert!(rpc.others(&started("child")));
        for method in ["turn/started", "turn/completed", "thread/tokenUsage/updated", "item/completed"] {
            assert!(rpc.others(&json!({"method": method, "params": {"threadId": "child"}})), "{method}");
            assert!(!rpc.others(&json!({"method": method, "params": {"threadId": "t1"}})), "{method}");
        }
        // its approval is still asked, and what names no thread is the member's
        assert!(!rpc.others(&json!({"id": 7, "method": "item/commandExecution/requestApproval", "params": {"threadId": "child"}})));
        assert!(!rpc.others(&json!({"method": "account/rateLimits/updated", "params": {}})));
    }

    #[test]
    fn a_thread_that_does_not_open_ends_its_app_server() {
        let hook = "'collab' hook '/d' 'carol'";
        let sink = Sink::default();
        let rpc = |open: &str| {
            let mut rpc = Rpc::new(Box::new(sink.clone()), hook.into(), (open, json!({"cwd": "/w", "threadId": "old"}))).unwrap();
            rpc.request("turn/start", json!({"input": []})).unwrap();
            rpc.heard(&hooks(hook)).unwrap();
            sink.take();
            rpc
        };
        // a resume refused for another reason than a thread that is not
        // there (an overload, say) starts no new thread: the conversation
        // is kept, and the turn that waited ends with the error
        let mut resumed = rpc("thread/resume");
        let failed = resumed.heard(&json!({"id": 3, "error": {"code": -32000, "message": "server overloaded"}})).unwrap();
        assert!(matches!(&failed[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error.contains("server overloaded")));
        // its stdin is closed, which ends app-server: nothing waits for a
        // thread that will not come, and the next message starts it again
        for mut closed in [resumed, {
            let mut started = rpc("thread/start");
            started.heard(&json!({"id": 3, "error": {"message": "no model"}})).unwrap();
            started
        }] {
            assert!(closed.closed && closed.waiting.is_empty());
            assert!(closed.request("turn/start", json!({"input": []})).is_err());
            assert!(sink.take().is_empty());
        }
        // without collab's hook too
        let mut bare = Rpc::new(Box::new(sink.clone()), hook.into(), ("thread/start", json!({"cwd": "/w"}))).unwrap();
        bare.heard(&hooks("echo other")).unwrap();
        assert!(bare.closed);
    }

    #[test]
    fn a_codex_member_opens_its_thread_with_the_hook_trusted_and_its_turns_wait_for_it() {
        let sink = Sink::default();
        let open = json!({"cwd": "/w", "sandbox": "danger-full-access", "threadId": "old"});
        let mut rpc = Rpc::new(Box::new(sink.clone()), "'collab' hook '/d' 'carol'".into(), ("thread/resume", open)).unwrap();
        let sent = sink.take();
        let methods: Vec<_> = sent.iter().map(|m| m["method"].as_str().unwrap()).collect();
        assert_eq!(methods, ["initialize", "initialized", "hooks/list"]);
        assert_eq!(sent[0]["params"]["capabilities"]["experimentalApi"], true);
        assert_eq!(sent[2]["params"]["cwds"], json!(["/w"]));
        // a wake before the thread is open waits for it, as does its interrupt
        rpc.request("turn/start", json!({"input": [{"type": "text", "text": "hi"}], "collaborationMode": "plan"})).unwrap();
        rpc.request("turn/interrupt", json!({})).unwrap();
        assert!(sink.take().is_empty());
        // the thread's config trusts collab's hook by the hash hooks/list gave
        assert!(rpc.heard(&hooks("'collab' hook '/d' 'carol'")).unwrap().is_empty());
        let resume = sink.take();
        assert_eq!(resume[0]["method"], "thread/resume");
        assert_eq!(resume[0]["params"]["threadId"], "old");
        assert_eq!(resume[0]["params"]["config"], json!({"hooks.state": {"/<session-flags>/config.toml:pre_tool_use:0:0": {"trusted_hash": "sha256:4cff"}}}));
        // a thread gone starts a new one with the same settings, and says so
        let gone = rpc.heard(&json!({"id": 3, "error": {"code": -32600, "message": "no rollout found for thread id old"}})).unwrap();
        assert!(matches!(&gone[..], [AgentEvent::SessionGone(_)]));
        let start = sink.take();
        assert_eq!((start[0]["method"].as_str(), start[0]["params"].get("threadId")), (Some("thread/start"), None));
        assert_eq!(start[0]["params"]["config"], resume[0]["params"]["config"]);
        // open: its id is the member's session, and the turn goes, on the thread's model
        let opened = rpc.heard(&json!({"id": 4, "result": {"thread": {"id": "t1"}, "model": "gpt-6.2-astra"}})).unwrap();
        assert!(matches!(&opened[..], [AgentEvent::Session(id)] if id == "t1"));
        let turn = sink.take();
        assert_eq!(turn.len(), 1, "{turn:?}");
        assert_eq!(turn[0]["method"], "turn/start");
        assert_eq!(turn[0]["params"]["threadId"], "t1");
        assert_eq!(turn[0]["params"]["collaborationMode"], json!({"mode": "plan", "settings": {"model": "gpt-6.2-astra"}}));
        // the interrupt goes once the turn has an id
        rpc.heard(&json!({"method": "turn/started", "params": {"threadId": "t1", "turn": {"id": "u1"}}})).unwrap();
        let stop = sink.take();
        assert_eq!((stop[0]["method"].as_str(), stop[0]["params"]["turnId"].as_str()), (Some("turn/interrupt"), Some("u1")));
        // a /stop that comes after its turn ended does not stop the next turn
        rpc.heard(&json!({"id": 5, "result": {"turn": {"id": "u1"}}})).unwrap();
        rpc.heard(&json!({"method": "turn/completed", "params": {"turn": {"id": "u1", "status": "completed"}}})).unwrap();
        rpc.request("turn/interrupt", json!({})).unwrap();
        rpc.request("turn/start", json!({"input": []})).unwrap();
        assert_eq!(sink.take().len(), 1);
        rpc.heard(&json!({"method": "turn/started", "params": {"threadId": "t1", "turn": {"id": "u2"}}})).unwrap();
        assert!(sink.take().is_empty());
        // one for a turn just asked goes once turn/start's answer names it
        rpc.heard(&json!({"method": "turn/completed", "params": {"turn": {"id": "u2", "status": "completed"}}})).unwrap();
        rpc.request("turn/start", json!({"input": []})).unwrap();
        rpc.request("turn/interrupt", json!({})).unwrap();
        sink.take();
        rpc.heard(&json!({"id": 8, "result": {"turn": {"id": "u3"}}})).unwrap();
        assert_eq!(sink.take()[0]["params"]["turnId"], "u3");
        // an approval is answered by its id; a request nothing answers is refused
        rpc.respond(json!(0), json!({"decision": "accept"})).unwrap();
        assert_eq!(sink.take()[0], json!({"jsonrpc": "2.0", "id": 0, "result": {"decision": "accept"}}));
        rpc.heard(&json!({"id": 7, "method": "item/tool/requestUserInput", "params": {}})).unwrap();
        assert_eq!(sink.take()[0]["error"]["code"], -32601);
        rpc.heard(&json!({"id": 8, "method": "item/commandExecution/requestApproval", "params": {}})).unwrap();
        assert!(sink.take().is_empty());
    }

    #[test]
    fn the_user_s_own_instructions_reach_a_codex_member() {
        let with = instructions("brief", "place", Some("No Co-Author lines.\n"));
        assert!(with.starts_with("brief\n\nplace\n\n") && with.ends_with("CLAUDE.md):\n\nNo Co-Author lines."), "{with}");
        // none written, or an empty file: as it was
        assert_eq!(instructions("brief", "place", None), "brief\n\nplace");
        assert_eq!(instructions("brief", "place", Some(" \n")), "brief\n\nplace");
    }

    #[test]
    fn a_collab_server_that_failed_is_in_what_it_says_of_itself() {
        let mut r = Reader::default();
        let status = |s: &str| json!({"method": "mcpServer/startupStatus/updated", "params": {"name": "collab", "status": s, "error": null}});
        let servers = |e: Vec<AgentEvent>| match &e[..] {
            [AgentEvent::Init(i)] => (i.model.clone(), i.servers.clone()),
            _ => panic!("no init"),
        };
        assert_eq!(servers(r.events(status("starting"))).1, [("collab".to_owned(), "starting".to_owned())]);
        r.events(json!({"method": "thread/started", "params": {"thread": {"id": "t1", "model": "gpt-6.2-astra"}}}));
        // its status now, with the model the thread gave
        assert_eq!(servers(r.events(status("failed"))), ("gpt-6.2-astra".to_owned(), vec![("collab".to_owned(), "failed".to_owned())]));
    }

    #[test]
    fn each_request_s_tokens_are_counted_once() {
        let used = |r: &mut Reader, total: [u64; 3], last: [u64; 3]| {
            let t = |[i, c, o]: [u64; 3]| json!({"inputTokens": i, "cachedInputTokens": c, "outputTokens": o, "reasoningOutputTokens": 0});
            let m = json!({"method": "thread/tokenUsage/updated", "params": {"tokenUsage": {"total": t(total), "last": t(last)}}});
            r.events(m).into_iter().find_map(|e| if let AgentEvent::Used(u) = e { Some(u) } else { None })
        };
        // the recorded one: the first count after a start is its last
        assert!(read().iter().any(|e| matches!(e, AgentEvent::Used([1, 17_136, 13_952, 53]))));
        // a resumed thread's first count: its total holds the turns before
        let mut r = Reader::default();
        assert_eq!(used(&mut r, [9_000, 8_000, 90], [1_000, 800, 10]), Some([1, 1_000, 800, 10]));
        // the next request adds what the total grew by
        assert_eq!(used(&mut r, [10_500, 9_200, 120], [1_500, 1_200, 30]), Some([1, 1_500, 1_200, 30]));
        // the same count sent again (new rate limits) is no request
        assert_eq!(used(&mut r, [10_500, 9_200, 120], [1_500, 1_200, 30]), None);
    }

    #[test]
    fn a_compaction_says_what_the_context_was_and_a_turn_carries_its_effort() {
        let mut r = Reader::default();
        let done = json!({"method": "item/completed", "params": {"item": {"type": "contextCompaction", "id": "c"}}});
        r.events(json!({"method": "thread/tokenUsage/updated", "params": {"tokenUsage": {"last": {"inputTokens": 173_000}}}}));
        assert!(matches!(r.events(done.clone())[..], [AgentEvent::Compacted { auto: true, before: 173_000, after: 0 }]));
        // a second with no call between has no size to say
        assert!(matches!(r.events(done)[..], [AgentEvent::Compacted { before: 0, .. }]));
        // collaborationMode goes before the turn's own effort: its settings carry it
        let sink = Sink::default();
        let mut rpc = Rpc::new(Box::new(sink.clone()), "h".into(), ("thread/start", json!({"cwd": "/w"}))).unwrap();
        rpc.heard(&hooks("h")).unwrap();
        rpc.heard(&json!({"id": 3, "result": {"thread": {"id": "t1"}, "model": "m"}})).unwrap();
        sink.take();
        let turn = |effort| turn_start("hi", &Turn { model: None, effort, planning: false, suggest: None });
        rpc.request("turn/start", turn(Some("low"))).unwrap();
        rpc.request("turn/start", turn(None)).unwrap();
        let sent = sink.take();
        assert_eq!(sent[0]["params"]["collaborationMode"], json!({"mode": "default", "settings": {"model": "m", "reasoning_effort": "low"}}));
        assert_eq!(sent[1]["params"]["collaborationMode"], json!({"mode": "default", "settings": {"model": "m"}}));
    }

    #[test]
    fn a_compaction_refused_ends_the_member_s_work() {
        let hook = "'collab' hook '/d' 'carol'";
        let mut rpc = Rpc::new(Box::new(Sink::default()), hook.into(), ("thread/start", json!({"cwd": "/w"}))).unwrap();
        rpc.heard(&hooks(hook)).unwrap();
        rpc.heard(&json!({"id": 3, "result": {"thread": {"id": "t1"}, "model": "gpt-6.2-astra"}})).unwrap();
        rpc.request("thread/compact/start", json!({})).unwrap();
        // no turn/completed comes: the member would stay at work for ever
        let failed = rpc.heard(&json!({"id": 4, "error": {"code": -1, "message": "nothing to compact"}})).unwrap();
        assert!(matches!(&failed[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error == "nothing to compact"));
    }

    /// What collab asked app-server before the harness split, byte for
    /// byte (semih #7517): a turn's model, effort and plan mode, and an
    /// approval's decision.
    #[test]
    fn codex_is_sent_what_it_was_before_the_split() {
        let turn = Turn { model: Some("openai/gpt-6.2-sol"), effort: Some("high"), planning: true, suggest: None };
        assert_eq!(
            turn_start("hi", &turn).to_string(),
            r#"{"input":[{"type":"text","text":"hi"}],"collaborationMode":"plan","model":"gpt-6.2-sol","effort":"high"}"#
        );
        // collab's default model and effort: the thread's own
        let bare = Turn { model: None, effort: None, planning: false, suggest: None };
        assert_eq!(turn_start("hi", &bare).to_string(), r#"{"input":[{"type":"text","text":"hi"}],"collaborationMode":"default"}"#);
        let v = Value::Null;
        let allow = |always| Answer::Allow { input: &v, suggestions: &v, always };
        assert_eq!([decision(&allow(false)), decision(&allow(true)), decision(&Answer::Deny("no"))], ["accept", "acceptForSession", "decline"]);
    }

    #[test]
    fn a_member_without_collab_s_hook_or_a_turn_that_fails_ends_with_the_error() {
        let sink = Sink::default();
        let mut rpc = Rpc::new(Box::new(sink.clone()), "'collab' hook '/d' 'carol'".into(), ("thread/start", json!({"cwd": "/w"}))).unwrap();
        // unguarded it would run what the rules refuse: no thread opens
        let ended = rpc.heard(&hooks("echo other")).unwrap();
        assert!(matches!(&ended[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error.contains("collab's hook")));
        assert_eq!(sink.take().len(), 3);
        // a turn app-server refuses (a model it lacks) ends, and its interrupt is dropped
        let mut rpc = Rpc::new(Box::new(sink.clone()), "h".into(), ("thread/start", json!({"cwd": "/w"}))).unwrap();
        rpc.heard(&hooks("h")).unwrap();
        rpc.heard(&json!({"id": 3, "result": {"thread": {"id": "t1"}, "model": "m"}})).unwrap();
        rpc.request("turn/start", json!({"input": []})).unwrap();
        rpc.request("turn/interrupt", json!({})).unwrap();
        let ended = rpc.heard(&json!({"id": 4, "error": {"message": "unknown model"}})).unwrap();
        assert!(matches!(&ended[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error == "unknown model"));
        assert!(rpc.waiting.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn the_plan_s_limits_are_read_of_an_app_server_of_their_own() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let fake = |name: &str, body: &str| {
            let p = tmp.path().join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p.to_str().unwrap().to_owned()
        };
        // as the real one answered: its initialize, then the limits
        let answers = fake(
            "codex",
            r#"read a; echo '{"id":1,"result":{}}'; read b; read c
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":85,"windowDurationMins":10080,"resetsAt":1796895171},"secondary":null,"rateLimitReachedType":null}}}'
sleep 5"#,
        );
        // a test forking meanwhile holds the script open for writing for a
        // moment, and the run is then refused as busy: again, for 5 s
        let run = |codex: &str, wait| {
            let since = Instant::now();
            loop {
                match read_limits(codex, wait) {
                    Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && since.elapsed() < Duration::from_secs(5) => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    read => break read,
                }
            }
        };
        let limits = run(&answers, Duration::from_secs(5)).unwrap();
        assert_eq!(limits, [Limit { name: "codex_seven_day".into(), used: 0.85, resets: 1796895171, status: "allowed".into() }]);
        // one that says nothing is given up, not waited on
        let mute = fake("mute", "sleep 30");
        let at = Instant::now();
        assert_eq!(run(&mute, Duration::from_millis(300)).unwrap_err().to_string(), "codex app-server gave no answer to account/rateLimits/read");
        assert!(at.elapsed() < Duration::from_secs(10));
        // nor is a codex that is not there an answer
        assert_eq!(read_limits(tmp.path().join("none").to_str().unwrap(), Duration::from_secs(1)).unwrap_err().kind(), io::ErrorKind::NotFound);
        // the efforts each model takes, as 0.172's model/list says them
        let models = fake(
            "models",
            r#"read a; echo '{"id":1,"result":{}}'; read b; read c
echo '{"id":2,"result":{"data":[{"id":"gpt-6.2-astra","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"max"},{"reasoningEffort":"ultra"}]},{"id":"gpt-6-luna","supportedReasoningEfforts":[{"reasoningEffort":"low"}]}],"nextCursor":null}}'
sleep 5"#,
        );
        let efforts = loop {
            match read_efforts(&models, Duration::from_secs(5)) {
                Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(10)),
                read => break read.unwrap(),
            }
        };
        assert_eq!(efforts["gpt-6.2-astra"], ["low", "max", "ultra"]);
        assert_eq!(efforts["gpt-6-luna"], ["low"]);
    }
}
