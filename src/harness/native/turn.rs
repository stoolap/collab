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

//! A native member's turn (task 882): its request sent, the stream told as
//! `AgentEvent`s, each function call run and its output sent back, again
//! until the model calls nothing. A command or patch is asked of `permit`
//! first and kept in `calls`, so a call delivered again is not run again.
//! The text the model reads here is Simplified Technical English (#8724):
//! short sentences, one instruction each, one term for one thing.

use std::borrow::Cow;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use super::auth::Login;
use super::http::Error;
use super::permit::{self, Decision};
use super::responses::{self, Event};
use super::{Call, Output, Tools, group, patch, shell};
use crate::agents::AgentEvent;
use crate::harness::codex::PLAN_ASK;
use crate::store::{self, Session};

/// The tools the model calls that are not collab's: a command and a patch.
const OWN_TOOLS: &str = r#"{"type":"function","name":"shell","description":"Run a command in your worktree. Use the command to read files, search, build and test. You get the output and the exit code.","strict":false,"parameters":{"type":"object","properties":{"command":{"type":"string","description":"The command line for the shell."},"timeout_ms":{"type":"integer","description":"The maximum time for the command in milliseconds. The default is 120000. The limit is 600000."}},"required":["command"],"additionalProperties":false}},{"type":"function","name":"apply_patch","description":"Change files in your worktree with a patch. Use apply_patch for each file edit. Write the patch in this format:\n*** Begin Patch\n*** Add File: <path>\n+<line>\n*** Delete File: <path>\n*** Update File: <path>\n*** Move to: <new path>\n@@ <a line before the change>\n <context line>\n-<removed line>\n+<added line>\n*** End Patch\nWrite each path relative to the worktree. Give 3 context lines before and after each change.","strict":false,"parameters":{"type":"object","properties":{"patch":{"type":"string","description":"The patch, from *** Begin Patch to *** End Patch."}},"required":["patch"],"additionalProperties":false}}"#;

/// A command's time when the call gives none, and the most it may ask.
const SHELL_TIME: u64 = 120_000;
const SHELL_TIME_MAX: u64 = 600_000;

/// How long the stream may say nothing before the turn fails.
const IDLE: Duration = Duration::from_secs(300);

/// The waits before a request is sent again after the service said it
/// cannot serve the plan now (503): few and short, as its errors page asks.
const BUSY: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)];

/// Who sends the requests (semih #9279).
const AGENT: &str = concat!("collab/", env!("CARGO_PKG_VERSION"));

/// POSTs `body` to `url` with `login`'s token and tells `on` the answer's
/// events, as responses::stream. A refusal before the stream starts is
/// sent again: a 401 once, when `login` gives a new token; a 503 after
/// each of BUSY's waits. A wait ends at /stop.
pub fn send(url: &str, login: &mut dyn Login, body: &[u8], stop: &AtomicBool, mut on: impl FnMut(Event<'_>)) -> Result<responses::Usage, Error> {
    let (mut renewed, mut busy) = (false, BUSY.iter());
    loop {
        let token = login.access(stop).map_err(Error::Failed)?;
        let bearer = format!("Bearer {token}");
        let got = responses::stream(url, &[("Authorization", &bearer), ("User-Agent", AGENT)], body, stop, IDLE, &mut on);
        match &got {
            Err(Error::Status(401, _)) if !renewed => {
                renewed = true;
                if login.refused(&token, stop).map_err(Error::Failed)? {
                    continue;
                }
            }
            Err(Error::Status(503, _)) => {
                if let Some(wait) = busy.next() {
                    pause(*wait, stop)?;
                    continue;
                }
            }
            _ => {}
        }
        return got;
    }
}

/// Waits `d`, or until /stop.
fn pause(d: Duration, stop: &AtomicBool) -> Result<(), Error> {
    let end = std::time::Instant::now() + d;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

/// The tokens a context holds when it is compacted before the next
/// request: codex's limit for a 272K window, 90% of its usable 95%. A
/// model with a larger window compacts early too (task 874 lists them).
const COMPACT_AT: u64 = 272_000 * 95 / 100 * 9 / 10;

/// How much of the user's latest messages a compaction keeps before its
/// summary, in bytes: codex's 64K tokens, at 4 bytes a token.
const RETAINED: usize = 64_000 * 4;

/// The person's answer to an `Ask`: its request id (the call's), and why
/// not if refused.
pub struct Answered {
    pub id: String,
    pub refused: Option<String>,
}

/// A native member as its turns run: where it calls and works, what keeps
/// its calls, and how /stop and the person's answers reach it.
pub struct Member<'a> {
    pub url: &'a str,
    pub login: &'a mut dyn Login,
    pub name: &'a str,
    /// Its session: the calls' key and the prompt cache's.
    pub session: &'a str,
    pub dir: &'a Path,
    /// collab's data: the group's rules.
    pub data: &'a Path,
    pub store: &'a Session,
    pub tools: &'a mut dyn Tools,
    pub instructions: &'a str,
    pub answers: &'a Receiver<Answered>,
    pub stop: &'a AtomicBool,
    /// The tokens its context held after the last answer.
    pub context: u64,
}

/// What one turn runs with.
pub struct Settings<'a> {
    pub model: &'a str,
    pub effort: Option<&'a str>,
    /// Its permission mode: plan, default, acceptEdits, auto.
    pub mode: &'a str,
}

/// The tools array opens one namespace, as the official route asks of
/// function tools (preview-limitations; codex-rs names it the same).
const NAMESPACE: &str = r#"[{"type":"namespace","name":"functions","description":"","tools":["#;

/// The JSON array of the tools: one `functions` namespace holding shell,
/// apply_patch, then `collab`'s function specs; made once per member.
pub fn specs(collab: &[Value]) -> Box<RawValue> {
    let mut s = String::with_capacity(NAMESPACE.len() + OWN_TOOLS.len() + 3 + collab.len() * 512);
    s.push_str(NAMESPACE);
    s.push_str(OWN_TOOLS);
    for t in collab {
        s.push(',');
        // a Value always writes as JSON
        s.push_str(&t.to_string());
    }
    s.push_str("]}]");
    // OWN_TOOLS is JSON (a test checks it) and each Value writes as JSON
    #[allow(clippy::expect_used)]
    RawValue::from_string(s).expect("the tools are JSON")
}

/// A side question (/btw): one request on `input`, a copy of the
/// conversation with the question last, that may call no tool; its answer.
/// The tools and `session` stay the member's, so the prompt cache serves it.
#[allow(clippy::too_many_arguments)]
pub fn aside(
    url: &str,
    login: &mut dyn Login,
    model: &str,
    effort: Option<&str>,
    instructions: &str,
    input: &[Box<RawValue>],
    tools: &RawValue,
    session: &str,
    limit: Duration,
) -> Result<(String, responses::Usage), Error> {
    let req = Request {
        model,
        instructions,
        input,
        tools,
        tool_choice: "none",
        parallel_tool_calls: false,
        reasoning: Reasoning { effort, summary: "auto" },
        store: false,
        stream: true,
        include: ["reasoning.encrypted_content"],
        prompt_cache_key: session,
    };
    let body = serde_json::to_vec(&req).map_err(|_| Error::Bad("the side question's request is not JSON"))?;
    let mut text = String::new();
    // a timer sets stop after `limit`; the stream's end wakes it at once
    let stop = &AtomicBool::new(false);
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let got = std::thread::scope(|s| {
        s.spawn(move || {
            if wait.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                stop.store(true, Ordering::Relaxed);
            }
        });
        let got = send(url, login, &body, stop, |e| {
            if let Event::Text(d) = e {
                text.push_str(d);
            }
        });
        drop(done);
        got
    });
    match got {
        Ok(usage) => Ok((text, usage)),
        Err(Error::Stopped) => Err(Error::Bad("the side question got no answer in time")),
        Err(e) => Err(e),
    }
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    instructions: &'a str,
    input: &'a [Box<RawValue>],
    tools: &'a RawValue,
    tool_choice: &'static str,
    parallel_tool_calls: bool,
    reasoning: Reasoning<'a>,
    store: bool,
    stream: bool,
    include: [&'static str; 1],
    prompt_cache_key: &'a str,
}

#[derive(Serialize)]
struct Reasoning<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<&'a str>,
    summary: &'static str,
}

/// An output item, only what is read of it.
#[derive(Deserialize)]
struct Item<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    role: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    call_id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    name: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    arguments: Option<Cow<'a, str>>,
}

/// A function call the model made: its id, name and arguments.
struct Pending {
    id: String,
    name: String,
    args: String,
}

/// `v` as an item of the input.
pub(super) fn item(v: &Value) -> Box<RawValue> {
    // a Value always writes as JSON; a null in its place would be kept and
    // sent again in every request (fable #9033)
    #[allow(clippy::expect_used)]
    RawValue::from_string(v.to_string()).expect("a Value is JSON")
}

/// A compaction's list: the user's latest messages that fit in RETAINED,
/// in their order, then `summary`. A message too long for what is left is
/// left out, and older ones may still fit.
fn retained(items: &[Box<RawValue>], summary: Box<RawValue>) -> Vec<Box<RawValue>> {
    let mut left = RETAINED;
    let mut kept: Vec<&RawValue> = Vec::new();
    for raw in items.iter().rev() {
        let size = raw.get().len();
        if size <= left && is_user(raw) {
            left -= size;
            kept.push(raw);
        }
    }
    let mut new: Vec<Box<RawValue>> = kept.into_iter().rev().map(|r| r.to_owned()).collect();
    new.push(summary);
    new
}

/// What a function call's output says once cut to fit the window.
const CUT: &str = "The output was removed because it did not fit in the context window.";

/// A copy of `items` with their largest outputs cut, largest first, until
/// they come to COMPACT_AT tokens at 4 bytes a token, and the `least`
/// largest always; with how many it cut. None when they hold fewer
/// than `least` outputs.
fn shortened(items: &[Box<RawValue>], least: usize) -> Option<(Vec<Box<RawValue>>, usize)> {
    let mut outputs: Vec<(usize, String)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, raw)| {
            let it = serde_json::from_str::<Item>(raw.get()).ok()?;
            (it.kind == "function_call_output").then(|| (i, it.call_id.map(Cow::into_owned).unwrap_or_default()))
        })
        .collect();
    if outputs.len() < least {
        return None;
    }
    outputs.sort_by_key(|(i, _)| std::cmp::Reverse(items[*i].get().len()));
    let mut out = items.to_vec();
    let mut size: usize = items.iter().map(|i| i.get().len()).sum();
    let mut cut = 0;
    for (i, id) in outputs {
        if cut >= least && (size / 4) as u64 <= COMPACT_AT {
            break;
        }
        let new = item(&serde_json::json!({"type": "function_call_output", "call_id": id, "output": CUT}));
        size = size - out[i].get().len() + new.get().len();
        out[i] = new;
        cut += 1;
    }
    Some((out, cut))
}

/// collab's tools that change nothing: `calls` keeps no row for them.
pub const UNKEPT: [&str; 2] = ["read", "query"];

/// The output of call `name` that started and has no result: it is not
/// run again, and it says how to check its effect.
pub fn unknown(name: &str) -> String {
    let check = match name {
        "post" => "Query your last messages before you post again.",
        "task" | "claim" | "done" | "drop" | "review" | "ready" => "Read the board before you call it again.",
        "shell" | "apply_patch" => "Check the files and state.",
        _ => "Check its effect before you call it again.",
    };
    format!("{name} not run again: collab stopped while it ran, and its result is unknown. {check}")
}

fn is_user(raw: &RawValue) -> bool {
    serde_json::from_str::<Item>(raw.get()).is_ok_and(|it| it.kind == "message" && it.role.as_deref() == Some("user"))
}

/// The plan in `text`: what stands between its last `<proposed_plan>` line
/// and the `</proposed_plan>` line after it, or the text's end, as codex-rs's
/// utils/stream-parser/src/proposed_plan.rs reads it; none if empty.
fn proposed(text: &str) -> Option<&str> {
    // the last block: each one opened puts the one before aside, as
    // extract_proposed_plan_text there does
    let (mut open, mut last) = (None, None);
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let tag = line.trim();
        match open {
            None if tag == "<proposed_plan>" => open = Some(at + line.len()),
            Some(s) if tag == "</proposed_plan>" => last = open.take().map(|_| &text[s..at]),
            _ => {}
        }
        at += line.len();
    }
    open.map(|s| &text[s..]).or(last).map(str::trim).filter(|p| !p.is_empty())
}

fn error(text: String) -> Output {
    Output { text, is_error: true }
}

impl Member<'_> {
    /// Runs the turn for `text` on `items`, the conversation, which it adds
    /// to; tells `emit` what happens, the turn's end last.
    pub fn turn(&mut self, text: &str, set: &Settings, tools: &RawValue, items: &mut Vec<Box<RawValue>>, emit: &mut dyn FnMut(AgentEvent)) {
        if self.context >= COMPACT_AT
            && let Err(error) = self.compact(set, tools, items, true, emit)
        {
            return emit(AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: 0.0, window: 0, error });
        }
        // items[kept..] are not in the store yet
        let mut kept = items.len();
        items.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]})));
        let mut pending: Vec<Pending> = Vec::new();
        let (mut said, mut thought) = (String::new(), String::new());
        // in plan mode, the last message: its plan block goes to the group
        let planning = set.mode == "plan";
        let mut last = String::new();
        let mut resent = false;
        loop {
            last.clear();
            let req = Request {
                model: set.model,
                instructions: self.instructions,
                input: items,
                tools,
                tool_choice: "auto",
                parallel_tool_calls: false,
                reasoning: Reasoning { effort: set.effort, summary: "auto" },
                store: false,
                stream: true,
                include: ["reasoning.encrypted_content"],
                prompt_cache_key: self.session,
            };
            let body = match serde_json::to_vec(&req) {
                Ok(b) => b,
                Err(e) => return self.end(format!("the request: {e}"), &items[kept..], emit),
            };
            let got = send(self.url, self.login, &body, self.stop, |e| match e {
                Event::Text(d) => {
                    said.push_str(d);
                    emit(AgentEvent::Delta(d.to_owned()));
                }
                Event::Summary(d) => thought.push_str(d),
                Event::Item(raw) => {
                    let Ok(it) = serde_json::from_str::<Item>(raw.get()) else { return };
                    match &*it.kind {
                        "message" if !said.is_empty() => {
                            if planning {
                                last.clone_from(&said);
                            }
                            emit(AgentEvent::Text(std::mem::take(&mut said)));
                        }
                        "reasoning" if !thought.is_empty() => emit(AgentEvent::Thinking(std::mem::take(&mut thought))),
                        "function_call" => pending.push(Pending {
                            id: it.call_id.map(Cow::into_owned).unwrap_or_default(),
                            name: it.name.map(Cow::into_owned).unwrap_or_default(),
                            args: it.arguments.map(Cow::into_owned).unwrap_or_default(),
                        }),
                        _ => {}
                    }
                    items.push(raw.to_owned());
                }
            });
            drop(body);
            // full before COMPACT_AT showed it (after a resume, context is
            // 0): compacted, the request goes once more
            if matches!(got, Err(Error::Full)) && !resent {
                resent = true;
                pending.clear();
                said.clear();
                thought.clear();
                if let Err(error) = self.compact(set, tools, items, true, emit) {
                    return self.end(error, &items[kept..], emit);
                }
                kept = items.len();
                continue;
            }
            let failed = match got {
                Ok(usage) => {
                    self.context = usage.input + usage.output;
                    emit(AgentEvent::Context(self.context, None));
                    None
                }
                Err(Error::Stopped) => Some(String::new()),
                Err(e) => Some(e.to_string()),
            };
            // the round is kept before its calls run: collab may end while
            // one runs, and a resume answers it from calls (member.rs)
            let failed = match self.store.items_add(self.session, &items[kept..]) {
                Ok(()) => {
                    kept = items.len();
                    failed
                }
                Err(e) => {
                    let mut f = failed.unwrap_or_default();
                    if !f.is_empty() {
                        f.push('\n');
                    }
                    f.push_str(&format!("collab cannot keep the conversation: {e}"));
                    Some(f)
                }
            };
            let called = !pending.is_empty();
            // every call the model made gets its output, run or not, or
            // the next request is refused for a call with none
            for p in pending.drain(..) {
                let out = if failed.is_some() || self.stop.load(Ordering::Relaxed) {
                    error(format!("{} not run: the turn stopped before the call.", p.name))
                } else {
                    self.run(&p, set.mode, emit)
                };
                items.push(item(&serde_json::json!({"type": "function_call_output", "call_id": p.id, "output": out.text})));
            }
            // the plan, as Codex's plan mode gives it: an Ask nothing waits
            // for, so the turn ends while the plan waits for its approval
            if failed.is_none()
                && !called
                && let Some(plan) = proposed(&last)
            {
                let request_id = format!("{PLAN_ASK}{}", items.len());
                emit(AgentEvent::Ask { request_id, tool: "ExitPlanMode".into(), input: serde_json::json!({ "plan": plan }), suggestions: Value::Null });
            }
            if let Some(error) = failed.or_else(|| (!called || self.stop.load(Ordering::Relaxed)).then(String::new)) {
                return self.end(error, &items[kept..], emit);
            }
            if let Err(e) = self.store.items_add(self.session, &items[kept..]) {
                return emit(AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error: format!("collab cannot keep the conversation: {e}") });
            }
            if self.context >= COMPACT_AT
                && let Err(error) = self.compact(set, tools, items, true, emit)
            {
                return emit(AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: 0.0, window: 0, error });
            }
            kept = items.len();
        }
    }

    /// Puts a compaction in place of `items`, kept all or none: the model
    /// sums the conversation up in one item, and the user's latest messages
    /// stay before it, as codex compacts. Err says why it failed; it is
    /// empty when /stop stopped it, and `items` then stay as they were.
    pub fn compact(
        &mut self,
        set: &Settings,
        tools: &RawValue,
        items: &mut Vec<Box<RawValue>>,
        auto: bool,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<(), String> {
        // items[from..] are sent: a request too long for the window drops
        // the oldest user turn whole, so no output loses its call (codex
        // drops the oldest item)
        let mut from = 0;
        // with only the newest user turn left, a copy of it whose largest
        // outputs are cut (codex cuts the newest)
        // and how many it cuts
        let mut short: Option<(Vec<Box<RawValue>>, usize)> = None;
        let summary = loop {
            let (list, at) = match short.as_mut() {
                Some((s, _)) => (s, 0),
                None => (&mut *items, from),
            };
            list.push(item(&serde_json::json!({"type": "compaction_trigger"})));
            let req = Request {
                model: set.model,
                instructions: self.instructions,
                input: &list[at..],
                tools,
                tool_choice: "auto",
                parallel_tool_calls: false,
                reasoning: Reasoning { effort: set.effort, summary: "auto" },
                store: false,
                stream: true,
                include: ["reasoning.encrypted_content"],
                prompt_cache_key: self.session,
            };
            let body = serde_json::to_vec(&req);
            list.pop();
            let body = body.map_err(|e| format!("the compaction's request: {e}"))?;
            let (mut summary, mut n) = (None, 0);
            let got = send(self.url, self.login, &body, self.stop, |e| match e {
                Event::Item(raw) if serde_json::from_str::<Item>(raw.get()).is_ok_and(|it| it.kind == "compaction") => {
                    n += 1;
                    summary.get_or_insert_with(|| raw.to_owned());
                }
                _ => {}
            });
            match got {
                Ok(_) => {}
                Err(Error::Stopped) => return Err(String::new()),
                Err(Error::Full) => {
                    // 4 bytes a token can be too few: each refusal of a cut
                    // copy cuts one more output, until none is left whole
                    let least = match &short {
                        Some((_, cut)) => cut + 1,
                        None => match items.iter().skip(from + 1).position(|r| is_user(r)) {
                            Some(next) => {
                                from += 1 + next;
                                continue;
                            }
                            None => 1,
                        },
                    };
                    short = shortened(&items[from..], least);
                    if short.is_none() {
                        return Err(format!("the compaction: {}", Error::Full));
                    }
                    continue;
                }
                Err(e) => return Err(format!("the compaction: {e}")),
            }
            let Some(summary) = summary.filter(|_| n == 1) else {
                return Err(format!("the compaction gave {n} summaries, not one"));
            };
            break summary;
        };
        let new = retained(&items[from..], summary);
        self.store.items_set(self.session, &new).map_err(|e| format!("collab cannot keep the compaction: {e}"))?;
        *items = new;
        emit(AgentEvent::Compacted { auto, before: std::mem::take(&mut self.context), after: 0 });
        Ok(())
    }

    /// Ends the turn with `error` (none: it went well or was stopped), the
    /// items it has not kept yet written first.
    fn end(&self, mut error: String, new: &[Box<RawValue>], emit: &mut dyn FnMut(AgentEvent)) {
        if let Err(e) = self.store.items_add(self.session, new) {
            if !error.is_empty() {
                error.push('\n');
            }
            error.push_str(&format!("collab cannot keep the conversation: {e}"));
        }
        emit(AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: 0.0, window: 0, error });
    }

    /// Call `p`, its use and result told: a command or patch through
    /// `permit` and `calls`, any other tool collab's.
    fn run(&mut self, p: &Pending, mode: &str, emit: &mut dyn FnMut(AgentEvent)) -> Output {
        let args: Value = match serde_json::from_str(if p.args.is_empty() { "{}" } else { &p.args }) {
            Ok(v) => v,
            Err(e) => return error(format!("{} refused: the arguments are not JSON: {e}", p.name)),
        };
        emit(AgentEvent::ToolUse { id: p.id.clone(), name: p.name.clone(), input: args.clone() });
        let out = self.call(p, &args, mode, emit);
        emit(AgentEvent::ToolResult { id: p.id.clone(), is_error: out.is_error, text: out.text.clone() });
        out
    }

    fn call(&mut self, p: &Pending, args: &Value, mode: &str, emit: &mut dyn FnMut(AgentEvent)) -> Output {
        match self.store.call_of(self.session, &p.id) {
            Ok(Some(store::Call::Done { text, is_error })) => return Output { text, is_error },
            Ok(Some(store::Call::Started(_))) => return error(unknown(&p.name)),
            Ok(None) => {}
            Err(e) => return error(format!("{} not run: collab cannot read its calls: {e}", p.name)),
        }
        let collab = p.name != "shell" && p.name != "apply_patch";
        // they change nothing: run again, not kept
        if collab && UNKEPT.contains(&&*p.name) {
            return self.tools.call(&Call { session: self.session, id: &p.id, name: &p.name, args }, self.stop);
        }
        if !collab {
            match permit::decide(self.data, self.name, self.dir, mode, &p.name, args) {
                Decision::Allow => {}
                Decision::Deny(why) => return error(format!("{} refused: {why}", p.name)),
                Decision::Ask => {
                    if let Some(why) = self.ask(p, args, emit) {
                        return error(format!("{} refused: {why}", p.name));
                    }
                }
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
        if let Err(e) = self.store.call_done(self.session, &p.id, &out.text, out.is_error) {
            return error(format!("{}\n[collab cannot keep the result: {e}]", out.text));
        }
        out
    }

    /// The person asked on the card; why not if refused or stopped.
    fn ask(&self, p: &Pending, args: &Value, emit: &mut dyn FnMut(AgentEvent)) -> Option<String> {
        emit(AgentEvent::Ask { request_id: p.id.clone(), tool: p.name.clone(), input: args.clone(), suggestions: Value::Null });
        loop {
            if self.stop.load(Ordering::Relaxed) {
                emit(AgentEvent::AskWithdrawn { request_id: p.id.clone() });
                return Some("the person stopped the turn".into());
            }
            match self.answers.recv_timeout(Duration::from_millis(100)) {
                Ok(a) if a.id == p.id => return a.refused,
                // an answer to an ask already gone
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Some("collab ended the member".into()),
            }
        }
    }

    fn shell(&self, p: &Pending, args: &Value) -> Output {
        let Some(cmd) = args["command"].as_str() else { return error("shell refused: the call has no command.".into()) };
        let ms = args["timeout_ms"].as_u64().unwrap_or(SHELL_TIME).min(SHELL_TIME_MAX);
        let ran = shell::run(cmd, self.dir, Duration::from_millis(ms), self.stop, |pid| {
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
        match patch::apply(text, self.dir) {
            Ok(said) => Output { text: said, is_error: false },
            Err(why) => error(format!("apply_patch refused: {why}")),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    /// A Responses server that answers each request with the next of
    /// `answers`, an SSE body, or holds the stream open for `None`; the
    /// requests' bodies are kept.
    fn server(answers: Vec<Option<String>>) -> (String, Arc<Mutex<Vec<Value>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/responses", l.local_addr().unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let kept = got.clone();
        std::thread::spawn(move || {
            for a in answers {
                let Ok((mut s, _)) = l.accept() else { return };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                kept.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                match a {
                    Some(sse) => s.write_all(format!("{head}{sse}").as_bytes()).unwrap(),
                    None => {
                        let delta = serde_json::json!({"type": "response.output_text.delta", "delta": "wait"});
                        s.write_all(format!("{head}data: {delta}\n\n").as_bytes()).unwrap();
                        std::thread::sleep(Duration::from_secs(10));
                    }
                }
            }
        });
        (url, got)
    }

    fn sse(events: &[Value]) -> String {
        events.iter().map(|e| format!("data: {e}\n\n")).collect()
    }

    fn done(input: u64) -> Value {
        serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": input, "output_tokens": 5}}})
    }

    fn answer(text: &str) -> String {
        sse(&[
            serde_json::json!({"type": "response.output_text.delta", "delta": text}),
            serde_json::json!({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}}),
            done(100),
        ])
    }

    fn calls(id: &str, name: &str, args: Value) -> String {
        let call = serde_json::json!({"type": "function_call", "call_id": id, "name": name, "arguments": args.to_string()});
        sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), done(50)])
    }

    /// collab's tools: each call is named in it, and answered `{name} ran`.
    struct NoTools(Vec<String>);
    impl Tools for NoTools {
        fn call(&mut self, call: &Call, _: &AtomicBool) -> Output {
            self.0.push(call.name.to_owned());
            Output { text: format!("{} ran", call.name), is_error: false }
        }
    }

    struct Run {
        events: Vec<AgentEvent>,
        items: Vec<Box<RawValue>>,
        /// The collab tools it ran.
        ran: Vec<String>,
    }

    /// One turn of member "ann" in `dir`, mode `mode`, against `url`; an
    /// Ask is answered with `refuse`.
    fn turn(url: &str, dir: &Path, store: &Session, mode: &str, stop: &AtomicBool, on: impl FnMut(&AgentEvent)) -> Run {
        turn_on(Vec::new(), url, dir, store, mode, stop, on)
    }

    /// turn() on a conversation that holds `items` already.
    fn turn_on(mut items: Vec<Box<RawValue>>, url: &str, dir: &Path, store: &Session, mode: &str, stop: &AtomicBool, mut on: impl FnMut(&AgentEvent)) -> Run {
        let (tx, rx): (Sender<Answered>, _) = channel();
        let mut tools = NoTools(Vec::new());
        // the group's data, with no rule of its own, apart from the worktree
        let data = tempfile::tempdir().unwrap();
        let mut login = super::super::auth::Token("t".into());
        let mut m = Member {
            url,
            login: &mut login,
            name: "ann",
            session: "s1",
            dir,
            data: data.path(),
            store,
            tools: &mut tools,
            instructions: "Work.",
            answers: &rx,
            stop,
            context: 0,
        };
        let specs = specs(&[]);
        let mut events = Vec::new();
        m.turn("hi", &Settings { model: "gpt-test", effort: Some("low"), mode }, &specs, &mut items, &mut |e| {
            if let AgentEvent::Ask { request_id, .. } = &e {
                tx.send(Answered { id: request_id.clone(), refused: Some("not now".into()) }).unwrap();
            }
            on(&e);
            events.push(e);
        });
        Run { events, items, ran: tools.0 }
    }

    #[test]
    fn a_collab_call_is_kept_and_answered_from_calls_when_delivered_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let post = || Some(calls("c1", "post", serde_json::json!({"kind": "answer", "body": "it builds"})));
        let (url, got) = server(vec![post(), Some(answer("ok")), post(), Some(answer("ok"))]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(r.ran, ["post"]);
        assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(store::Call::Done { text, is_error: false }) if text == "post ran"));
        // the same call again: its kept result, the post not made twice
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert!(r.ran.is_empty());
        assert_eq!(output(&got.lock().unwrap()[3], "c1"), "post ran");
    }

    #[test]
    fn a_collab_call_left_started_is_not_run_again_and_says_how_to_check() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        // collab stopped between the post and its result
        store.call_started("s1", "c1", "post").unwrap();
        let (url, got) = server(vec![Some(calls("c1", "post", serde_json::json!({"kind": "answer", "body": "it builds"}))), Some(answer("ok"))]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert!(r.ran.is_empty());
        let out = output(&got.lock().unwrap()[1], "c1");
        assert!(out.starts_with("post not run again") && out.contains("Query your last messages"), "{out}");
    }

    #[test]
    fn a_call_is_run_by_its_name_whatever_its_namespace_and_sent_back_as_it_came() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let shell = |id: &str, ns: Option<&str>| {
            let mut call = serde_json::json!({"type": "function_call", "call_id": id, "name": "shell", "arguments": serde_json::json!({"command": format!("echo {id}")}).to_string()});
            if let Some(ns) = ns {
                call["namespace"] = ns.into();
            }
            call
        };
        let three = [shell("c1", None), shell("c2", Some("")), shell("c3", Some("functions"))];
        let items: Vec<Value> = three.iter().map(|c| serde_json::json!({"type": "response.output_item.done", "item": c})).collect();
        let (url, got) = server(vec![Some(sse(&[items[0].clone(), items[1].clone(), items[2].clone(), done(50)])), Some(answer("ok"))]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        let reqs = got.lock().unwrap();
        for (c, id) in three.iter().zip(["c1", "c2", "c3"]) {
            assert_eq!(output(&reqs[1], id), format!("exit code: 0\n{id}\n"));
            // the call goes back with its namespace, as the service sent it
            assert!(reqs[1]["input"].as_array().unwrap().contains(c), "{id}: {}", reqs[1]["input"]);
        }
    }

    #[test]
    fn read_and_query_are_run_and_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let (url, _got) = server(vec![
            Some(calls("c1", "read", serde_json::json!({}))),
            Some(calls("c2", "query", serde_json::json!({"sql": "SELECT 1"}))),
            Some(answer("ok")),
        ]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(r.ran, ["read", "query"]);
        assert!(store.call_of("s1", "c1").unwrap().is_none() && store.call_of("s1", "c2").unwrap().is_none());
    }

    fn db() -> Session {
        let db = stoolap::Database::open_in_memory().unwrap();
        store::init_schema(&db).unwrap();
        Session::new(db).unwrap()
    }

    /// The conversation kept for session s1, as the turn holds it.
    fn kept(store: &Session) -> Vec<String> {
        let mut items = Vec::new();
        store.items_of("s1", &mut items).unwrap();
        items.iter().map(|i| i.get().to_owned()).collect()
    }

    fn texts(items: &[Box<RawValue>]) -> Vec<String> {
        items.iter().map(|i| i.get().to_owned()).collect()
    }

    fn end(events: &[AgentEvent]) -> (bool, &str) {
        match events.last() {
            Some(AgentEvent::TurnEnd { is_error, error, .. }) => (*is_error, error),
            _ => panic!("the turn did not end with TurnEnd"),
        }
    }

    fn output(req: &Value, id: &str) -> String {
        let out = req["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output" && i["call_id"] == id);
        out.unwrap_or_else(|| panic!("no output for {id} in {req}"))["output"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_full_context_is_compacted_before_the_next_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let call =
            serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": serde_json::json!({"command": "echo hi"}).to_string()});
        let full = serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": COMPACT_AT, "output_tokens": 5}}});
        let cmp = serde_json::json!({"type": "compaction", "id": "cmp_1", "encrypted_content": "ENC"});
        let (url, got) = server(vec![
            Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), full])),
            Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": cmp}), done(10)])),
            Some(answer("ok")),
        ]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        assert!(r.events.iter().any(|e| matches!(e, AgentEvent::Compacted { auto: true, before, after: 0 } if *before == COMPACT_AT + 5)));
        let reqs = got.lock().unwrap();
        // the compaction's request: the whole conversation, the trigger last
        let input = reqs[1]["input"].as_array().unwrap();
        assert_eq!(input.last().unwrap(), &serde_json::json!({"type": "compaction_trigger"}));
        assert_eq!(output(&reqs[1], "c1"), "exit code: 0\nhi\n");
        // after it: the user's message, then the summary
        let after: Vec<&str> = reqs[2]["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(after, ["message", "compaction"]);
        assert_eq!(reqs[2]["input"][0]["content"][0]["text"], "hi");
        assert_eq!(kept(&store), texts(&r.items));
        assert_eq!(r.items.len(), 3, "the user's message, the summary and the answer");
    }

    #[test]
    fn a_compaction_that_fails_ends_the_turn_and_keeps_the_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let call =
            serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": serde_json::json!({"command": "true"}).to_string()});
        let full = serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": COMPACT_AT, "output_tokens": 0}}});
        let (url, _) = server(vec![Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), full])), Some(answer("no summary"))]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (true, "the compaction gave 0 summaries, not one"));
        assert_eq!(r.items.len(), 3, "the message, the call and its output");
        assert_eq!(kept(&store), texts(&r.items));
    }

    #[test]
    fn a_request_refused_as_too_long_is_compacted_and_sent_once_more() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
        let cmp = serde_json::json!({"type": "compaction", "id": "cmp_1", "encrypted_content": "ENC"});
        let (url, got) =
            server(vec![Some(full.clone()), Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": cmp}), done(10)])), Some(answer("ok"))]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        assert!(r.events.iter().any(|e| matches!(e, AgentEvent::Compacted { auto: true, .. })));
        let reqs = got.lock().unwrap();
        let after: Vec<&str> = reqs[2]["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(after, ["message", "compaction"]);
        drop(reqs);
        assert_eq!(kept(&store), texts(&r.items));
        // refused again after the compaction: the turn ends, the message kept
        let (url, got) =
            server(vec![Some(full.clone()), Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": cmp}), done(10)])), Some(full)]);
        let store = db();
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (true, "the conversation is longer than the model's context window"));
        assert_eq!(got.lock().unwrap().len(), 3);
        assert_eq!(kept(&store), texts(&r.items));
        assert_eq!(r.items.len(), 2, "the user's message and the summary");
    }

    #[test]
    fn a_compaction_too_long_drops_the_oldest_user_turn_and_goes_again() {
        let dir = tempfile::tempdir().unwrap();
        let raw = |v: Value| RawValue::from_string(v.to_string()).unwrap();
        let user = |t: &str| raw(serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": t}]}));
        let said = || raw(serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]}));
        let before = vec![
            user("old"),
            raw(serde_json::json!({"type": "function_call", "call_id": "c0", "name": "shell", "arguments": "{}"})),
            raw(serde_json::json!({"type": "function_call_output", "call_id": "c0", "output": "o"})),
            said(),
            user("mid"),
            said(),
        ];
        let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
        let cmp = serde_json::json!({"type": "compaction", "id": "cmp_1", "encrypted_content": "ENC"});
        let ok = sse(&[serde_json::json!({"type": "response.output_item.done", "item": cmp}), done(10)]);
        let store = db();
        let (url, got) = server(vec![Some(full.clone()), Some(full.clone()), Some(ok), Some(answer("ok"))]);
        let r = turn_on(before.clone(), &url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        let reqs = got.lock().unwrap();
        let types = |i: usize| -> Vec<String> { reqs[i]["input"].as_array().unwrap().iter().map(|x| x["type"].as_str().unwrap().to_owned()).collect() };
        // the first compaction sends all; the second starts at "mid", with
        // no output whose call is gone
        assert_eq!(types(1).len(), 8);
        assert_eq!(types(2), ["message", "message", "message", "compaction_trigger"]);
        assert_eq!(reqs[2]["input"][0]["content"][0]["text"], "mid");
        let after: Vec<String> = types(3);
        assert_eq!(after, ["message", "message", "compaction"], "mid, hi, then the summary");
        drop(reqs);
        assert_eq!(kept(&store), texts(&r.items));
        // nothing left to drop: the turn ends with why, the conversation kept
        let store = db();
        let (url, got) = server(vec![Some(full.clone()), Some(full)]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (true, "the compaction: the conversation is longer than the model's context window"));
        assert_eq!(got.lock().unwrap().len(), 2);
        assert_eq!(kept(&store), texts(&r.items));
    }

    #[test]
    fn a_newest_turn_too_long_alone_is_sent_with_its_outputs_cut() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
        let cmp = serde_json::json!({"type": "compaction", "id": "cmp_1", "encrypted_content": "ENC"});
        let (url, got) = server(vec![
            Some(calls("c1", "shell", serde_json::json!({"command": "echo hi"}))),
            Some(full.clone()),
            Some(full),
            Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": cmp}), done(10)])),
            Some(answer("ok")),
        ]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        let reqs = got.lock().unwrap();
        // the first compaction sends the output whole, the second cut
        assert_eq!(output(&reqs[2], "c1"), "exit code: 0\nhi\n");
        assert_eq!(output(&reqs[3], "c1"), CUT);
        assert!(reqs[3]["input"].as_array().unwrap().iter().any(|i| i["type"] == "function_call" && i["call_id"] == "c1"));
        drop(reqs);
        assert_eq!(kept(&store), texts(&r.items));
    }

    #[test]
    fn a_cut_copy_refused_again_has_one_more_output_cut() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded", "message": "too long"}}})]);
        let cmp = serde_json::json!({"type": "compaction", "id": "cmp_1", "encrypted_content": "ENC"});
        let (url, got) = server(vec![
            Some(calls("c1", "shell", serde_json::json!({"command": "echo hi"}))),
            Some(calls("c2", "shell", serde_json::json!({"command": "echo a longer output"}))),
            Some(full.clone()),
            Some(full.clone()),
            Some(full),
            Some(sse(&[serde_json::json!({"type": "response.output_item.done", "item": cmp}), done(10)])),
            Some(answer("ok")),
        ]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        let reqs = got.lock().unwrap();
        // the first cut copy cuts c2, the larger; refused, the next cuts c1 too
        assert_eq!((output(&reqs[4], "c1").as_str(), output(&reqs[4], "c2").as_str()), ("exit code: 0\nhi\n", CUT));
        assert_eq!((output(&reqs[5], "c1").as_str(), output(&reqs[5], "c2").as_str()), (CUT, CUT));
        drop(reqs);
        assert_eq!(kept(&store), texts(&r.items));
    }

    #[test]
    fn shortened_cuts_the_largest_outputs_until_they_fit() {
        let out = |id: &str, n: usize| item(&serde_json::json!({"type": "function_call_output", "call_id": id, "output": "x".repeat(n)}));
        let big = COMPACT_AT as usize * 4;
        let items = vec![out("a", 10), out("b", big), out("c", big / 2), out("d", 20)];
        let said = |least| {
            let (short, cut) = shortened(&items, least).unwrap();
            let said: Vec<String> = short.iter().map(|i| serde_json::from_str::<Value>(i.get()).unwrap()["output"].as_str().unwrap().to_owned()).collect();
            (said, cut)
        };
        // b alone leaves c's half window, which fits: a, c and d stay
        assert_eq!(said(1), (vec!["x".repeat(10), CUT.into(), "x".repeat(big / 2), "x".repeat(20)], 1));
        // refused again, one more: c, the largest left whole
        assert_eq!(said(2), (vec!["x".repeat(10), CUT.into(), CUT.into(), "x".repeat(20)], 2));
        assert!(shortened(&items, 5).is_none());
        assert!(shortened(&[item(&serde_json::json!({"type": "message", "role": "user", "content": []}))], 1).is_none());
    }

    #[test]
    fn a_side_question_calls_no_tool_and_keeps_nothing() {
        let store = db();
        let (url, got) = server(vec![Some(answer("it builds"))]);
        let input = vec![item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "does it build?"}]}))];
        let (text, _) =
            aside(&url, &mut super::super::auth::Token("t".into()), "gpt-test", Some("low"), "Work.", &input, &specs(&[]), "s1", Duration::from_secs(10))
                .unwrap();
        assert_eq!(text, "it builds");
        let req = &got.lock().unwrap()[0];
        // the member's tools and cache key, so the prompt cache serves it
        assert_eq!((req["tool_choice"].as_str(), req["prompt_cache_key"].as_str()), (Some("none"), Some("s1")));
        assert_eq!(req["tools"][0]["tools"].as_array().unwrap().len(), 2);
        assert_eq!(req["input"][0]["content"][0]["text"], "does it build?");
        assert!(kept(&store).is_empty());
    }

    #[test]
    fn a_side_question_with_no_answer_in_time_ends() {
        // the server sends a first delta and then holds the stream
        let (url, _got) = server(vec![None]);
        let input = vec![item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "does it build?"}]}))];
        let start = Instant::now();
        let r = aside(&url, &mut super::super::auth::Token("t".into()), "gpt-test", None, "Work.", &input, &specs(&[]), "s1", Duration::from_millis(300));
        assert!(matches!(r, Err(Error::Bad(why)) if why.contains("in time")));
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    }

    #[test]
    fn a_compaction_keeps_the_latest_user_messages_that_fit() {
        let raw = |j: String| RawValue::from_string(j).unwrap();
        let user = |t: &str| raw(serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": t}]}).to_string());
        let big = "x".repeat(RETAINED);
        let items = vec![
            user("first"),
            raw(r#"{"type":"compaction","encrypted_content":"OLD"}"#.into()),
            raw(r#"{"type":"message","role":"assistant","content":[]}"#.into()),
            user(&big),
            raw(r#"{"type":"function_call_output","call_id":"c","output":"o"}"#.into()),
            user("last"),
        ];
        let new = retained(&items, raw(r#"{"type":"compaction","encrypted_content":"NEW"}"#.into()));
        let said: Vec<&str> = new.iter().map(|i| i.get().split("\"text\":\"").nth(1).map_or(i.get(), |t| t.split('"').next().unwrap())).collect();
        assert_eq!(said, ["first", "last", r#"{"type":"compaction","encrypted_content":"NEW"}"#]);
    }

    #[test]
    fn a_text_answer_is_told_and_the_turn_ends() {
        let dir = tempfile::tempdir().unwrap();
        let (url, got) = server(vec![Some(answer("hello"))]);
        let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
        assert!(
            matches!(&r.events[..], [AgentEvent::Delta(d), AgentEvent::Text(t), AgentEvent::Context(105, None), AgentEvent::TurnEnd { is_error: false, .. }] if d == "hello" && t == "hello")
        );
        let req = &got.lock().unwrap()[0];
        assert_eq!((req["model"].as_str(), req["store"].as_bool(), req["stream"].as_bool()), (Some("gpt-test"), Some(false), Some(true)));
        assert_eq!((req["reasoning"]["effort"].as_str(), req["prompt_cache_key"].as_str()), (Some("low"), Some("s1")));
        assert_eq!(req["input"][0]["content"][0]["text"], "hi");
        // the function tools in one namespace, as the official route asks
        let tools = req["tools"].as_array().unwrap();
        assert_eq!((tools.len(), &tools[0]["type"], &tools[0]["name"]), (1, &Value::from("namespace"), &Value::from("functions")));
        let names: Vec<_> = tools[0]["tools"].as_array().unwrap().iter().map(|t| (t["type"].as_str().unwrap(), t["name"].as_str().unwrap())).collect();
        assert_eq!(names, [("function", "shell"), ("function", "apply_patch")]);
        assert_eq!(r.items.len(), 2, "the user's message and the answer");
    }

    #[test]
    fn a_command_runs_is_kept_and_its_output_goes_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let (url, got) = server(vec![Some(calls("c1", "shell", serde_json::json!({"command": "echo hi"}))), Some(answer("done"))]);
        let r = turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(end(&r.events), (false, ""));
        assert!(r.events.iter().any(|e| matches!(e, AgentEvent::ToolUse { id, name, .. } if id == "c1" && name == "shell")));
        assert!(r.events.iter().any(|e| matches!(e, AgentEvent::ToolResult { id, is_error: false, text } if id == "c1" && text == "exit code: 0\nhi\n")));
        assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(store::Call::Done { text, is_error: false }) if text == "exit code: 0\nhi\n"));
        let reqs = got.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(output(&reqs[1], "c1"), "exit code: 0\nhi\n");
        assert!(reqs[1]["input"].as_array().unwrap().iter().any(|i| i["type"] == "function_call" && i["call_id"] == "c1"));
        // message, call, its output, answer: all kept, in order
        assert_eq!(r.items.len(), 4);
        assert_eq!(kept(&store), texts(&r.items));
    }

    #[test]
    fn a_call_already_done_is_answered_from_calls_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        store.call_started("s1", "c1", "shell").unwrap();
        store.call_done("s1", "c1", "exit code: 0\nkept\n", false).unwrap();
        let (url, got) = server(vec![Some(calls("c1", "shell", serde_json::json!({"command": "touch ran"}))), Some(answer("ok"))]);
        turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(output(&got.lock().unwrap()[1], "c1"), "exit code: 0\nkept\n");
        assert!(!dir.path().join("ran").exists());
    }

    #[test]
    fn a_refused_call_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        // plan mode refuses; the default mode asks, and the person refuses
        for (mode, why) in [("plan", "planning"), ("default", "not now")] {
            let (url, got) = server(vec![Some(calls("c1", "shell", serde_json::json!({"command": "touch ran"}))), Some(answer("ok"))]);
            let r = turn(&url, dir.path(), &store, mode, &AtomicBool::new(false), |_| {});
            let out = output(&got.lock().unwrap()[1], "c1");
            assert!(out.starts_with("shell refused: ") && out.contains(why), "{mode}: {out}");
            assert_eq!(r.events.iter().any(|e| matches!(e, AgentEvent::Ask { .. })), mode == "default");
            assert!(store.call_of("s1", "c1").unwrap().is_none(), "{mode}: a refused call was kept");
            assert!(!dir.path().join("ran").exists(), "{mode}: the command ran");
        }
    }

    #[test]
    fn a_plan_block_in_plan_mode_is_asked_and_the_turn_ends_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let plan = "Here it is.\n<proposed_plan>\n# Add x\n1. the lexer\n</proposed_plan>\n";
        let asks = |r: &Run| -> Vec<(String, String, Value)> {
            r.events
                .iter()
                .filter_map(|e| {
                    if let AgentEvent::Ask { request_id, tool, input, .. } = e { Some((request_id.clone(), tool.clone(), input.clone())) } else { None }
                })
                .collect()
        };
        // the Ask is the turn's last word before its end: nothing waits for it
        let (url, _) = server(vec![Some(answer(plan))]);
        let r = turn(&url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {});
        assert!(matches!(&r.events[r.events.len() - 2..], [AgentEvent::Ask { .. }, AgentEvent::TurnEnd { is_error: false, .. }]));
        let [(id, tool, input)] = &asks(&r)[..] else { panic!("one ask") };
        assert!(id.starts_with(PLAN_ASK) && tool == "ExitPlanMode", "{id} {tool}");
        assert_eq!(input["plan"], "# Add x\n1. the lexer");
        // a draft and its fix in one message: one Ask, with the fix
        let (url, _) = server(vec![Some(answer(&format!("{plan}No, better:\n<proposed_plan>\n# Add y\n</proposed_plan>\n")))]);
        let r = turn(&url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {});
        let [(_, _, input)] = &asks(&r)[..] else { panic!("one ask") };
        assert_eq!(input["plan"], "# Add y");
        // not in plan mode, or no block: no plan
        let (url, _) = server(vec![Some(answer(plan))]);
        assert!(asks(&turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {})).is_empty());
        let (url, _) = server(vec![Some(answer("ok, waiting"))]);
        assert!(asks(&turn(&url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {})).is_empty());
        // a block kept from before a restart is not asked again: only this
        // turn's last message is read
        let before = vec![item(&serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": plan}]}))];
        let (url, _) = server(vec![Some(answer("still waiting"))]);
        assert!(asks(&turn_on(before, &url, dir.path(), &db(), "plan", &AtomicBool::new(false), |_| {})).is_empty());
    }

    #[test]
    fn a_plan_block_stands_between_its_tag_lines() {
        assert_eq!(proposed("a\n  <proposed_plan>\nplan\n</proposed_plan>  \nb"), Some("plan"));
        // one left open runs to the end, as codex-rs's parser closes it
        assert_eq!(proposed("<proposed_plan>\nplan\nmore"), Some("plan\nmore"));
        // a tag with text on its line is no tag; an empty block is no plan
        assert_eq!(proposed("see <proposed_plan>\nplan\n</proposed_plan>"), None);
        assert_eq!(proposed("<proposed_plan>\n\n</proposed_plan>"), None);
        // of two blocks, the last: a draft then its fix is the fix
        let two = "<proposed_plan>\ndraft\n</proposed_plan>\nBetter:\n<proposed_plan>\nfixed\n</proposed_plan>\n";
        assert_eq!(proposed(two), Some("fixed"));
        assert_eq!(proposed("<proposed_plan>\ndraft\n</proposed_plan>\n<proposed_plan>\nfixed"), Some("fixed"));
    }

    #[test]
    fn a_patch_is_applied_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        let patch = "*** Begin Patch\n*** Add File: a.txt\n+one\n*** End Patch";
        let (url, got) = server(vec![Some(calls("p1", "apply_patch", serde_json::json!({"patch": patch}))), Some(answer("ok"))]);
        turn(&url, dir.path(), &store, "auto", &AtomicBool::new(false), |_| {});
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\n");
        assert!(output(&got.lock().unwrap()[1], "p1").contains("A a.txt"));
        assert!(matches!(store.call_of("s1", "p1").unwrap(), Some(store::Call::Done { is_error: false, .. })));
    }

    #[test]
    fn stop_in_the_stream_ends_the_turn_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _got) = server(vec![None]);
        let stop = AtomicBool::new(false);
        let start = Instant::now();
        let r = turn(&url, dir.path(), &db(), "auto", &stop, |e| {
            if matches!(e, AgentEvent::Delta(_)) {
                stop.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(end(&r.events), (false, ""));
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    }

    #[test]
    fn stop_in_a_command_ends_its_group_and_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let store = db();
        // the pids written out of the worktree: a redirect in it is refused
        let outer = tempfile::tempdir().unwrap();
        let f = outer.path().join("pids");
        let cmd = format!("sleep 300 & echo $$ $! > {}; sleep 300", f.display());
        let (url, got) = server(vec![Some(calls("c1", "shell", serde_json::json!({"command": cmd}))), Some(answer("never"))]);
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let setter = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some((a, b)) = std::fs::read_to_string(&f).unwrap_or_default().trim().split_once(' ') {
                    let p: (i32, i32) = (a.parse().unwrap(), b.parse().unwrap());
                    stop2.store(true, Ordering::Relaxed);
                    return p;
                }
                assert!(Instant::now() < deadline, "the command never wrote its pids");
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let r = turn(&url, dir.path(), &store, "auto", &stop, |_| {});
        let (leader, child) = setter.join().unwrap();
        assert_eq!(end(&r.events), (false, ""));
        assert_eq!(got.lock().unwrap().len(), 1, "a request went after /stop");
        assert!(r.items.last().unwrap().get().contains("stopped: the person stopped the turn"));
        // a stopped turn is kept too, its call with its output
        assert_eq!(kept(&store), texts(&r.items));
        assert!(matches!(store.call_of("s1", "c1").unwrap(), Some(store::Call::Done { is_error: true, .. })));
        let deadline = Instant::now() + Duration::from_secs(3);
        // SAFETY: signal 0 only asks whether the target exists
        let gone = |t: i32| unsafe { libc::kill(t, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        while !(gone(-leader) && gone(child)) {
            assert!(Instant::now() < deadline, "group {leader} or its child {child} lives on");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_failed_response_ends_the_turn_with_its_error() {
        let dir = tempfile::tempdir().unwrap();
        let failed = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"message": "usage limit reached"}}})]);
        let (url, _got) = server(vec![Some(failed)]);
        let r = turn(&url, dir.path(), &db(), "auto", &AtomicBool::new(false), |_| {});
        let (is_error, why) = end(&r.events);
        assert!(is_error && why.contains("usage limit reached"), "{why}");
    }
}
