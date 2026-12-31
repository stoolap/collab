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

use std::fmt::Write as _;
use std::io::{self, Write};
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Answer, Harness, Turn, read};
use crate::runtime::forward;
use crate::runtime::member::AgentEvent;
use crate::runtime::move_lines;

pub(crate) mod address;
mod auth;
mod events;
mod first_turn;
pub(crate) mod instructions;
mod launch;
pub(crate) mod session_env;
pub(crate) mod sessions;
mod side;
mod steer;
mod tasks;

#[cfg(test)]
pub(crate) use auth::login;
#[cfg(all(test, unix))]
pub(crate) use auth::probe;
pub use auth::{ClaudeStatus, probe_claude};
pub(crate) use auth::{claude_auth, signed};
pub(crate) use events::mcp_ask;
use events::nothing_ran;
#[cfg(test)]
pub(crate) use events::{events, member_events, process_events};
pub use first_turn::{FirstDelivery, FirstTurn};
#[cfg(test)]
pub(crate) use launch::{FAKE_EXECUTABLE, NO_CONNECTORS, TOOLS, brief, command, member, resume_args, tools};
pub(crate) use launch::{has_older_tools, start_task, trust_sources_stoppable};
pub use launch::{start, trust_sources};
pub use side::btw_result;
#[cfg(test)]
pub(crate) use side::side_answer;
use side::{btw, recap};

const SKILL_INVENTORY: &str = "collab-skill-inventory";

// A child can close stdout immediately before its normal exit. Do not wait
// for a child that closed the stream but kept running past this grace.
const EXIT_GRACE: Duration = Duration::from_millis(250);

fn finish_output(child: &Mutex<Child>, gone: &AtomicBool, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        {
            let mut child = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(child.try_wait(), Ok(Some(_))) {
                gone.store(true, Ordering::Relaxed);
                return false;
            }
            if Instant::now() >= deadline {
                crate::platform::proc::kill_tree(&mut child);
                gone.store(true, Ordering::Relaxed);
                return true;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// The models with a fast mode in Claude Code, for a refusal before a turn:
/// https://code.claude.com/docs/en/fast-mode, read December 23, 2026.
/// Claude Code takes the setting on any other and answers at the standard
/// speed, so a turn's own `fast_mode_state` has the last word.
const FAST_MODELS: [&str; 3] = ["claude-fable-5-2", "claude-opus-5-5", "claude-opus-5"];

/// `Features::speed`.
fn speed(model: &str, speed: super::Speed, api: bool, context: u64) -> Result<String, super::NoSpeed> {
    if speed == super::Speed::Ultrafast {
        return Err(super::NoSpeed::No("Claude Code has no ultrafast mode. Use /fast.".into()));
    }
    // a window's or a dated name of the model: "[1m]", "-20261001"
    let same =
        |rest: &str| rest.is_empty() || rest.starts_with('[') || rest.strip_prefix('-').is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()));
    if !FAST_MODELS.iter().any(|known| model.strip_prefix(known).is_some_and(same)) {
        return Err(super::NoSpeed::No(format!("{model} has no fast mode in Claude Code. Switch to fable with /model first.")));
    }
    let mut cost =
        if api { "fast turns are billed at the fast price" } else { "on a Claude plan, fast turns are billed to usage credits, not the plan" }.to_owned();
    // cut as the member's card cuts it, so both say one number
    let _ = match context {
        0 => write!(cost, ", and any context it has is written to the cache again at the fast price"),
        1..1000 => write!(cost, ", and about {context} tokens of context are written to the cache again at the fast price"),
        _ => write!(cost, ", and about {}K tokens of context are written to the cache again at the fast price", context / 1000),
    };
    Ok(cost)
}

/// The first version of each model family that keeps the prompt cache when
/// the effort changes in a conversation:
/// https://platform.claude.com/docs/en/build-with-claude/effort-per-message,
/// read December 23, 2026.
const EFFORT_KEEPS_CACHE: [(&str, (u32, u32)); 4] = [("fable", (5, 1)), ("opus", (5, 5)), ("sonnet", (5, 5)), ("haiku", (5, 5))];

/// `Features::effort_change`: by the family and the version in the name
/// ("claude-opus-5-6[1m]"). A name with no version it knows does not.
fn effort_keeps_cache(model: &str) -> bool {
    let mut parts = model.split('[').next().unwrap_or_default().split('-');
    let (Some("claude"), Some(family)) = (parts.next(), parts.next()) else { return false };
    // a date is no version: "claude-opus-5-20250101"
    let mut number = || parts.next().filter(|p| p.len() <= 2).and_then(|p| p.parse().ok());
    let Some(major) = number() else { return false };
    let version = (major, number().unwrap_or(0));
    EFFORT_KEEPS_CACHE.iter().any(|&(f, from)| f == family && version >= from)
}

pub(super) const FEATURES: super::Features = super::Features {
    prefix: "anthropic/",
    icon: "provider:anthropic",
    models: &["opus", "sonnet", "haiku", "fable"],
    listed: None,
    versions: &[("opus", "claude-opus-5-6"), ("sonnet", "claude-sonnet-5-6"), ("haiku", "claude-haiku-5-5"), ("fable", "claude-fable-5-2")],
    bare_aliases: true,
    diff_by_command: false,
    auto_compact: true,
    plan_price: None,
    plan_mode_tool: false,
    context: true,
    context_total_only: None,
    rewind: true,
    jobs: true,
    steer_jobs: true,
    suggestions: true,
    side_chat: Some(&super::SideChat { prepare: btw }),
    recap: Some(recap),
    records_requests: false,
    idle_compaction: true,
    plan_marker: None,
    mode: None,
    bare_model: false,
    prompt_attested: true,
    stop_ends_start: false,
    trust_blocks_start: false,
    lost_session: Some("No conversation found"),
    mcp_news: super::McpNews::OnInit,
    move_lines_asks: true,
    always_allow: true,
    billing: super::Billing::Login,
    turn_tokens: false,
    turns_usage: false,
    efforts: None,
    default_effort: None,
    speed: Some(speed),
    effort_change: Some(|model, _| if effort_keeps_cache(model) { super::EffortChange::KeepsCache } else { super::EffortChange::LosesCache }),
    catalog_ids: false,
};

/// The /compact collab sends, with what its summary keeps: what is lost is
/// read again after it, at a cost. An earlier user message stays out: the
/// group's messages table keeps it, and a summary that repeats each one
/// grows at each compaction.
const COMPACT: &str = "/compact List the tasks you own or review with their IDs, titles, and states. \
Name your branch and its unmerged work. List review findings that are not fixed. \
Give each group decision, each standing decision and each limit that the user set one line with its message ID. \
List the files and line ranges you worked on. List the scratch directories and result or measurement files you created and still need. \
Give each absolute path with one line on what it holds. List the questions that you asked and that have no answer, by message ID. \
Drop tool output you already used. \
In the user messages section, list only the messages that came after the previous summary, if there is one. \
Collab's messages table keeps each earlier message, and read with before shows it. \
Do not copy a message from collab: name only what it asked of you.";

/// Local approval notices for a Claude Code process.
struct McpNotice {
    dir: std::path::PathBuf,
    ix: usize,
    tx: Sender<(usize, AgentEvent)>,
}

/// A Claude Code member's running process.
pub struct Claude {
    child: Arc<Mutex<Child>>,
    /// Closed first as it is killed.
    stdin: Option<Arc<Writer>>,
    /// The member's name: its Move Lines answers are kept as its own.
    name: String,
    quick_tasks: bool,
    first: Option<(String, BeforeFirstWrite)>,
    instructions: Option<Arc<Mutex<instructions::State>>>,
    moves: Arc<move_lines::State>,
    forward: Arc<forward::State>,
    /// Set as the process is stopped, killed or dropped: its login check
    /// ends, and an answer of it still queued changes nothing.
    ended: Arc<AtomicBool>,
    /// Set as it is killed or dropped: a /stop's late kill leaves its pid.
    gone: Arc<AtomicBool>,
    stop: Arc<Mutex<StopTurn>>,
    /// How long a /stop waits for the turn to finish.
    grace: Duration,
    /// Local approval notices, never provider permissions.
    mcp: Option<McpNotice>,
}

const STOP_GRACE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct StopTurn {
    generation: u64,
    active: bool,
    waiter: Option<Sender<StopSignal>>,
    forced: Option<String>,
    steer: steer::State,
}

enum StopSignal {
    Ended,
    WriteFailed,
}

impl StopTurn {
    fn end(&mut self) {
        self.active = false;
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.send(StopSignal::Ended);
        }
    }

    fn waits_for(&self, generation: u64) -> bool {
        self.generation == generation && self.waiter.is_some()
    }
}

fn force_stop(child: &Mutex<Child>, gone: &AtomicBool, stop: &Mutex<StopTurn>, generation: u64, reason: &str) {
    let mut child = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut stop = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !stop.waits_for(generation) || gone.load(Ordering::Relaxed) || matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    stop.forced = Some(super::output_error(reason));
    stop.end();
    drop(stop);
    // The stdout reader reaps the child and reports the notice before Exited.
    crate::platform::proc::kill_tree_of(child.id());
    let _ = child.kill();
}

/// What follows a line's write, told whether it was written.
type After = Box<dyn FnOnce(bool) + Send>;
/// Store the write attempt and prefix the ordinary wake with the task record.
pub type BeforeFirstWrite = Box<dyn FnOnce(&str) -> io::Result<String> + Send>;
type Line = (Payload, Option<After>, Option<crate::runtime::hub::QuestionWake>);

enum Payload {
    Bytes(Vec<u8>),
    Instructions(Box<InstructionLine>),
}

/// Keep the extra wake state out of the queue's ordinary line slots.
struct InstructionLine {
    line: Value,
    state: Arc<Mutex<instructions::State>>,
    stop: Arc<Mutex<StopTurn>>,
}

/// Claude Code's stdin, written on a thread of its own and in order: a
/// process that reads no more input holds no screen.
struct Writer {
    lines: Sender<Line>,
    /// A write failed: the process reads no more, and no later line goes.
    broken: Arc<AtomicBool>,
}

impl Writer {
    fn new(mut stdin: ChildStdin) -> io::Result<Writer> {
        let (lines, queued) = std::sync::mpsc::channel::<Line>();
        let broken = Arc::new(AtomicBool::new(false));
        let failed = broken.clone();
        spawn_io("claude stdin".into(), move || {
            for (line, after, wake) in queued {
                let mut write = |line: Vec<u8>| {
                    let mut write = || stdin.write_all(&line).and_then(|()| stdin.flush());
                    match &wake {
                        Some(wake) => wake.write_local(write),
                        None => write(),
                    }
                    .is_ok()
                };
                let wrote = !failed.load(Ordering::Relaxed)
                    && match line {
                        Payload::Bytes(line) => write(line),
                        Payload::Instructions(instructions) => {
                            let InstructionLine { mut line, state, stop } = *instructions;
                            let interrupted = || stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).waiter.is_some();
                            let pending =
                                state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).prepare(&mut line, &interrupted).unwrap_or_else(|e| {
                                    crate::log!("collab: cannot inspect project instructions: {e}");
                                    None
                                });
                            let wrote = line_bytes(&line).is_ok_and(write);
                            if wrote && let Some(pending) = pending {
                                state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).written(pending);
                            }
                            wrote
                        }
                    };
                if !wrote && wake.is_some() {
                    // The UI is waiting for a turn; EOF lets it end a wake
                    // that never reached the program.
                    failed.store(true, Ordering::Relaxed);
                    break;
                }
                failed.fetch_or(!wrote, Ordering::Relaxed);
                if let Some(after) = after {
                    after(wrote);
                }
            }
        })?;
        Ok(Writer { lines, broken })
    }

    fn queue(&self, msg: &Value, after: Option<After>, wake: Option<crate::runtime::hub::QuestionWake>) -> io::Result<()> {
        self.queue_payload(Payload::Bytes(line_bytes(msg)?), after, wake)
    }

    fn queue_payload(&self, payload: Payload, after: Option<After>, wake: Option<crate::runtime::hub::QuestionWake>) -> io::Result<()> {
        if self.broken.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "Claude Code reads no more input"));
        }
        self.lines.send((payload, after, wake)).map_err(|_| io::Error::other("not running"))
    }
}

fn line_bytes(msg: &Value) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    Ok(line)
}

#[cfg(test)]
thread_local! {
    static FAIL_IO_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn spawn_io(name: String, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    #[cfg(test)]
    if FAIL_IO_SPAWN.take() {
        return Err(io::Error::other("fake thread creation error"));
    }
    crate::platform::log::spawn(thread::Builder::new().name(name), work).map(drop)
}

impl Claude {
    pub fn new(child: Child, stdin: ChildStdin, name: &str) -> io::Result<Claude> {
        Self::with_state(child, stdin, name, Arc::default(), Arc::default())
    }

    pub(crate) fn with_state(
        mut child: Child,
        stdin: ChildStdin,
        name: &str,
        moves: Arc<move_lines::State>,
        forward: Arc<forward::State>,
    ) -> io::Result<Claude> {
        let writer = Writer::new(stdin).inspect_err(|_| crate::platform::proc::kill_tree(&mut child))?;
        Ok(Claude {
            child: Arc::new(Mutex::new(child)),
            stdin: Some(Arc::new(writer)),
            name: name.to_owned(),
            quick_tasks: false,
            moves,
            forward,
            ended: Arc::default(),
            gone: Arc::default(),
            stop: Arc::default(),
            grace: STOP_GRACE,
            mcp: None,
            first: None,
            instructions: None,
        })
    }

    fn listen(
        &mut self,
        stdout: impl io::Read + Send + 'static,
        ix: usize,
        tx: Sender<(usize, AgentEvent)>,
        mut parse: impl FnMut(Value) -> Vec<AgentEvent> + Send + 'static,
    ) -> io::Result<()> {
        let (child, ended, gone, stop) = (self.child.clone(), self.ended.clone(), self.gone.clone(), self.stop.clone());
        let writer = self.stdin.as_ref().map(Arc::downgrade);
        let instructions = self.instructions.clone();
        spawn_io(format!("read-{}", self.name), move || {
            // Cancel before the UI can send the next turn.
            let turn_ended = || {
                let mut stop = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                stop.end();
                if stop.steer.continues() {
                    stop.generation += 1;
                    stop.active = true;
                }
            };
            let result = read(
                stdout,
                ix,
                tx.clone(),
                |m| {
                    let kind = m.get("type").and_then(Value::as_str);
                    let tools = matches!(kind, Some("assistant" | "user"));
                    let lifecycle = match kind {
                        Some("system") => matches!(m.get("subtype").and_then(Value::as_str), Some("init" | "task_started" | "background_tasks_changed")),
                        Some("user") => m.get("isReplay").and_then(Value::as_bool) == Some(true),
                        Some("command_lifecycle" | "control_request" | "control_cancel_request" | "control_response" | "result") => true,
                        _ => false,
                    };
                    let mut events = Vec::new();
                    let mut stop_again = false;
                    if lifecycle {
                        if kind == Some("result") && nothing_ran(&m) {
                            return Vec::new();
                        }
                        let mut stop = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        let change = stop.steer.observe(&m);
                        for line in change.writes {
                            if let Some(writer) = writer.as_ref().and_then(std::sync::Weak::upgrade)
                                && let Err(e) = writer.queue(&line, None, None)
                            {
                                events.push(AgentEvent::Notice(format!("Claude Code could not receive Steer: {e}")));
                            }
                        }
                        events.extend(change.taken.into_iter().map(AgentEvent::SteerTaken));
                        events.extend(change.cancelled.into_iter().map(AgentEvent::SteerCancelled));
                        stop_again = change.stop_again;
                        if change.refused {
                            events.push(AgentEvent::SteerRefused(stop.generation));
                        }
                        if change.drained && kind != Some("result") {
                            stop.end();
                            events.push(AgentEvent::SteerDrained);
                        }
                        if kind == Some("result") && stop.steer.continues() {
                            events.push(AgentEvent::SteerContinues);
                        }
                    }
                    let parsed = parse(m);
                    if let Some(state) = &instructions {
                        for event in &parsed {
                            match event {
                                AgentEvent::Session(id) => state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).session(id),
                                AgentEvent::Compacted { .. } => state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).compacted(),
                                _ => {}
                            }
                        }
                    }
                    if tools {
                        for event in &parsed {
                            match event {
                                AgentEvent::ToolUse { id, name, input }
                                    if name == "Bash" && input.get("run_in_background").and_then(Value::as_bool) != Some(true) =>
                                {
                                    stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).steer.bash_started(id);
                                }
                                AgentEvent::ToolResult { id, .. } => {
                                    stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).steer.bash_finished(id);
                                }
                                _ => {}
                            }
                        }
                    }
                    if events.is_empty() {
                        events = parsed;
                    } else {
                        events.extend(parsed);
                    }
                    if stop_again {
                        events.push(AgentEvent::SteerStopAgain);
                    }
                    events
                },
                turn_ended,
            );
            stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).end();
            ended.store(true, Ordering::Relaxed);
            let forced = finish_output(&child, &gone, if result.is_ok() { EXIT_GRACE } else { Duration::ZERO });
            let failure = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).forced.take();
            let notice = failure
                .or_else(|| result.err().map(super::output_error))
                .or_else(|| forced.then(|| super::output_error("Claude Code closed its output without exiting.")));
            if let Some(notice) = notice {
                let _ = tx.send((ix, AgentEvent::Notice(notice)));
            }
            let _ = tx.send((ix, AgentEvent::Exited));
        })
        .inspect_err(|_| self.kill())
    }

    fn write(&self, msg: &Value) -> io::Result<()> {
        self.queue(msg, None)
    }

    fn send_user(&mut self, text: &str, wake: Option<crate::runtime::hub::QuestionWake>) -> io::Result<()> {
        let send = |this: &Self, line| {
            let mut stop = this.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if stop.forced.is_some() || this.gone.load(Ordering::Relaxed) {
                return Err(io::Error::other("not running"));
            }
            if text != COMPACT
                && let Some(state) = &this.instructions
            {
                let Some(stdin) = &this.stdin else { return Err(io::Error::other("not running")) };
                let instructions = InstructionLine { line, state: state.clone(), stop: this.stop.clone() };
                stdin.queue_payload(Payload::Instructions(Box::new(instructions)), None, wake)?;
            } else {
                this.queue_line(&line, None, wake)?;
            }
            stop.end();
            stop.generation += 1;
            stop.active = true;
            Ok(())
        };
        if let Some((uuid, before_write)) = self.first.take() {
            // Once the app enters `writing`, even a failed queue cannot
            // make the record safe to send again as an ordinary wake.
            let text = if self.gone.load(Ordering::Relaxed) { Err(io::Error::other("not running")) } else { before_write(text) };
            return text
                .and_then(|text| {
                    let mut line = user(&text);
                    line["uuid"] = json!(uuid);
                    send(self, line)
                })
                .inspect_err(|_| self.kill());
        }
        send(self, user(text))
    }

    /// Queues `msg`; `after` runs once its write ends. Err when the process
    /// is killed or a write before failed.
    fn queue(&self, msg: &Value, after: Option<After>) -> io::Result<()> {
        self.queue_line(msg, after, None)
    }

    fn queue_line(&self, msg: &Value, after: Option<After>, wake: Option<crate::runtime::hub::QuestionWake>) -> io::Result<()> {
        let Some(stdin) = &self.stdin else { return Err(io::Error::other("not running")) };
        stdin.queue(msg, after, wake)
    }

    fn interrupt_turn(&mut self, steer_fallback: Option<u64>) -> io::Result<bool> {
        if self.stdin.is_none() {
            return Err(io::Error::other("not running"));
        }
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if steer_fallback.is_some_and(|generation| generation != stop.generation || !stop.steer.fallback_pending()) {
            return Ok(false);
        }
        let cancel_queued = steer_fallback.is_none() && stop.steer.stop();
        self.ended.store(true, Ordering::Relaxed);
        crate::runtime::grant::revoke(&self.moves, &self.forward, &self.name);
        if !stop.active || stop.waiter.is_some() {
            return Ok(false);
        }
        let deadline = Instant::now() + self.grace;
        let generation = stop.generation;
        let (signal, wait) = std::sync::mpsc::channel();
        let (child, gone, state) = (self.child.clone(), self.gone.clone(), self.stop.clone());
        thread::Builder::new().name("claude stop".into()).spawn(move || {
            use std::sync::mpsc::RecvTimeoutError;
            match wait.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(StopSignal::Ended) | Err(RecvTimeoutError::Disconnected) => {}
                Ok(StopSignal::WriteFailed) => force_stop(&child, &gone, &state, generation, "Claude Code could not receive /stop."),
                Err(RecvTimeoutError::Timeout) => {
                    let reason = format!("Claude Code did not stop within {} s of /stop.", STOP_GRACE.as_secs());
                    force_stop(&child, &gone, &state, generation, &reason);
                }
            }
        })?;
        stop.waiter = Some(signal.clone());
        let failed = signal.clone();
        let mut request = interrupt();
        if let Some(generation) = steer_fallback {
            stop.steer.fallback_sent(generation);
            request["request_id"] = json!(format!("{}{generation}", steer::STOP));
        } else if cancel_queued {
            request["request"]["cancel_queued"] = json!(true);
        }
        if self
            .queue(
                &request,
                Some(Box::new(move |wrote| {
                    if !wrote {
                        let _ = failed.send(StopSignal::WriteFailed);
                    }
                })),
            )
            .is_err()
        {
            let _ = signal.send(StopSignal::WriteFailed);
        }
        Ok(true)
    }
}

/// A process replaced without kill (it ended by itself) ends its check too.
impl Drop for Claude {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Relaxed);
        self.gone.store(true, Ordering::Relaxed);
        self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).end();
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

/// Claude Code's request to turn a running process's fast mode on or off,
/// from its next request.
pub(crate) fn set_speed(speed: Option<super::Speed>) -> Value {
    let fast = speed == Some(super::Speed::Fast);
    json!({"type": "control_request", "request_id": "speed", "request": {"subtype": "apply_flag_settings", "settings": {"fastMode": fast}}})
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

/// What a member's process tells for the recorded output in `file`, a
/// fixture's name.
#[cfg(all(test, unix))]
pub(crate) fn recorded(file: &str) -> Vec<AgentEvent> {
    use std::path::Path;
    use std::process::{Command, Stdio};
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(file);
    let mut child = Command::new("cat").arg(path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut claude = Claude::new(child, stdin, "recorded").unwrap();
    claude.listen(stdout, 0, tx, events).unwrap();
    let mut told = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap().1 {
            AgentEvent::Exited => return told,
            e => told.push(e),
        }
    }
}

impl Harness for Claude {
    fn quick_tasks(&self) -> bool {
        self.quick_tasks
    }

    fn task_first_pending(&self) -> bool {
        self.first.is_some()
    }

    /// Its model and effort are its process's, set apart from turns.
    fn send(&mut self, text: &str, _: &Turn) -> io::Result<()> {
        self.send_user(text, None)
    }

    fn send_question(&mut self, text: &str, _: &Turn, wake: crate::runtime::hub::QuestionWake) -> io::Result<()> {
        self.send_user(text, Some(wake))
    }

    /// Claude Code's command, alone in its message: the brief waits.
    fn compact(&mut self) -> io::Result<()> {
        if self.task_first_pending() {
            return Err(io::Error::other("a task conversation waits for its first wake"));
        }
        self.send_user(COMPACT, None)
    }

    /// A write is not a turn result. Wait for the result even after the
    /// interrupt was written. A failed write ends the wait immediately.
    fn interrupt(&mut self) -> io::Result<()> {
        self.interrupt_turn(None).map(drop)
    }

    fn interrupt_steer(&mut self, generation: u64) -> io::Result<bool> {
        self.interrupt_turn(Some(generation))
    }

    fn steer(&mut self, post: i64, text: &str) -> io::Result<bool> {
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !stop.active || stop.waiter.is_some() || !stop.steer.can_send() {
            return Ok(false);
        }
        let uuid = crate::platform::uuid()?;
        let mut line = user(text);
        line["uuid"] = json!(uuid);
        self.write(&line)?;
        for move_task in stop.steer.sent(uuid, post, line).writes {
            // The message is already queued. Do not report it as unwritten.
            let _ = self.write(&move_task);
        }
        Ok(true)
    }

    fn note(&mut self, text: &str) -> io::Result<bool> {
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !stop.active || stop.waiter.is_some() || !stop.steer.can_note() {
            return Ok(false);
        }
        let uuid = crate::platform::uuid()?;
        let mut line = user(text);
        line["uuid"] = json!(uuid);
        self.write(&line)?;
        stop.steer.noted(uuid, line);
        Ok(true)
    }

    fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        self.write(&set_model(model))
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.write(&set_effort(effort))
    }

    fn set_speed(&mut self, speed: Option<super::Speed>) -> io::Result<()> {
        self.write(&set_speed(speed))
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        crate::runtime::grant::revoke(&self.moves, &self.forward, &self.name);
        self.write(&set_mode(mode))
    }

    fn answer(&mut self, request_id: &str, a: Answer) -> io::Result<()> {
        let input = match &a {
            Answer::Allow { input, .. } => Some(*input),
            Answer::Deny(_) => None,
        };
        // kept before the answer goes: Claude Code calls as soon as it reads it
        let moved = self.moves.answered(&self.name, request_id, input);
        let forwarded = forward::answer_with_pin(&self.forward, &self.name, request_id, input);
        let always = matches!(a, Answer::Allow { always: true, .. });
        let wire = match (&forwarded, &a) {
            (Some(_), Answer::Allow { input, .. }) => answer(request_id, &Answer::Allow { input, suggestions: &Value::Null, always: false }),
            _ => answer(request_id, &a),
        };
        // an Always is kept before the allow goes, as Claude Code calls at once
        let note = forwarded.as_ref().zip(self.mcp.as_ref()).and_then(|((_, pin), mcp)| pin.answer_notice(&mcp.dir, always));
        let notice = note.zip(self.mcp.as_ref()).map(|(note, mcp)| (mcp.tx.clone(), mcp.ix, note));
        let (name, forwarded) = (self.name.clone(), forwarded.map(|(call, _)| call));
        // an answer that did not reach Claude Code allows nothing
        let withdraw = |moves: &move_lines::State, forward: &forward::State, name: &str, moved: Option<String>, forwarded: Option<String>| {
            if let Some(call) = moved {
                moves.withdraw(name, &call);
            }
            if let Some(call) = forwarded {
                forward::withdraw(forward, name, &call);
            }
        };
        let (kept_moved, kept_forwarded) = (moved.clone(), forwarded.clone());
        let moves = self.moves.clone();
        let forward = self.forward.clone();
        let after: After = Box::new(move |wrote| match wrote {
            false => withdraw(&moves, &forward, &name, moved, forwarded),
            true => {
                if let Some((tx, ix, note)) = notice {
                    let _ = tx.send((ix, AgentEvent::McpNotice(note)));
                }
            }
        });
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let queued = self.queue(&wire, Some(after));
        if queued.is_ok() {
            stop.steer.answered(request_id);
        }
        drop(stop);
        if queued.is_err() {
            withdraw(&self.moves, &self.forward, &self.name, kept_moved, kept_forwarded);
        }
        queued
    }

    fn stop_job(&mut self, id: &str) -> io::Result<()> {
        self.write(&stop_task(id))
    }

    /// A local command: no model call, its table is the reply.
    fn ask_context(&mut self) -> io::Result<()> {
        if self.task_first_pending() {
            return Err(io::Error::other("a task conversation waits for its first wake"));
        }
        self.send_user("/context", None)
    }

    /// An empty line after the rest: the stdin thread runs `then` in order.
    fn written(&mut self, then: After) {
        match &self.stdin {
            Some(stdin) => {
                if let Err(std::sync::mpsc::SendError((_, Some(then), _))) = stdin.lines.send((Payload::Bytes(Vec::new()), Some(then), None)) {
                    then(false)
                }
            }
            None => then(false),
        }
    }

    fn kill(&mut self) {
        self.first = None;
        self.ended.store(true, Ordering::Relaxed);
        crate::runtime::grant::revoke(&self.moves, &self.forward, &self.name);
        self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).end();
        self.stdin = None;
        let mut child = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.gone.swap(true, Ordering::Relaxed) && !matches!(child.try_wait(), Ok(Some(_))) {
            crate::platform::proc::kill_tree(&mut child);
        }
    }

    fn wait(&mut self) -> bool {
        self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).wait().is_ok()
    }
}

#[cfg(test)]
mod tests;

#[test]
fn only_init_can_name_claude_skills() {
    let mut events = process_events("ann".into(), None, None);
    // A projection of the Claude Code 2.1.348 exchange. Both dataviz and
    // clear are builtin commands; that flag does not identify skills.
    let initialize = json!({"type":"control_response", "response":{
    "subtype":"success", "request_id":SKILL_INVENTORY, "response":{"commands":[
        {"name":"dataviz", "builtin":true, "description":"Long instructions", "menuDescription":"Chart and dashboard design guidance"},
        {"name":"clear", "builtin":true, "description":"Start a new session"},
        {"name":"user-probe", "description":"Probe a user skill. (user)"},
        {"name":"project-probe", "description":"Probe a project skill. (project)"},
        {"name":"collab-probe:chart", "description":"(collab-probe) Probe a plugin skill."}
    ]}}});
    assert!(events(initialize).is_empty());
    let init = json!({"type":"system", "subtype":"init", "session_id":"test", "skills":["user-probe","project-probe","collab-probe:chart","dataviz"],
                          "slash_commands":["clear","config","dataviz"]});
    assert!(matches!(&events(init)[..], [AgentEvent::Skills(skills), AgentEvent::Session(_), AgentEvent::Init(_)] if skills == &[
        ("user-probe".into(), "Probe a user skill. (user)".into()),
        ("project-probe".into(), "Probe a project skill. (project)".into()),
        ("collab-probe:chart".into(), "(collab-probe) Probe a plugin skill.".into()),
        ("dataviz".into(), "Chart and dashboard design guidance".into()),
    ]));
    let nested = json!({"type":"system", "subtype":"init", "session_id":"child", "parent_tool_use_id":"toolu_child", "skills":["child-only"]});
    assert!(!events(nested).iter().any(|e| matches!(e, AgentEvent::Skills(_))));
    let mut restarted = process_events("ann".into(), None, None);
    assert!(matches!(&restarted(json!({"type":"system", "subtype":"init", "session_id":"test", "skills":["other"]}))[0],
            AgentEvent::Skills(skills) if skills == &[("other".into(), String::new())]));
}
