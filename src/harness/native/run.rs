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

//! A native member's function call run: a command or patch asked of
//! `permit` first and kept in `calls`, so a call delivered again is not
//! run again; an image read; an MCP tool on its card; any other tool
//! collab's. The same for each harness whose turns collab runs.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use serde_json::Value;

use super::permit::{self, Decision};
use super::{Call, Output, Tools, group, image, patch, shell};
use crate::mcp_tools::{OPENAI, Pinned};
use crate::runtime::agents::AgentEvent;
use crate::store::{self, Session};

/// The person's answer to an `Ask`: its request id (the call's), and why
/// not if refused.
pub struct Answered {
    pub id: String,
    pub refused: Option<String>,
    pub always: bool,
}

/// A member's mode as collab sets it, which collab's thread writes and
/// each call of a running turn reads: plan while `planning`
/// holds, else the mode collab set last, if any, else the turn's. A member
/// started in plan mode has plan as the turn's mode: its approval sets
/// `mode` too.
#[derive(Default)]
pub struct Live {
    pub planning: AtomicBool,
    pub mode: std::sync::Mutex<Option<String>>,
    /// The id of the card a call waits on now (`Runner::card`): its answer
    /// goes to the call even when the provider's id looks like a plan's
    /// (`PLAN_ASK`). One at most: only the thread that owns the answers'
    /// Receiver, which is not Sync, waits on it, one call after another.
    pub card: std::sync::Mutex<Option<String>>,
    /// Its background jobs, which its turns start and collab's thread
    /// stops (the card's Stop, the member's end); set once as it starts.
    pub jobs: std::sync::OnceLock<super::jobs::Jobs>,
}

impl Live {
    /// True if a call waits on the card with `id` now.
    pub fn waits_on(&self, id: &str) -> bool {
        self.card.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_deref() == Some(id)
    }

    fn set_card(&self, id: Option<&str>) {
        *self.card.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = id.map(str::to_owned);
    }
}

impl Live {
    /// Its permission mode now: plan while planning, else the mode set last,
    /// else `fallback`, the turn's.
    pub fn mode(&self, fallback: &str) -> String {
        self.with_mode(fallback, str::to_owned)
    }

    pub fn with_mode<T>(&self, fallback: &str, f: impl FnOnce(&str) -> T) -> T {
        if self.planning.load(Ordering::SeqCst) {
            return f("plan");
        }
        let set_now = self.mode.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        f(set_now.as_deref().unwrap_or(fallback))
    }
}

/// A function call the model made: its id, name and arguments.
pub struct Pending {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// What a call runs with: the member, where it works, what keeps its
/// calls, and how /stop and the person's answers reach it.
pub struct Runner<'a> {
    pub name: &'a str,
    /// Its session: the calls' key.
    pub session: &'a str,
    pub dir: &'a Path,
    /// collab's data: the group's rules.
    pub data: &'a Path,
    pub store: &'a Session,
    pub tools: &'a mut dyn Tools,
    /// Why view_image refuses in this session, if it does.
    pub no_images: Option<&'a str>,
    /// The person's MCP server settings (mcp_config::directory): none,
    /// no MCP tool is called.
    pub mcp: Option<&'a Path>,
    /// The spec of the MCP tool by this name that the session offers, with
    /// its `description` and `parameters`; none when it offers no such tool.
    pub mcp_spec: &'a dyn Fn(&str) -> Option<Value>,
    pub answers: &'a Receiver<Answered>,
    pub stop: &'a AtomicBool,
    /// Its mode as collab sets it now, over the turn's: each call reads it.
    pub live: &'a Live,
    /// Its background jobs, when its session's shell offers them
    /// (`offers_jobs`); none: a command asked to run in the background
    /// runs in the foreground.
    pub jobs: Option<&'a super::jobs::Jobs>,
}

/// Whether a session's tools (`specs`, as kept) offer background jobs.
pub fn offers_jobs(specs: &str) -> bool {
    specs.contains("\"run_in_background\"")
}

/// These calls do not change state. A current read advances the cursor;
/// only a page of older messages can be read without a journal entry.
pub(crate) fn unkept(name: &str, before: Option<i64>) -> bool {
    matches!(name, "query" | "view_image") || (name == "read" && before.is_some())
}

/// The output of call `name` that started and has no result: it is not
/// run again, and it says how to check its effect.
pub fn unknown(name: &str) -> String {
    if name == "read" {
        return "The read position may have moved. Use query to check recent messages.".into();
    }
    let check = match name {
        "post" => "Query your last messages before you post again.",
        "task_accept" => "Query the task's acceptance criteria before you call it again.",
        "task" | "claim" | "done" | "drop" | "review" | "ready" => "Read the board before you call it again.",
        "shell" | "apply_patch" => "Check the files and state.",
        _ => "Check its effect before you call it again.",
    };
    format!("{name} not run again: collab stopped while it ran, and its result is unknown. {check}")
}

pub fn error(text: String) -> Output {
    Output { text, is_error: true }
}

/// Call `name` with `args` as the screens show it, as Claude Code names
/// its own: shell is Bash, apply_patch an Edit of its first
/// file, any other collab's tool mcp__collab__<name>. The request and the
/// kept items keep the model's own.
fn shown(name: &str, args: &Value, dir: &Path) -> (String, Value) {
    match name {
        // a background command's card says so, and how long it may run
        "shell" if args["run_in_background"] == true => {
            let (tool, mut input) = crate::harness::bash(args["command"].as_str().unwrap_or_default());
            input["run_in_background"] = Value::Bool(true);
            input["timeout"] = Value::from(args["timeout_ms"].as_u64().unwrap_or(super::jobs::TIME).min(super::jobs::TIME_MAX));
            (tool, input)
        }
        "shell" => crate::harness::bash(args["command"].as_str().unwrap_or_default()),
        "apply_patch" => patch::shown(args["patch"].as_str().unwrap_or_default(), dir),
        // Claude Code reads an image with Read
        "view_image" => ("Read".into(), serde_json::json!({ "file_path": args["path"] })),
        // an MCP tool shows as the model calls it, its arguments as they are
        name if name.starts_with("mcp__") => (name.to_owned(), args.clone()),
        "move_lines" => crate::harness::mcp(
            "collab",
            name,
            serde_json::json!({ "source": args["source"], "target": args["target"], "first": args["first"], "last": args["last"] }),
        ),
        _ => crate::harness::mcp("collab", name, args.clone()),
    }
}

/// The tool `shown` names call `name` by, while its arguments are still
/// written: a patch's from its first file header, once that is whole.
pub(crate) fn shown_name(name: &str, call: &crate::runtime::agents::PartialCall) -> String {
    match name {
        "shell" => "Bash".into(),
        "apply_patch" => call.patch_tool().unwrap_or("Edit").into(),
        "view_image" => "Read".into(),
        name if name.starts_with("mcp__") => name.into(),
        _ => crate::harness::mcp("collab", name, Value::Null).0,
    }
}

impl Runner<'_> {
    /// Call `p`, its use and result told: a command or patch through
    /// `permit` and `calls`, an image read, any other tool collab's. With
    /// the image's data URL, which only the request carries.
    pub fn run(&mut self, p: &Pending, mode: &str, emit: &mut dyn FnMut(AgentEvent)) -> (Output, Option<String>) {
        let args: Value = match serde_json::from_str(if p.args.is_empty() { "{}" } else { &p.args }) {
            Ok(v) => v,
            Err(e) => return (error(format!("{} refused: the arguments are not JSON: {e}", p.name)), None),
        };
        // an MCP call is pinned before its line: the line names the
        // server and the tool as the card does
        let pinned = p.name.starts_with(OPENAI).then(|| self.pin(p, &args));
        let (name, input) = match &pinned {
            Some(Ok(pinned)) => {
                let (server, _, tool) = pinned.target();
                (crate::mcp_tools::title(server, tool), args.clone())
            }
            _ => shown(&p.name, &args, self.dir),
        };
        emit(AgentEvent::ToolUse { id: p.id.clone(), name, input });
        let (out, image) = match &*p.name {
            "view_image" => match self.no_images {
                Some(why) => (error(format!("view_image refused: {why}.")), None),
                None => match image::view(
                    args["path"].as_str().unwrap_or_default(),
                    self.dir,
                    self.data,
                    IMAGE_MAX,
                    &|| self.stop.load(Ordering::Relaxed),
                    &mut |at, inside| {
                        // the group's Read rules, by the path given and by
                        // its real path, as Read refuses it
                        let rule = |path: &Value| {
                            crate::rules::refusal(self.data, Some(self.name), "Read", &serde_json::json!({ "file_path": path }), self.dir, true, false)
                        };
                        if let Some(why) = rule(&args["path"]).or_else(|| rule(&serde_json::json!(at))) {
                            return Err(format!("collab's rule: {why}"));
                        }
                        if inside {
                            return Ok(());
                        }
                        // one outside, as a person's attachment: as the mode
                        // says, the card showing its real path
                        let real = serde_json::json!({ "path": at });
                        match permit::decide(self.data, self.name, self.dir, mode, "view_image", &real) {
                            Decision::Allow => Ok(()),
                            Decision::Deny(why) => Err(why),
                            Decision::Ask => self.ask(p, &real, emit).map_or(Ok(()), Err),
                        }
                    },
                ) {
                    Ok((said, url)) => (Output { text: said, is_error: false }, Some(url)),
                    Err(why) => (error(format!("view_image refused: {why}")), None),
                },
            },
            _ => (self.call(p, &args, mode, pinned, emit), None),
        };
        emit(AgentEvent::ToolResult { id: p.id.clone(), is_error: out.is_error, text: out.text.clone() });
        (out, image)
    }

    /// `pinned`: an MCP call's pin, or why it has none; none for any other.
    fn call(&mut self, p: &Pending, args: &Value, mode: &str, pinned: Option<Result<Pinned, String>>, emit: &mut dyn FnMut(AgentEvent)) -> Output {
        match self.store.call_of(self.session, &p.id) {
            Ok(Some(store::Call::Done { text, is_error })) => return Output { text, is_error },
            Ok(Some(store::Call::Started(_))) => return error(unknown(&p.name)),
            Ok(None) => {}
            Err(e) => return error(format!("{} not run: collab cannot read its calls: {e}", p.name)),
        }
        if let Some(pinned) = pinned {
            return self.mcp(p, args, mode, pinned, emit);
        }
        // the member's own job: stopping it twice changes nothing, not kept
        if p.name == "stop_job" {
            let id = args["id"].as_str().unwrap_or_default();
            return match self.jobs.map(|jobs| jobs.stop(id, super::jobs::Why::Member)) {
                Some(Ok(())) => Output { text: format!("Stopping background job {id}. collab tells you when it has ended."), is_error: false },
                Some(Err(why)) => error(format!("stop_job refused: {why}")),
                None => error("stop_job refused: this session runs no background jobs.".into()),
            };
        }
        let collab = p.name != "shell" && p.name != "apply_patch";
        // they change nothing: run again, not kept
        if collab && unkept(&p.name, args["before"].as_i64()) {
            return self.tools.call(&Call { session: self.session, id: &p.id, name: &p.name, args }, self.stop);
        }
        let mut approved = false;
        if !collab || p.name == "move_lines" {
            match permit::decide(self.data, self.name, self.dir, mode, &p.name, args) {
                Decision::Allow => {}
                Decision::Deny(why) => return error(format!("{} refused: {why}", p.name)),
                Decision::Ask => {
                    if let Some(why) = self.ask(p, args, emit) {
                        return error(format!("{} refused: {why}", p.name));
                    }
                    approved = true;
                }
            }
        }
        if p.name == "move_lines" {
            match permit::decide(self.data, self.name, self.dir, &self.live.mode(mode), &p.name, args) {
                Decision::Deny(why) => return error(format!("move_lines refused: {why}")),
                Decision::Ask if !approved => return error("Move Lines requires approval. Call it again.".into()),
                _ => {}
            }
            if self.stop.load(Ordering::SeqCst) {
                return error("Move Lines stopped before the files changed.".into());
            }
        }
        if let Err(e) = self.store.call_started(self.session, &p.id, &p.name) {
            return error(format!("{} not run: collab cannot keep the call: {e}", p.name));
        }
        let out = match &*p.name {
            "shell" => self.shell(p, args),
            "apply_patch" => self.patch(args),
            _ => self.tools.call(&Call { session: self.session, id: &p.id, name: &p.name, args }, self.stop),
        };
        let done = self.store.call_done(self.session, &p.id, &out.text, out.is_error);
        // a resume gives the model the kept result: what it read is read
        self.tools.kept(done.is_ok());
        if let Err(e) = done {
            return error(format!("{}\n[collab cannot keep the result: {e}]", out.text));
        }
        out
    }

    /// MCP tool `p`: refused in plan mode, else asked on a card each
    /// time. Its server and body are pinned before the card and checked
    /// after it; the body goes as the card showed it.
    fn mcp(&mut self, p: &Pending, args: &Value, mode: &str, pinned: Result<Pinned, String>, emit: &mut dyn FnMut(AgentEvent)) -> Output {
        let refused = |why: &str| error(format!("{} refused: {why}", p.name));
        let Some(dir) = self.mcp else { return refused("this member has no MCP server settings.") };
        if let Decision::Deny(why) = permit::decide(self.data, self.name, self.dir, mode, &p.name, args) {
            return refused(&why);
        }
        let pinned = match pinned {
            Ok(pinned) => pinned,
            Err(why) => return refused(&why),
        };
        let record = crate::mcp_tools::Record { store: self.store, session: self.session, id: &p.id, full: &p.name, scope: &p.name };
        let (saved_approval, warning) = match record.approval(&pinned) {
            Ok(approval) => approval,
            Err(why) => return refused(&why),
        };
        if !saved_approval {
            let (server, target, name) = pinned.target();
            let card = AgentEvent::McpAsk {
                request_id: p.id.clone(),
                tool: p.name.to_string(),
                input: args.clone(),
                server: server.to_owned(),
                target: target.to_owned(),
                name: name.to_owned(),
                warning: warning.is_some(),
            };
            let answer = self.card(p, card, emit);
            if self.stop.load(Ordering::SeqCst) {
                return refused("the person stopped the turn");
            }
            if answer.is_ok()
                && let Err(why) = record.reviewed(warning)
            {
                return refused(&why);
            }
            match answer {
                Err(why) => return refused(&why),
                Ok(a) => {
                    if let Some(why) = a.refused {
                        return refused(&why);
                    }
                    if a.always && pinned.save_approval(dir).is_err() {
                        emit(AgentEvent::McpNotice(crate::mcp_tools::APPROVAL_SAVE_FAILED.into()));
                    }
                }
            }
        }
        let ready = || if self.live.with_mode(mode, |mode| mode == "plan") { Err(permit::MCP_PLAN_REFUSAL.into()) } else { Ok(()) };
        let started = || {
            if saved_approval {
                emit(AgentEvent::McpNotice(pinned.allowed_notice(args)));
            }
        };
        let mut ran = record.run(dir, &pinned, self.stop, std::time::Instant::now() + crate::mcp::TOTAL, saved_approval, ready, started);
        if let Some(note) = ran.notice.take() {
            emit(AgentEvent::McpNotice(note));
        }
        if ran.warned {
            // asked again, it reads the warning and shows the card
            return self.mcp(p, args, mode, Ok(pinned), emit);
        }
        if let Err(e) = record.finish(&ran, true) {
            return error(format!("{}\n[collab cannot keep the result: {e}]", ran.text));
        }
        Output { text: ran.text, is_error: ran.is_error }
    }

    /// MCP tool `p` with `args` pinned, the tool as the session offers it;
    /// else why not.
    fn pin(&self, p: &Pending, args: &Value) -> Result<Pinned, String> {
        let dir = self.mcp.ok_or("this member has no MCP server settings.")?;
        let spec = (self.mcp_spec)(&p.name).ok_or("this session does not offer it.")?;
        let description = spec["description"].as_str().unwrap_or_default();
        crate::mcp_tools::pin(dir, self.name, crate::mcp_tools::OPENAI, &p.name, description, &spec["parameters"], args).map_err(|why| format!("{why}."))
    }

    /// The person asked on the card; why not if refused or stopped.
    fn ask(&self, p: &Pending, args: &Value, emit: &mut dyn FnMut(AgentEvent)) -> Option<String> {
        // an approval runs the whole patch: its card shows all of it
        let request_id = p.id.clone();
        let event = if p.name == "apply_patch" {
            patch::asked(request_id, args["patch"].as_str().unwrap_or_default(), self.dir)
        } else {
            let (tool, input) = shown(&p.name, args, self.dir);
            AgentEvent::Ask { request_id, tool, input, suggestions: Value::Null, why: String::new() }
        };
        // the request is the call's own: a no shows on its card
        emit(AgentEvent::AskCall { request_id: p.id.clone(), call: p.id.clone() });
        match self.card(p, event, emit) {
            Ok(a) => a.refused,
            Err(why) => Some(why),
        }
    }

    /// Shows `card`, the person's card for `p`, and waits for the answer;
    /// an actual answer, distinct from a stop or a lost connection.
    fn card(&self, p: &Pending, card: AgentEvent, emit: &mut dyn FnMut(AgentEvent)) -> Result<Answered, String> {
        // set before the card shows, so no answer comes before it; cleared
        // as the wait ends, before the card is taken back, so a late
        // answer finds no call
        self.live.set_card(Some(&p.id));
        emit(card);
        let answered = loop {
            if self.stop.load(Ordering::Relaxed) {
                self.live.set_card(None);
                emit(AgentEvent::AskWithdrawn { request_id: p.id.clone() });
                break Err("the person stopped the turn".into());
            }
            match self.answers.recv_timeout(Duration::from_millis(100)) {
                Ok(a) if a.id == p.id => break Ok(a),
                // an answer to an ask already gone
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break Err("collab ended the member".into()),
            }
        };
        self.live.set_card(None);
        answered
    }

    fn shell(&self, p: &Pending, args: &Value) -> Output {
        let Some(cmd) = args["command"].as_str() else { return error("shell refused: the call has no command.".into()) };
        let target = crate::harness::shell_target(self.data, self.name);
        if let Some(jobs) = self.jobs.filter(|_| args["run_in_background"] == true) {
            let ms = args["timeout_ms"].as_u64().unwrap_or(super::jobs::TIME).min(super::jobs::TIME_MAX);
            return match jobs.start(self.session, cmd, self.dir, target.as_deref(), Duration::from_millis(ms)) {
                // as Claude Code says it: the screen reads the job's file from it
                Ok((id, path)) => {
                    Output { text: format!("Command running in background with ID: {id}. Output is being written to: {}", path.display()), is_error: false }
                }
                Err(why) => error(format!("shell refused: {why}")),
            };
        }
        let ms = args["timeout_ms"].as_u64().unwrap_or(SHELL_TIME).min(SHELL_TIME_MAX);
        let ran = shell::run(cmd, self.dir, target.as_deref(), Duration::from_millis(ms), self.stop, |pid| {
            // a start this system cannot say is kept as 0: never proven, never killed
            let started = group::started_at(pid).unwrap_or(0);
            self.store.call_group(self.session, &p.id, i64::from(pid), started).map_err(|e| std::io::Error::other(e.to_string()))
        });
        match ran {
            Ok(r) => {
                let (head, is_error) = match r.end {
                    shell::End::Exited(Some(c)) => (format!("exit code: {c}\n"), c != 0),
                    shell::End::Exited(None) => ("exit code: none, a signal ended the command\n".into(), true),
                    shell::End::TimedOut => (format!("timed out: the command ran {ms} ms and was ended\n"), true),
                    shell::End::Stopped => ("stopped: the person stopped the turn\n".into(), true),
                };
                let mut text = head;
                text.push_str(&r.output);
                Output { text, is_error }
            }
            Err(e) => error(format!("shell failed: {e}")),
        }
    }

    fn patch(&self, args: &Value) -> Output {
        let Some(text) = args["patch"].as_str() else { return error("apply_patch refused: the call has no patch.".into()) };
        // a Move Lines call of this member cannot land in its check
        let _held = match crate::runtime::move_lines::lock(self.stop) {
            Ok(held) => held,
            Err(_) => return error("apply_patch not run: the person stopped the turn.".into()),
        };
        match patch::apply(text, self.dir) {
            Ok(said) => Output { text: said, is_error: false },
            Err(why) => error(format!("apply_patch refused: {why}")),
        }
    }
}
/// The most bytes an image file may have: its item goes again in each
/// request until a compaction.
const IMAGE_MAX: u64 = 2 << 20;

/// A command's time when the call gives none, and the most it may ask.
const SHELL_TIME: u64 = 120_000;
const SHELL_TIME_MAX: u64 = 600_000;
