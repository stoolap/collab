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

pub enum Images {
    One(String),
    Pair([Vec<u8>; 2]),
}

use super::{Call, Output, Tools, patch, shell};
use crate::mcp_tools::{OPENAI, Pinned};
use crate::rules::permit::{self, Decision};
use crate::runtime::media::image;
use crate::runtime::member::{AgentEvent, PartialCall, RecordedPatch};
use crate::store::{self, Session};

#[cfg(test)]
mod permission_tests;

pub(in crate::harness) fn browser_result(result: crate::browser::Output) -> (Output, Option<Images>) {
    let image = result.image.map(|image| {
        let (mime, data) = image.mime_and_data();
        Images::One(format!("data:{mime};base64,{data}"))
    });
    (Output { text: result.text, is_error: result.is_error }, image)
}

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
    pub(crate) quick_tasks: AtomicBool,
    pub mode: std::sync::Mutex<Option<String>>,
    /// The effort collab set last (the inner none: the default), which the
    /// next request of a running turn reads; none: the turn's.
    pub(crate) effort: std::sync::Mutex<Option<Option<String>>>,
    pub(crate) moves: std::sync::Arc<crate::runtime::move_lines::State>,
    pub(crate) forward: std::sync::Arc<crate::runtime::forward::State>,
    /// The id of the card a call waits on now (`Runner::card`): its answer
    /// goes to the call even when the provider's id looks like a plan's
    /// (`PLAN_ASK`). One at most: only the thread that owns the answers'
    /// Receiver, which is not Sync, waits on it, one call after another.
    pub card: std::sync::Mutex<Option<String>>,
    /// Its background jobs, which its turns start and collab's thread
    /// stops (the card's Stop, the member's end); set once as it starts.
    pub jobs: std::sync::OnceLock<super::jobs::Jobs>,
    /// The person's Steer messages for the running turn.
    pub(crate) steer: std::sync::Mutex<Steer>,
    /// A Steer message asks the running command to move to the
    /// background.
    pub(crate) hand: AtomicBool,
}

/// The Steer messages of a running turn (`Live::steer`).
#[derive(Default)]
pub(crate) struct Steer {
    /// A foreground command runs that a message moves to the background.
    open: bool,
    /// The messages the turn has not kept yet: (post, text).
    waiting: Vec<(i64, String)>,
    /// A move failed: the turn ends, and its messages go as any other.
    failed: bool,
}

/// What a call reads that the turn did not run because a Steer message
/// waits.
pub fn steered_out(name: &str) -> String {
    format!("{name} not run: the person sent a message before the call. Call it again if you still need it.")
}

impl Live {
    fn steer_state(&self) -> std::sync::MutexGuard<'_, Steer> {
        self.steer.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Takes the person's message `post` into the running turn: true if a
    /// command runs that it moves to the background, or messages wait
    /// already; false and nothing kept otherwise.
    pub fn steer(&self, post: i64, text: &str) -> bool {
        let mut s = self.steer_state();
        if s.failed || !(s.open || !s.waiting.is_empty()) {
            return false;
        }
        if s.open {
            self.hand.store(true, Ordering::SeqCst);
        }
        s.waiting.push((post, text.to_owned()));
        true
    }

    /// A foreground command that a message may move runs (true) or ended.
    fn steer_open(&self, open: bool) {
        let mut s = self.steer_state();
        s.open = open;
        if open {
            self.hand.store(false, Ordering::SeqCst);
        }
    }

    fn steer_failed(&self) {
        self.steer_state().failed = true;
    }

    /// Whether a Steer message waits: the turn runs no other call.
    pub fn steered(&self) -> bool {
        !self.steer_state().waiting.is_empty()
    }

    /// Whether a move failed: the turn ends.
    pub fn steer_broke(&self) -> bool {
        self.steer_state().failed
    }

    /// The Steer messages waiting, taken for the turn to keep.
    pub fn steer_take(&self) -> Vec<(i64, String)> {
        std::mem::take(&mut self.steer_state().waiting)
    }

    /// Messages a turn took and could not keep: they wait again, first.
    pub fn steer_put_back(&self, mut taken: Vec<(i64, String)>) {
        let mut s = self.steer_state();
        taken.append(&mut s.waiting);
        s.waiting = taken;
    }

    /// The events that go before `e`: as a turn ends (`TurnEnd`), those of
    /// the Steer messages it did not keep, each cancelled after the
    /// person's /stop (`stop`), else returned to its queue.
    pub fn steer_before(&self, e: &AgentEvent, stop: &AtomicBool) -> Vec<AgentEvent> {
        if !matches!(e, AgentEvent::TurnEnd { .. }) {
            return Vec::new();
        }
        let stopped = stop.load(Ordering::SeqCst);
        let mut s = self.steer_state();
        s.failed = false;
        s.waiting.drain(..).map(|(post, _)| if stopped { AgentEvent::SteerCancelled(post) } else { AgentEvent::SteerReturned(post) }).collect()
    }
}

/// The user item of the Steer messages `steered`, as its turn keeps it.
pub fn steer_text(steered: &[(i64, String)]) -> String {
    steered.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("\n\n")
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

    /// Its effort now: the one set last, else `fallback`, the turn's.
    pub(crate) fn effort(&self, fallback: Option<&str>) -> Option<String> {
        let set = self.effort.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        set.clone().unwrap_or_else(|| fallback.map(str::to_owned))
    }

    pub(crate) fn set_effort(&self, effort: Option<&str>) {
        *self.effort.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(effort.map(str::to_owned));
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
    /// Its provider, as a turn names it (`Kind::provider`): its refusals
    /// are kept under it.
    pub provider: &'static str,
    /// Its session: the calls' key.
    pub session: &'a str,
    pub dir: &'a Path,
    /// collab's data: the group's rules.
    pub data: &'a Path,
    pub store: &'a Session,
    pub tools: &'a mut dyn Tools,
    /// Why view_image refuses in this session, if it does.
    pub no_images: Option<&'a str>,
    pub browser_sites: bool,
    /// The person's MCP server settings (settings_paths::mcp_directory): none,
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
    matches!(name, "query" | "view_image" | "compare_shots") || (name == "read" && before.is_some())
}

/// The output of call `name` that started and has no result: it is not
/// run again, and it says how to check its effect.
pub fn unknown(name: &str) -> String {
    if name == "read" {
        return "The read position may have moved. Use query to check recent messages.".into();
    }
    let check = match name {
        "post" => "Query your last messages before you post again. Do not repeat a post that had `to`: tell the person.",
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
        "view_image" => (name.into(), serde_json::json!({ "file_path": args["path"] })),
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
pub(crate) fn shown_name(name: &str, call: &PartialCall) -> String {
    match name {
        "shell" => "Bash".into(),
        "apply_patch" => call.patch_tool().unwrap_or("Edit").into(),
        "view_image" => name.into(),
        name if name.starts_with("mcp__") => name.into(),
        _ => crate::harness::mcp("collab", name, Value::Null).0,
    }
}

impl Runner<'_> {
    /// Call `p`, its use and result told: a command or patch through
    /// `permit` and `calls`, an image read, any other tool collab's. With
    /// the image's data URL, which only the request carries.
    pub fn run(&mut self, p: &Pending, mode: &str, emit: &mut dyn FnMut(AgentEvent)) -> (Output, Option<Images>) {
        self.run_with_args(p, mode, emit, |_, _| {})
    }

    /// Prepare parsed arguments for display and execution, not replay.
    pub fn run_with_args(
        &mut self,
        p: &Pending,
        mode: &str,
        emit: &mut dyn FnMut(AgentEvent),
        prepare: impl FnOnce(&str, &mut Value),
    ) -> (Output, Option<Images>) {
        let mut args: Value = match serde_json::from_str(if p.args.is_empty() { "{}" } else { &p.args }) {
            Ok(v) => v,
            Err(e) => return (error(format!("{} refused: the arguments are not JSON: {e}", p.name)), None),
        };
        prepare(&p.name, &mut args);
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
            "browser" => self.browser(p, &args, mode),
            "compare_shots" => match self.tools.compare_shots(&args, self.dir, mode, self.provider, self.stop) {
                Ok(result) => (Output { text: result.text, is_error: false }, result.previews.filter(|_| self.no_images.is_none()).map(Images::Pair)),
                Err(why) => (error(format!("compare_shots refused: {why}")), None),
            },
            "view_image" => match self.no_images {
                Some(why) => (error(format!("view_image refused: {why}.")), None),
                None => match image::view(
                    args["path"].as_str().unwrap_or_default(),
                    self.dir,
                    self.data,
                    image::IMAGE_MAX,
                    &|| self.stop.load(Ordering::Relaxed),
                    &mut |at, inside| {
                        // the group's Read rules, by the path given and by
                        // its real path, as Read refuses it
                        let rule = |path: &Value| {
                            crate::rules::denied(self.data, Some(self.name), "Read", &serde_json::json!({ "file_path": path }), self.dir, true, false)
                        };
                        if let Some(denial) = rule(&args["path"]).or_else(|| rule(&serde_json::json!(at))) {
                            denial.keep(self.data, self.name, self.provider, "view_image", &args);
                            return Err(format!("collab's rule: {}", denial.reason));
                        }
                        if inside {
                            return Ok(());
                        }
                        // one outside, as a person's attachment: as the mode
                        // says, the card showing its real path
                        let real = serde_json::json!({ "path": at });
                        match permit::decide(self.data, (self.name, self.provider), self.dir, mode, "view_image", &real) {
                            Decision::Allow => Ok(()),
                            Decision::Deny(why) => Err(why),
                            Decision::Ask => self.ask(p, &real, emit).map_or(Ok(()), Err),
                        }
                    },
                ) {
                    Ok((said, url)) => (Output { text: said, is_error: false }, Some(Images::One(url))),
                    Err(why) => (error(format!("view_image refused: {why}")), None),
                },
            },
            _ => (self.call(p, &args, mode, pinned, emit), None),
        };
        emit(AgentEvent::ToolResult { id: p.id.clone(), is_error: out.is_error, text: out.text.clone() });
        (out, image)
    }

    fn browser(&self, p: &Pending, args: &Value, mode: &str) -> (Output, Option<Images>) {
        if let Some(why) = self.no_images.filter(|_| crate::browser::shot_count(args) != 0) {
            return (error(format!("Shot refused: {why}. No step ran.")), None);
        }
        if self.live.mode(mode) == "plan"
            && let Some(why) = crate::rules::browser_plan_refusal(args)
        {
            return (error(why.into()), None);
        }
        self.tools.browser(&Call { session: self.session, id: &p.id, name: &p.name, args }, self.stop, self.browser_sites)
    }

    /// `pinned`: an MCP call's pin, or why it has none; none for any other.
    fn call(&mut self, p: &Pending, args: &Value, mode: &str, pinned: Option<Result<Pinned, String>>, emit: &mut dyn FnMut(AgentEvent)) -> Output {
        let patch_call = p.name == "apply_patch";
        let multi_patch = patch_call && args["patch"].as_str().is_some_and(patch::multiple);
        let record_patch = |emit: &mut dyn FnMut(AgentEvent), patch| emit(AgentEvent::PatchRecorded { id: p.id.clone(), patch });
        let uncertain_patch = |emit: &mut dyn FnMut(AgentEvent)| {
            if multi_patch {
                record_patch(emit, RecordedPatch { uncertain: true, ..Default::default() });
            }
        };
        match self.store.call_of(self.session, &p.id) {
            Ok(Some(store::Call::Done { text, is_error })) => {
                uncertain_patch(emit);
                return Output { text, is_error };
            }
            Ok(Some(store::Call::Started(_))) => {
                uncertain_patch(emit);
                return error(unknown(&p.name));
            }
            Ok(None) => {}
            Err(e) => return error(format!("{} not run: collab cannot read its calls: {e}", p.name)),
        }
        if let Some(pinned) = pinned {
            return self.mcp(p, args, mode, pinned, emit);
        }
        if p.name == "job_status" {
            let id = args["id"].as_str().unwrap_or_default();
            let lines = args.get("lines").map(|n| n.as_u64().unwrap_or(0));
            return match self.jobs.map(|jobs| jobs.status(id, lines, self.stop)) {
                Some(Ok(text)) => Output { text, is_error: false },
                Some(Err(why)) => error(format!("job_status refused: {why}")),
                None => error("job_status refused: this session runs no background jobs.".into()),
            };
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
        let collab = p.name != "shell" && !patch_call;
        // they change nothing: run again, not kept
        if collab && unkept(&p.name, args["before"].as_i64()) {
            return self.tools.call(&Call { session: self.session, id: &p.id, name: &p.name, args }, self.stop);
        }
        // Use the same member values at approval and spawn, even if the
        // person's configuration changes while the approval card is open.
        let shell_vars = (p.name == "shell").then(|| {
            let mut vars = crate::harness::vars_in(self.data, self.name);
            vars.extend(crate::runtime::runs::vars(self.data, &vars));
            vars
        });
        let target = shell_vars
            .as_ref()
            .and_then(|vars| crate::harness::member_target(self.data, self.name, vars, std::env::var_os(crate::harness::TARGET_VAR).is_some()));
        let shell_env = shell_vars.as_deref().map(|vars| shell::Env { member: Some(self.name), target: target.as_deref(), vars });
        let mut approved = false;
        if !collab || p.name == "move_lines" {
            let refuse = |why, emit: &mut dyn FnMut(AgentEvent)| {
                if patch_call {
                    record_patch(emit, RecordedPatch::default());
                }
                error(format!("{} refused: {why}", p.name))
            };
            let var = |key: &str| shell_env.and_then(|env| env.var(key));
            let lookup = shell_env.is_some().then_some(&var as &dyn Fn(&str) -> Option<String>);
            match permit::decide_with(self.data, (self.name, self.provider), self.dir, mode, &p.name, args, lookup) {
                Decision::Allow => {}
                Decision::Deny(why) => return refuse(why, emit),
                Decision::Ask => {
                    if let Some(why) = self.ask(p, args, emit) {
                        return refuse(why, emit);
                    }
                    approved = true;
                }
            }
        }
        if p.name == "move_lines" {
            match permit::decide(self.data, (self.name, self.provider), self.dir, &self.live.mode(mode), &p.name, args) {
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
        uncertain_patch(emit);
        let mut record = None;
        let out = match &*p.name {
            "shell" => self.shell(p, args, shell_env.unwrap_or_default()),
            "apply_patch" => self.patch(args, &mut record),
            _ => self.tools.call(&Call { session: self.session, id: &p.id, name: &p.name, args }, self.stop),
        };
        let done = self.store.call_done(self.session, &p.id, &out.text, out.is_error);
        // a resume gives the model the kept result: what it read is read
        self.tools.kept(done.is_ok());
        // An empty record is not a proposed patch: no file change survived.
        if let Some(patch) = record.or_else(|| (multi_patch || patch_call && out.is_error).then(RecordedPatch::default)) {
            record_patch(emit, patch);
        }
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
        if let Decision::Deny(why) = permit::decide(self.data, (self.name, self.provider), self.dir, mode, &p.name, args) {
            return refused(&why);
        }
        let pinned = match pinned {
            Ok(pinned) => pinned,
            Err(why) => return refused(&why),
        };
        let record =
            crate::mcp_tools::Record { pool: &self.live.forward.pool, store: self.store, session: self.session, id: &p.id, full: &p.name, scope: &p.name };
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

    fn shell(&self, p: &Pending, args: &Value, env: shell::Env<'_>) -> Output {
        let Some(cmd) = args["command"].as_str() else { return error("shell refused: the call has no command.".into()) };
        if let Some(jobs) = self.jobs.filter(|_| args["run_in_background"] == true) {
            let ms = args["timeout_ms"].as_u64().unwrap_or(super::jobs::TIME).min(super::jobs::TIME_MAX);
            return match jobs.start(cmd, self.dir, env, Duration::from_millis(ms), self.stop) {
                Ok((id, path)) => Output { text: super::jobs::running(&id, &path), is_error: false },
                Err(why) => error(format!("shell refused: {why}")),
            };
        }
        let ms = args["timeout_ms"].as_u64().unwrap_or(SHELL_TIME).min(SHELL_TIME_MAX);
        // a Steer message moves it to the background, where the member has
        // jobs, even in a session whose tools offer none
        let jobs = self.live.jobs.get();
        let moving = jobs.map(|jobs| shell::Move { asked: &self.live.hand, open: jobs.open() });
        let since = std::time::Instant::now();
        self.live.steer_open(moving.is_some());
        let ran = shell::run_moving(cmd, self.dir, env, Duration::from_millis(ms), self.stop, moving, |pid| {
            // a start this system cannot say is kept as 0: never proven, never killed
            let started = crate::platform::proc::started_at(pid).unwrap_or(0);
            self.store.call_group(self.session, &p.id, i64::from(pid), started).map_err(|e| std::io::Error::other(e.to_string()))
        });
        self.live.steer_open(false);
        match ran {
            Ok(shell::Ran { held: Some(held), .. }) => {
                let Some(jobs) = jobs else { return error("shell failed: the command moved to no background job".into()) };
                // a job's time, counted from the command's start
                let limit = args["timeout_ms"].as_u64().unwrap_or(0).clamp(super::jobs::TIME, super::jobs::TIME_MAX);
                match jobs.adopt(&p.id, cmd, held, since, Duration::from_millis(limit), self.stop) {
                    Ok((id, path)) => Output { text: super::jobs::moved(&id, &path), is_error: false },
                    Err((why, held)) => {
                        self.live.steer_failed();
                        let output = shell::end(held).unwrap_or_else(|e| format!("[collab cannot read the output: {e}]"));
                        error(format!("stopped: collab could not move the command to the background: {why}\n{output}"))
                    }
                }
            }
            Ok(r) => {
                let (head, is_error) = match r.end {
                    shell::End::Exited(Some(c)) => (format!("exit code: {c}\n"), c != 0),
                    shell::End::Exited(None) => ("exit code: none, a signal ended the command\n".into(), true),
                    shell::End::TimedOut => (format!("timed out: the command ran {ms} ms and was ended\n"), true),
                    shell::End::Stopped | shell::End::Handed => ("stopped: the person stopped the turn\n".into(), true),
                };
                let mut text = head;
                text.push_str(&r.output);
                Output { text, is_error }
            }
            Err(e) => error(format!("shell failed: {e}")),
        }
    }

    fn patch(&self, args: &Value, record: &mut Option<RecordedPatch>) -> Output {
        let Some(text) = args["patch"].as_str() else { return error("apply_patch refused: the call has no patch.".into()) };
        // a Move Lines call of this member cannot land in its check
        match self.live.moves.edit(self.dir, self.stop, || patch::apply_with_record(text, self.dir, record)) {
            Ok(Ok(said)) => Output { text: said, is_error: false },
            Ok(Err(why)) => error(format!("apply_patch refused: {why}")),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => error("apply_patch not run: the person stopped the turn.".into()),
            Err(e) => error(format!("apply_patch refused: {e}")),
        }
    }
}
/// A command's time when the call gives none, and the most it may ask.
const SHELL_TIME: u64 = 120_000;
const SHELL_TIME_MAX: u64 = 600_000;
