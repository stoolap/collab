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

//! Agent Client Protocol over a child process's standard streams.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Answer, Harness, Turn};
use crate::platform::proc;
use crate::runtime::agents::AgentEvent;

const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// The caller's decision before a permission request reaches the user.
pub enum Permission {
    Ask,
    AskGroupCommands,
    AskRule(String),
    AllowOnce,
    Deny,
}

type Decide = Box<dyn FnMut(&Value) -> Permission + Send>;
type Usage = Box<dyn FnMut(&Value) + Send>;
type Verify = Box<dyn FnMut(&str) -> io::Result<Probed> + Send>;

/// Where a verified probe ran its session.
#[derive(Debug, PartialEq)]
pub(crate) enum Probed {
    /// In the requested working directory.
    Here,
    /// In another directory: the agent kept the directory the loaded
    /// session began in.
    Moved,
}

/// A caller's private probe. Do not emit its updates or release a user prompt
/// until the caller verifies the probe for the opened session.
pub(crate) struct StartupProbe {
    pub prompt: String,
    pub capabilities: fn(&Value) -> io::Result<()>,
    pub verify: Verify,
    pub cwd: std::path::PathBuf,
    pub why_new: Option<String>,
}

pub struct Options {
    /// Parameters for session/new or session/load, including caller extensions.
    pub session: Value,
    /// Agent-advertised id for `session/set_config_option`; no default reset.
    pub model_config: Option<String>,
    /// Agent-advertised id for `session/set_config_option`; no default reset.
    pub effort_config: Option<String>,
    /// Runs on the protocol worker. Do not wait for the UI or the child here.
    pub permission: Decide,
    /// Raw turn usage, separate from the context occupancy events.
    pub usage: Option<Usage>,
}

pub struct Client {
    tx: Sender<Input>,
    worker: Option<JoinHandle<()>>,
    model_config: Option<String>,
    effort_config: Option<String>,
    planning: bool,
}

enum Input {
    Frame(Value),
    Prompt(Prompt),
    Setting(Setting),
    Answer(String, Result<(), String>),
    Stop,
    Close,
    Eof,
}

enum Prompt {
    Text(String),
    Compact,
}

enum Setting {
    Mode(String),
    Config(String, Option<String>),
}

/// Starts the process on a worker so the UI never waits for a pipe or handshake.
/// The caller supplies a command and its stderr destination.
pub fn start(cmd: Command, opts: Options, ix: usize, events: Sender<(usize, AgentEvent)>) -> io::Result<Client> {
    start_with_probe(cmd, opts, None, ix, events)
}

pub(crate) fn start_with_probe(
    mut cmd: Command,
    mut opts: Options,
    probe: Option<StartupProbe>,
    ix: usize,
    events: Sender<(usize, AgentEvent)>,
) -> io::Result<Client> {
    if !opts.session.is_object() || !opts.session["cwd"].is_string() || !opts.session["mcpServers"].is_array() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "ACP session needs cwd and mcpServers"));
    }
    if opts.session.get("sessionId").is_some_and(|id| id.as_str().is_none_or(str::is_empty)) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid ACP session ID"));
    }
    let model_config = opts.model_config.take();
    let effort_config = opts.effort_config.take();
    let (tx, rx) = mpsc::channel();
    let incoming = tx.clone();
    let worker = thread::Builder::new().name("acp".into()).spawn(move || {
        let mut verified = probe.is_none();
        let mut emit = |event| {
            verified |= matches!(&event, AgentEvent::Session(_) | AgentEvent::SessionAt(_, _));
            events.send((ix, event)).is_ok()
        };
        let run = run_child(&mut cmd, opts, probe, &incoming, rx, &mut emit);
        if let Err(e) = run {
            if !verified {
                let _ = events.send((ix, AgentEvent::LaunchFailed(e.to_string())));
                return;
            }
            let _ = events.send((ix, failed(e.to_string())));
        }
        let _ = events.send((ix, AgentEvent::Exited));
    })?;
    Ok(Client { tx, worker: Some(worker), model_config, effort_config, planning: false })
}

impl Client {
    fn queue(&self, input: Input) -> io::Result<()> {
        self.tx.send(input).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP agent has exited"))
    }

    fn config(&self, id: Option<&str>, value: Option<&str>) -> io::Result<()> {
        match (id, value) {
            (Some(id), value) => self.queue(Input::Setting(Setting::Config(id.into(), value.map(str::to_owned)))),
            (None, None) => Ok(()),
            (None, Some(_)) => Err(io::Error::new(io::ErrorKind::Unsupported, "ACP agent does not offer this setting")),
        }
    }
}

impl Harness for Client {
    fn send(&mut self, text: &str, turn: &Turn) -> io::Result<()> {
        // The worker waits for the setting before it releases this prompt.
        if turn.planning && !self.planning {
            self.set_mode("plan")?;
        }
        self.queue(Input::Prompt(Prompt::Text(text.into())))
    }

    fn compact(&mut self) -> io::Result<()> {
        self.queue(Input::Prompt(Prompt::Compact))
    }

    fn interrupt(&mut self) -> io::Result<()> {
        self.queue(Input::Stop)
    }

    fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        self.config(self.model_config.as_deref(), model)
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.config(self.effort_config.as_deref(), effort)
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        self.queue(Input::Setting(Setting::Mode(mode.into())))?;
        self.planning = mode == "plan";
        Ok(())
    }

    fn answer(&mut self, request_id: &str, answer: Answer) -> io::Result<()> {
        let answer = match answer {
            Answer::Allow { .. } => Ok(()),
            Answer::Deny(reason) => Err(reason.into()),
        };
        self.queue(Input::Answer(request_id.into(), answer))
    }

    fn kill(&mut self) {
        let _ = self.queue(Input::Close);
    }

    fn wait(&mut self) -> bool {
        self.worker.take().is_none_or(|worker| worker.join().is_ok())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.kill();
    }
}

fn run_child(
    cmd: &mut Command,
    opts: Options,
    probe: Option<StartupProbe>,
    incoming: &Sender<Input>,
    rx: Receiver<Input>,
    emit: &mut impl FnMut(AgentEvent) -> bool,
) -> io::Result<()> {
    let mut child = proc::spawn_tied(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
    let pid = child.id();
    // Keep the caller's permission policy and any resources it owns until
    // the child cannot send another tool call.
    let mut protocol = None;
    let run = (|| {
        let stdin = child.stdin.take().ok_or_else(|| io::Error::other("ACP stdin is missing"))?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("ACP stdout is missing"))?;
        let (write, outgoing) = mpsc::channel::<Value>();
        let tx = incoming.clone();
        thread::Builder::new().name("acp-write".into()).spawn(move || {
            let mut stdin = BufWriter::new(stdin);
            for frame in outgoing {
                if serde_json::to_writer(&mut stdin, &frame).is_err() || stdin.write_all(b"\n").and_then(|()| stdin.flush()).is_err() {
                    let _ = tx.send(Input::Eof);
                    break;
                }
            }
        })?;
        let tx = incoming.clone();
        thread::Builder::new().name("acp-read".into()).spawn(move || {
            read_frames(stdout, &tx);
            let _ = tx.send(Input::Eof);
        })?;
        protocol.insert(Protocol::new(opts, write, emit)).run(rx, probe)
    })();
    let _ = proc::kill_group(pid);
    let _ = child.kill();
    let _ = child.wait();
    proc::ended(pid);
    run
}

fn read_frames(stdout: impl io::Read, tx: &Sender<Input>) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        if !matches!(reader.read_line(&mut line), Ok(n) if n != 0) {
            return;
        }
        if let Ok(frame) = serde_json::from_str(&line)
            && tx.send(Input::Frame(frame)).is_err()
        {
            return;
        }
    }
}

#[derive(PartialEq)]
enum Request {
    Initialize,
    Open(Option<String>),
    Setting,
    Probe,
    Prompt,
    Compact,
}

struct Ask {
    id: Value,
    allow: Option<Value>,
    deny: Option<Value>,
}

struct Protocol<'a, E> {
    opts: Options,
    write: Sender<Value>,
    emit: &'a mut E,
    next: u64,
    requests: HashMap<u64, Request>,
    session: Option<String>,
    initial_values: HashMap<String, String>,
    probe: Option<StartupProbe>,
    /// The parameters of a loaded session, to open it again in the
    /// requested directory if the probe ran it elsewhere. Used once.
    reopen: Option<Value>,
    can_fork: bool,
    /// Why the loaded session could not go on, said once the new one opens.
    gone: Option<String>,
    prompt: Option<Prompt>,
    can_compact: bool,
    denials: Vec<String>,
    turn: bool,
    text: String,
    thought: String,
    asks: HashMap<String, Ask>,
    deadline: Option<Instant>,
    stopping: bool,
}

impl<'a, E: FnMut(AgentEvent) -> bool> Protocol<'a, E> {
    fn new(opts: Options, write: Sender<Value>, emit: &'a mut E) -> Self {
        Self {
            opts,
            write,
            emit,
            next: 0,
            requests: HashMap::new(),
            session: None,
            initial_values: HashMap::new(),
            probe: None,
            reopen: None,
            can_fork: false,
            gone: None,
            prompt: None,
            can_compact: false,
            denials: Vec::new(),
            turn: false,
            text: String::new(),
            thought: String::new(),
            asks: HashMap::new(),
            deadline: Some(Instant::now() + OPEN_TIMEOUT),
            stopping: false,
        }
    }

    fn run(&mut self, rx: Receiver<Input>, mut probe: Option<StartupProbe>) -> io::Result<()> {
        self.gone = probe.as_mut().and_then(|probe| probe.why_new.take());
        self.probe = probe;
        self.request(Request::Initialize, "initialize", json!({"protocolVersion": 1, "clientCapabilities": {}}))?;
        let res = self.read(rx);
        self.withdraw(false)?;
        res
    }

    fn read(&mut self, rx: Receiver<Input>) -> io::Result<()> {
        let mut settings = VecDeque::new();
        loop {
            let input = if let Some(at) = self.deadline {
                let next = at.checked_duration_since(Instant::now()).map_or(Err(mpsc::RecvTimeoutError::Timeout), |left| rx.recv_timeout(left));
                match next {
                    Ok(input) => input,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    // A broken agent never acknowledged cancellation. Exited
                    // lets the caller resume queued work on another process.
                    Err(mpsc::RecvTimeoutError::Timeout) if self.stopping => return Ok(()),
                    Err(mpsc::RecvTimeoutError::Timeout) => return Err(io::Error::new(io::ErrorKind::TimedOut, "ACP agent did not answer in time")),
                }
            } else if let Ok(input) = rx.recv() {
                input
            } else {
                return Ok(());
            };
            match input {
                Input::Close => return Ok(()),
                Input::Eof if self.probe.is_some() => return Err(io::Error::other("ACP agent exited before its startup check; check the provider sign-in")),
                Input::Eof => return Ok(()),
                Input::Frame(frame) => self.frame(frame)?,
                Input::Prompt(text) if !self.turn && self.prompt.is_none() => self.prompt = Some(text),
                Input::Prompt(_) => return Err(io::Error::other("ACP turn already in progress")),
                Input::Stop if !self.turn && !self.requests.is_empty() => {
                    // ACP can cancel a prompt, but not an open or a setting.
                    // End the process without sending the waiting prompt.
                    return Ok(());
                }
                Input::Stop => self.stop()?,
                Input::Answer(key, answer) => {
                    if let Some(ask) = self.asks.remove(&key) {
                        let allow = answer.is_ok();
                        self.answer(ask, Some(allow))?;
                        // ACP's denial option has no reason field. Add it only to
                        // the next prompt the user or group sends; do not retry.
                        if let Err(reason) = answer {
                            self.denials.push(reason);
                        }
                    }
                }
                Input::Setting(setting) => settings.push_back(setting),
            }
            if self.session.is_some() && self.requests.is_empty() {
                if let Some(setting) = settings.pop_front() {
                    self.setting(setting)?;
                } else if let Some(prompt) = self.prompt.take() {
                    let (kind, text) = match prompt {
                        Prompt::Text(mut text) => {
                            if !self.denials.is_empty() {
                                let reasons = std::mem::take(&mut self.denials).join("\n");
                                text = format!("[collab] Permission denied in the last turn:\n{reasons}\n\n{text}");
                            }
                            (Request::Prompt, text)
                        }
                        Prompt::Compact if self.can_compact => (Request::Compact, "/compact".into()),
                        Prompt::Compact => {
                            (self.emit)(AgentEvent::CompactUnavailable);
                            continue;
                        }
                    };
                    self.turn = true;
                    self.prompt(kind, text)?;
                }
            }
        }
    }

    fn send(&self, frame: Value) -> io::Result<()> {
        self.write.send(frame).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP stdin closed"))
    }

    fn request(&mut self, kind: Request, method: &str, params: Value) -> io::Result<()> {
        self.next += 1;
        self.requests.insert(self.next, kind);
        self.send(json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}))
    }

    fn prompt(&mut self, kind: Request, text: String) -> io::Result<()> {
        self.request(kind, "session/prompt", json!({"sessionId": self.session, "prompt": [{"type": "text", "text": text}]}))
    }

    fn setting(&mut self, setting: Setting) -> io::Result<()> {
        let (method, params) = match setting {
            Setting::Mode(mode) => ("session/set_mode", json!({"sessionId": self.session, "modeId": mode})),
            Setting::Config(id, value) => {
                let Some(value) = value.as_deref().or_else(|| self.initial_values.get(&id).map(String::as_str)) else { return Ok(()) };
                ("session/set_config_option", json!({"sessionId": self.session, "configId": id, "value": value}))
            }
        };
        self.deadline = Some(Instant::now() + OPEN_TIMEOUT);
        self.request(Request::Setting, method, params)
    }

    fn stop(&mut self) -> io::Result<()> {
        if self.turn && !self.stopping {
            self.stopping = true;
            self.deadline = Some(Instant::now() + STOP_TIMEOUT);
            self.send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.session}}))?;
            self.withdraw(true)?;
        }
        Ok(())
    }

    fn frame(&mut self, mut frame: Value) -> io::Result<()> {
        if frame["jsonrpc"] != "2.0" {
            return Ok(());
        }
        let id = frame.get_mut("id").map(Value::take).unwrap_or_default();
        let params = frame.get_mut("params").map(Value::take).unwrap_or_default();
        match frame["method"].as_str() {
            Some("session/update") if id.is_null() => {
                if self.in_session(&params)
                    && let Some(update) = params.get("update")
                {
                    let kind = update["sessionUpdate"].as_str();
                    if kind == Some("available_commands_update") {
                        self.can_compact = update["availableCommands"].as_array().is_some_and(|commands| commands.iter().any(|cmd| cmd["name"] == "compact"));
                    } else if self.turn {
                        updates(kind, update, &mut self.text, &mut self.thought, self.emit);
                    }
                }
                Ok(())
            }
            Some("session/request_permission") if id.is_string() || id.is_number() => self.permission(id, params),
            Some(_) if !id.is_null() => self.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})),
            Some(_) => Ok(()),
            None => {
                if let Some(kind) = id.as_u64().and_then(|id| self.requests.remove(&id)) {
                    self.response(kind, frame)?;
                }
                Ok(())
            }
        }
    }

    fn response(&mut self, kind: Request, frame: Value) -> io::Result<()> {
        let result = &frame["result"];
        if !frame["error"].is_null() || result.is_null() {
            let message = frame["error"]["message"].as_str().and_then(|s| s.lines().next()).unwrap_or("invalid response");
            if matches!(kind, Request::Prompt | Request::Compact) {
                self.withdraw(true)?;
                let what = if kind == Request::Compact { "Antigravity /compact" } else { "ACP prompt" };
                self.finish(failed(if self.stopping { String::new() } else { format!("{what}: {message}") }));
                return Ok(());
            }
            return Err(io::Error::other(format!("ACP setup: {message}")));
        }
        match kind {
            Request::Initialize => {
                if result["protocolVersion"] != 1 {
                    return Err(io::Error::other("ACP agent does not support protocol version 1"));
                }
                if let Some(probe) = &self.probe {
                    (probe.capabilities)(&result["agentCapabilities"])?;
                }
                let resume = self.opts.session["sessionId"].as_str().map(str::to_owned);
                if resume.is_some() && result["agentCapabilities"]["loadSession"] != true {
                    return Err(io::Error::other("ACP agent cannot load sessions"));
                }
                self.can_fork = result["agentCapabilities"]["sessionCapabilities"]["fork"].is_object();
                let params = std::mem::take(&mut self.opts.session);
                if resume.is_some() && self.probe.is_some() {
                    self.reopen = Some(params.clone());
                }
                // Retain the requested ID: session/load's response need not repeat it.
                let method = if resume.is_some() { "session/load" } else { "session/new" };
                self.request(Request::Open(resume), method, params)?;
            }
            Request::Open(resume) => {
                let session = resume
                    .as_deref()
                    .or_else(|| result["sessionId"].as_str())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| io::Error::other("ACP agent did not return a session ID"))?;
                self.session = Some(session.into());
                if let Some(options) = result["configOptions"].as_array() {
                    self.initial_values.extend(options.iter().filter_map(|o| Some((o["id"].as_str()?.to_owned(), o["currentValue"].as_str()?.to_owned()))));
                }
                if let Some(probe) = &self.probe {
                    let text = probe.prompt.clone();
                    self.deadline = Some(Instant::now() + OPEN_TIMEOUT);
                    self.prompt(Request::Probe, text)?;
                } else {
                    self.opened(None);
                }
            }
            Request::Probe => {
                let (Some(probe), Some(session)) = (self.probe.as_mut(), self.session.as_deref()) else {
                    return Err(io::Error::other("ACP has no pending startup check"));
                };
                let probed = (probe.verify)(session)?;
                if result["stopReason"] != "end_turn" || result["usage"]["totalTokens"].as_u64().is_some_and(|n| n > 0) {
                    return Err(io::Error::other("ACP startup check did not finish before the model ran"));
                }
                if probed == Probed::Here {
                    let cwd = self.probe.take().map(|probe| probe.cwd);
                    self.opened(cwd);
                    return Ok(());
                }
                // The agent keeps the directory a session began in. Open it
                // again in the requested one; the probe checks that session.
                let Some(mut params) = self.reopen.take() else {
                    return Err(io::Error::other("ACP agent ran the session outside the requested directory"));
                };
                // Nothing of the old session reaches the new one: the agent
                // announces its commands and settings after it opens.
                self.session = None;
                self.can_compact = false;
                self.initial_values.clear();
                let method = if self.can_fork {
                    "session/fork"
                } else {
                    params.as_object_mut().map(|p| p.remove("sessionId"));
                    self.gone = Some("the agent keeps the session in the directory it began in and cannot fork it".into());
                    "session/new"
                };
                self.deadline = Some(Instant::now() + OPEN_TIMEOUT);
                self.request(Request::Open(None), method, params)?;
            }
            Request::Setting => {
                if self.requests.is_empty() {
                    self.deadline = None;
                }
            }
            Request::Prompt | Request::Compact => {
                let counts = &result["usage"];
                let reported = counts.is_object()
                    && (kind == Request::Prompt
                        || ["inputTokens", "cachedReadTokens", "cachedWriteTokens", "outputTokens"].iter().any(|key| counts[*key].as_u64().is_some()));
                if let Some(usage) = self.opts.usage.as_mut().filter(|_| reported) {
                    usage(counts);
                }
                let end = match result["stopReason"].as_str() {
                    _ if self.stopping => failed(String::new()),
                    Some("cancelled") => failed(String::new()),
                    Some("refusal") if kind == Request::Compact => failed("Antigravity refused /compact".into()),
                    Some("end_turn" | "refusal") => AgentEvent::TurnEnd { is_error: false, cost: 0., window: 0, error: String::new() },
                    Some("max_tokens" | "max_turn_requests") => failed("ACP agent reached its turn limit".into()),
                    _ => failed("ACP agent returned an unknown stop reason".into()),
                };
                self.withdraw(true)?;
                if kind == Request::Compact && matches!(&end, AgentEvent::TurnEnd { is_error: false, .. }) {
                    (self.emit)(AgentEvent::Compacted { auto: false, before: 0, after: 0 });
                }
                self.finish(end);
            }
        }
        Ok(())
    }

    fn opened(&mut self, cwd: Option<std::path::PathBuf>) {
        if let Some(why) = self.gone.take() {
            (self.emit)(AgentEvent::SessionGone(why));
        }
        if let Some(session) = &self.session {
            let id = session.clone();
            (self.emit)(if let Some(cwd) = cwd { AgentEvent::SessionAt(id, cwd) } else { AgentEvent::Session(id) });
        }
        self.deadline = None;
    }

    fn finish(&mut self, end: AgentEvent) {
        flush(&mut self.thought, &mut self.text, self.emit);
        self.turn = false;
        self.stopping = false;
        if self.session.is_some() && self.requests.is_empty() {
            self.deadline = None;
        }
        (self.emit)(end);
    }

    fn in_session(&self, params: &Value) -> bool {
        self.session.as_deref().is_some_and(|s| params["sessionId"].as_str() == Some(s))
    }

    fn permission(&mut self, id: Value, params: Value) -> io::Result<()> {
        if self.asks.values().any(|ask| ask.id == id) {
            return Ok(());
        }
        let option = |kind| params["options"].as_array()?.iter().find(|p| p["kind"] == kind && p["optionId"].is_string()).map(|p| p["optionId"].clone());
        let ask = Ask { id, allow: option("allow_once"), deny: option("reject_once") };
        if !self.turn || self.stopping || !self.in_session(&params) {
            return self.answer(ask, None);
        }
        let call = &params["toolCall"];
        if !call["toolCallId"].is_string() {
            return self.answer(ask, Some(false));
        }
        match (self.opts.permission)(call) {
            Permission::AllowOnce => self.answer(ask, Some(true)),
            Permission::Deny => self.answer(ask, Some(false)),
            decision @ (Permission::Ask | Permission::AskGroupCommands | Permission::AskRule(_)) if ask.allow.is_some() => {
                // The card ID is unique even if the agent reuses its JSON-RPC ID.
                self.next += 1;
                let key = self.next.to_string();
                let (request_id, tool, input) = (key.clone(), tool_name(call).into(), tool_input(call).clone());
                let event = match decision {
                    Permission::AskRule(rule) => AgentEvent::RuleAsk { request_id, tool, input, rule },
                    Permission::AskGroupCommands => AgentEvent::GroupCommandAsk { request_id, tool, input },
                    _ => AgentEvent::Ask { request_id, tool, input, suggestions: Value::Null },
                };
                if (self.emit)(event) {
                    self.asks.insert(key, ask);
                    Ok(())
                } else {
                    self.answer(ask, None)
                }
            }
            Permission::Ask | Permission::AskGroupCommands | Permission::AskRule(_) => self.answer(ask, Some(false)),
        }
    }

    fn withdraw(&mut self, reply: bool) -> io::Result<()> {
        for (request_id, ask) in std::mem::take(&mut self.asks) {
            (self.emit)(AgentEvent::AskWithdrawn { request_id });
            if reply {
                self.answer(ask, None)?;
            }
        }
        Ok(())
    }

    fn answer(&self, ask: Ask, allow: Option<bool>) -> io::Result<()> {
        let option = match allow {
            Some(true) => ask.allow,
            Some(false) => ask.deny,
            None => None,
        };
        let outcome = match option {
            Some(id) => json!({"outcome": "selected", "optionId": id}),
            None => json!({"outcome": "cancelled"}),
        };
        self.send(json!({"jsonrpc": "2.0", "id": ask.id, "result": {"outcome": outcome}}))
    }
}

fn failed(error: String) -> AgentEvent {
    AgentEvent::TurnEnd { is_error: true, cost: 0., window: 0, error }
}

fn tool_name(call: &Value) -> &str {
    call["name"].as_str().or_else(|| call["title"].as_str()).unwrap_or("Tool")
}

fn tool_input(call: &Value) -> &Value {
    call.get("rawInput").or_else(|| call.get("args")).unwrap_or(&Value::Null)
}

fn flush(thought: &mut String, text: &mut String, emit: &mut impl FnMut(AgentEvent) -> bool) {
    if !text.trim().is_empty() {
        emit(AgentEvent::Text(std::mem::take(text)));
    } else {
        text.clear();
    }
    if !thought.trim().is_empty() {
        emit(AgentEvent::Thinking(std::mem::take(thought)));
    } else {
        thought.clear();
    }
}

fn updates(kind: Option<&str>, update: &Value, text: &mut String, thought: &mut String, emit: &mut impl FnMut(AgentEvent) -> bool) {
    let chunk = || update["content"]["text"].as_str().filter(|_| update["content"]["type"] == "text");
    match kind {
        Some("agent_message_chunk") if let Some(piece) = chunk() => {
            if !thought.is_empty() {
                flush(thought, text, emit);
            }
            text.push_str(piece);
            emit(AgentEvent::Delta(piece.into()));
        }
        Some("agent_thought_chunk") if let Some(piece) = chunk() => {
            if !text.is_empty() {
                flush(thought, text, emit);
            }
            thought.push_str(piece);
        }
        Some("tool_call" | "tool_call_update") if let Some(id) = update["toolCallId"].as_str() => {
            flush(thought, text, emit);
            if kind == Some("tool_call") {
                emit(AgentEvent::ToolUse { id: id.into(), name: tool_name(update).into(), input: tool_input(update).clone() });
            }
            let status = update["status"].as_str();
            if matches!(status, Some("completed" | "failed")) {
                let content =
                    update["content"].as_array().into_iter().flatten().filter_map(|item| item["content"]["text"].as_str()).collect::<Vec<_>>().join("\n");
                emit(AgentEvent::ToolResult { id: id.into(), is_error: status == Some("failed"), text: content });
            }
        }
        Some("usage_update") => {
            if let Some(used) = update["used"].as_u64() {
                emit(AgentEvent::Context(used, None));
            }
            if let Some(size) = update["size"].as_u64().filter(|&size| size != 0) {
                emit(AgentEvent::Window(size));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
