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

//! An OpenAI member's turn: its request sent, the stream told as
//! `AgentEvent`s, each function call run and its output sent back, again
//! until the model calls nothing. A command or patch is asked of `permit`
//! first and kept in `calls`, so a call delivered again is not run again.
//! The text the model reads here is Simplified Technical English:
//! short sentences, one instruction each, one term for one thing.

use std::borrow::Cow;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use super::auth::{Login, Route};
use super::responses::{self, Event};
use super::{Output, Tools};
use crate::harness::Speed;
use crate::http::{self, Error};
use crate::openai_accounting::Tier;
use crate::rules::class::{Class, class};
use crate::runtime::member::{AgentEvent, ApiAttempt, Limit, PartialCall, Preview, RequestState, TurnRetry};
use crate::store::{self, Session};

mod compact;
mod effort;
mod explain;
mod images;
mod request;
mod tools;

pub use crate::harness::native::plan::PLAN_ASK;
use crate::harness::native::plan::{plan_line, proposed, unplanned};
pub(super) use crate::harness::native::prompt::SUMMARY;
pub(super) use crate::harness::native::run::unkept;
pub use crate::harness::native::run::{Answered, Live, unknown};
use crate::harness::native::run::{Images, Pending, Runner, error};
pub use crate::harness::now_ms;
#[cfg(all(test, unix))]
pub(super) use compact::WINDOW;
pub use compact::compact_at;
pub(super) use effort::Efforts;
use images::ImageRetry;
pub(super) use images::RejectedImages;
use request::{ApiRetry, keep_on, send_on};
pub use request::{Tried, keep};
pub(super) use tools::{WEB, WEB_AT, WEB_SOURCES, has_web, mcp_refused};
use tools::{attachment_hint, clean_citation_args, web_call};
pub use tools::{mcp_spec, mcp_specs, specs, web_offer};

/// Estimate cache warmth for dispatch, not a guarantee of a cache hit.
fn cache_ttl(route: Route, model: &str, usage: &responses::Usage) -> Option<Duration> {
    if usage.input < 1024 && usage.cached == 0 {
        return None;
    }
    // The OpenAI API prompt caching guide gives GPT-6.2 a 30-minute default.
    // For other requests use five minutes, the low end for in-memory caches.
    let minutes = if route == Route::Api && model.starts_with("gpt-6.2") { 30 } else { 5 };
    Some(Duration::from_secs(minutes * 60))
}

/// Member::fresh: the instructions and tools from the web search's offer
/// and the MCP tools' specs.
pub type Fresh<'a> = dyn Fn(bool, &[Value]) -> (String, Box<RawValue>) + 'a;

/// An OpenAI member as its turns run: where it calls and works, what keeps
/// its calls, and how /stop and the person's answers reach it.
pub struct Member<'a> {
    pub url: &'a str,
    pub login: &'a mut dyn Login,
    pub name: &'a str,
    /// Its session: the calls' key and the prompt cache's.
    pub session: Cow<'a, str>,
    pub history_route: Route,
    pub dir: &'a Path,
    /// collab's data: the group's rules.
    pub data: &'a Path,
    pub store: &'a Session,
    pub tools: &'a mut dyn Tools,
    /// The session's instructions, the same bytes for each request.
    pub instructions: &'a mut String,
    /// The session's tools, the same bytes for each request.
    pub specs: &'a mut Box<RawValue>,
    /// Makes the instructions and tools as they are now (its name,
    /// AGENTS.md, a new tool): a compaction, which sends a new prefix
    /// anyway, moves the session to them.
    /// With the web search if the bool says so, and the MCP tools'
    /// specs the session offers.
    pub fresh: &'a Fresh<'a>,
    /// This run knows the service took the web search: no need to say so
    /// to the store again.
    pub web_ok: &'a mut bool,
    /// The service refused image support: view_image refuses
    /// with this reason after it.
    pub no_images: &'a mut Option<String>,
    pub(super) rejected_images: &'a mut RejectedImages,
    pub(super) efforts: &'a mut Efforts,
    /// The person's MCP server settings and the project whose new offers
    /// use them. With none, no personal MCP tool is called.
    pub mcp: Option<(&'a Path, u64)>,
    pub answers: &'a Receiver<Answered>,
    pub stop: &'a AtomicBool,
    /// Its mode as collab sets it now, over the settings' mode: each call
    /// reads it, so an approval during a turn holds at once.
    pub live: &'a Live,
    /// The tokens its context held after the last answer.
    pub context: u64,
    /// The tokens its context is estimated to hold while no answer has
    /// measured it (a thread imported, a session after a restart or a
    /// compaction): it decides a compaction before the first request
    /// only, never shown nor kept; 0 once one is measured.
    pub estimate: u64,
    /// A full context compacts itself before the next request. Off after
    /// a compaction the model answered twice with no summary, until a
    /// /compact succeeds, so no turn sends that request again.
    pub auto: bool,
    /// The turn's start, unix ms, and the requests it sent: the key of
    /// the next one's row in openai_requests.
    pub turn: i64,
    pub seq: i64,
    /// The requests sent whose openai_requests row could not be kept: how
    /// many, and why the last could not.
    pub unrecorded: (u32, String),
    pub retry: TurnRetry,
    /// The HTTP status the last request failed with; none once one
    /// succeeds or fails without one.
    pub status: Option<u16>,
    /// What the last request's 400 was for, in the words the turn reads
    /// (`responses::for_web`): the error has the person's.
    pub refusal: Option<String>,
}

/// What one turn runs with.
#[derive(Clone, Copy)]
pub struct Settings<'a> {
    pub model: &'a str,
    pub effort: Option<&'a str>,
    /// Its permission mode: plan, default, acceptEdits, auto.
    pub mode: &'a str,
    /// The model's context window in tokens, when known.
    pub window: Option<u64>,
    /// The member's speed mode; none: the standard speed.
    pub speed: Option<Speed>,
}

impl Settings<'_> {
    fn pace(&self) -> Pace<'_> {
        Pace { effort: self.effort, speed: self.speed }
    }
}

/// How hard and how fast a request's model answers. An effort alone is at
/// the standard speed.
#[derive(Clone, Copy)]
pub struct Pace<'a> {
    pub effort: Option<&'a str>,
    pub speed: Option<Speed>,
}

impl<'a> From<Option<&'a str>> for Pace<'a> {
    fn from(effort: Option<&'a str>) -> Self {
        Self { effort, speed: None }
    }
}

impl Pace<'_> {
    fn reasoning(&self) -> Reasoning<'_> {
        Reasoning { effort: self.effort, summary: "auto" }
    }

    fn tier(&self) -> Option<&'static str> {
        self.speed.map(super::models::service_tier)
    }

    /// No try yet of a request at this pace.
    fn untried(&self) -> Tried {
        let mut tried = Tried::default();
        tried.asked = self.tier().map(Tier::named);
        tried
    }
}

/// A side question (/btw), at the member's pace: one request on `input`, a copy of the
/// conversation with the question last, that may call no tool; its answer,
/// and the plan's usage its head said.
/// The tools and `session` stay the member's, so the prompt cache serves it.
/// The request is kept in `store` as member `name`'s, of `kind` (btw, or
/// suggest for a guess at the person's next message). It ends when cancelled
/// or after `limit`. The timer stops only this request.
#[allow(clippy::too_many_arguments)]
pub fn aside<'a>(
    url: &str,
    login: &mut dyn Login,
    store: &Session,
    name: &str,
    kind: &str,
    model: &str,
    pace: impl Into<Pace<'a>>,
    instructions: &str,
    input: &[Box<RawValue>],
    tools: &RawValue,
    session: &str,
    cancelled: &(dyn Fn() -> bool + Sync),
    limit: Duration,
) -> Result<(String, responses::Usage, Vec<Limit>), Error> {
    aside_capped(url, login, store, name, kind, model, pace, instructions, input, tools, session, None, cancelled, limit)
}

/// `aside` with an output cap: the recap's, as its answer is a line.
#[allow(clippy::too_many_arguments)]
pub fn aside_capped<'a>(
    url: &str,
    login: &mut dyn Login,
    store: &Session,
    name: &str,
    kind: &str,
    model: &str,
    pace: impl Into<Pace<'a>>,
    instructions: &str,
    input: &[Box<RawValue>],
    tools: &RawValue,
    session: &str,
    max_output: Option<u32>,
    cancelled: &(dyn Fn() -> bool + Sync),
    limit: Duration,
) -> Result<(String, responses::Usage, Vec<Limit>), Error> {
    if cancelled() {
        return Err(Error::Stopped);
    }
    if kind == "btw"
        && input.iter().any(|i| encrypted_reasoning(i))
        && store
            .request_route(session)
            .map_err(|_| Error::Bad("Collab cannot read the conversation's credential type."))?
            .is_some_and(|route| route != login.route())
    {
        return Err(Error::Bad("The OpenAI credential changed. Send a message to the member before you ask a side question."));
    }
    let (rejected_images, efforts) = if matches!(kind, "btw" | "suggest") {
        (
            RejectedImages::load(store, session).map_err(|_| Error::Bad("Collab cannot read the conversation's rejected images."))?,
            Efforts::load(store, session).map_err(|_| Error::Bad("Collab cannot read the conversation's effort."))?,
        )
    } else {
        Default::default()
    };
    let pace = pace.into();
    let sent = efforts.held(model, login.route(), pace.effort, input);
    let pace = Pace { effort: sent.request, ..pace };
    let req = Request {
        model,
        service_tier: pace.tier(),
        input: Input { instructions, items: input, rejected_images: &rejected_images, updates: sent.updates },
        tools,
        tool_choice: "none",
        parallel_tool_calls: true,
        reasoning: pace.reasoning(),
        store: false,
        stream: true,
        include: ["reasoning.encrypted_content"],
        prompt_cache_key: session,
        max_output_tokens: max_output,
    };
    let body = serde_json::to_vec(&req).map_err(|_| Error::Bad("the side question's request is not JSON"))?;
    let mut text = String::new();
    let stop = AtomicBool::new(cancelled());
    // The stream's end wakes the timer at once. The timer reads external
    // cancellation and writes only the stop flag for this request.
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let (start, mut tried) = (Instant::now(), pace.untried());
    let deadline = start + limit;
    let scope = store.api_ledger().and_then(|ledger| ledger.capture(login.api_epoch(), name).map(|attempt| (ledger, attempt)));
    let mut got = std::thread::scope(|s| {
        let stop = &stop;
        s.spawn(move || {
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() || cancelled() {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                if wait.recv_timeout(left.min(Duration::from_millis(10))) != Err(RecvTimeoutError::Timeout) {
                    break;
                }
            }
        });
        // a guess is of no use late, and the recap has the records line:
        // each is sent once, never again
        let api = (login.route() == Route::Api).then(|| ApiRetry { name, deadline: Some(deadline), ledger: store.api_ledger(), epoch: login.api_epoch() });
        let once = matches!(kind, "suggest" | "recap");
        let got = send_on(url, login, session, &body, stop, &|| false, !once, &mut tried, api, |e| match e {
            Event::Text(d) => text.push_str(d),
            Event::ApiAttempt(ApiAttempt::Discard(_)) => text.clear(),
            _ => {}
        });
        drop(done);
        got
    });
    // a failed sign-in before the first try sent no request: none is kept
    if tried.tries > 0 {
        let row = store::Request { name, session, turn: now_ms(), seq: 0, kind, model, effort: sent.now };
        keep(store, &row, &mut got, &tried);
    }
    if let (Some((ledger, attempt)), Some(limits), Some(at)) = (scope, tried.api_limits, tried.api_observed) {
        ledger.report_at(attempt, name, model, limits, at);
    }
    match got {
        Ok(usage) => Ok((text, usage, tried.limits)),
        Err(Error::Stopped) if Instant::now() >= deadline && !cancelled() => Err(Error::Bad("the side question got no answer in time")),
        Err(e) => Err(tried.typed_error(e)),
    }
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    /// Sent only in a speed mode: none is the standard speed, as codex
    /// leaves it out (codex-rs core/src/client.rs at cc8ab2ea).
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<&'static str>,
    input: Input<'a>,
    tools: &'a RawValue,
    tool_choice: &'static str,
    parallel_tool_calls: bool,
    reasoning: Reasoning<'a>,
    store: bool,
    stream: bool,
    include: [&'static str; 1],
    prompt_cache_key: &'a str,
    /// The recap's cap; a side question and a guess send none.
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
}

/// A request's input: the session's instructions as its first developer
/// message, then the conversation's items. From GPT-6.2 the top-level
/// `instructions` go after the input and are billed uncached on every
/// request; the first developer message is in the cached prefix (OpenAI's
/// prompt caching guide). The message is in no stored list: each
/// request writes the same bytes from the kept instructions.
struct Input<'a> {
    instructions: &'a str,
    items: &'a [Box<RawValue>],
    rejected_images: &'a RejectedImages,
    /// The effort updates go too; without, they are left out.
    updates: bool,
}

impl Serialize for Input<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        #[derive(Serialize)]
        struct Text<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            text: &'a str,
        }
        #[derive(Serialize)]
        struct Developer<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            role: &'static str,
            content: [Text<'a>; 1],
        }
        let mut seq = s.serialize_seq(Some(self.items.len() + 1))?;
        seq.serialize_element(&Developer { kind: "message", role: "developer", content: [Text { kind: "input_text", text: self.instructions }] })?;
        let items = self.items.iter().filter(|i| self.updates || store::effort_of(i).is_none());
        if self.rejected_images.is_empty() {
            for item in items {
                seq.serialize_element(item)?;
            }
        } else {
            for item in items {
                match self.rejected_images.replacement(item) {
                    Some(projected) => seq.serialize_element(&projected)?,
                    None => seq.serialize_element(item)?,
                }
            }
        }
        seq.end()
    }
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

fn encrypted_reasoning(item: &RawValue) -> bool {
    #[derive(Deserialize)]
    struct Reasoning<'a> {
        #[serde(rename = "type", borrow)]
        kind: Cow<'a, str>,
        encrypted_content: Option<&'a RawValue>,
    }
    serde_json::from_str::<Reasoning>(item.get()).is_ok_and(|r| r.kind == "reasoning" && r.encrypted_content.is_some())
}

/// `v` as an item of the input.
pub(super) fn item(v: &Value) -> Box<RawValue> {
    // a Value always writes as JSON; a null in its place would be kept and
    // sent again in every request
    #[allow(clippy::expect_used)]
    RawValue::from_string(v.to_string()).expect("a Value is JSON")
}

pub(super) fn one_image(url: String, text: Option<&str>) -> Value {
    let image = serde_json::json!({"type": "input_image", "image_url": url, "detail": "high"});
    Value::Array(match text {
        Some(text) => vec![serde_json::json!({"type":"input_text", "text":text}), image],
        None => vec![image],
    })
}

/// A message item's role and parts, read when its text is needed.
#[derive(Deserialize)]
struct Message<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    role: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    content: Vec<Part<'a>>,
}

#[derive(Deserialize)]
struct Part<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    text: Option<Cow<'a, str>>,
}

/// The text of `raw` when it is a message of `role`: its parts of `kind`,
/// joined.
fn text_of(raw: &RawValue, role: &str, kind: &str) -> Option<String> {
    let m = serde_json::from_str::<Message>(raw.get()).ok().filter(|m| m.kind == "message" && m.role.as_deref() == Some(role))?;
    Some(m.content.iter().filter(|p| p.kind == kind).filter_map(|p| p.text.as_deref()).collect())
}

fn is_user(raw: &RawValue) -> bool {
    serde_json::from_str::<Item>(raw.get()).is_ok_and(|it| it.kind == "message" && it.role.as_deref() == Some("user"))
}

/// A failed call with a possible effect skips the rest of this reply.
/// This classification never gives permission to run a call.
fn read_only(p: &Pending) -> bool {
    let args = || serde_json::from_str::<Value>(&p.args).ok();
    match p.name.as_str() {
        "query" | "view_image" | "job_status" | "compare_shots" => true,
        "read" => args().is_some_and(|a| a["before"].is_i64()),
        "shell" => args().is_some_and(|a| {
            a["run_in_background"].as_bool() != Some(true)
                && a["command"].as_str().is_some_and(|command| crate::rules::read_exception(command, "plan").is_none())
        }),
        _ => false,
    }
}

impl Member<'_> {
    /// Its permission mode now, as [`Live`] says.
    fn mode(&self, fallback: &str) -> String {
        self.live.mode(fallback)
    }

    /// Runs call `p` in `mode` as `native::run` does, with this member's
    /// session, store and tools; an MCP call by the spec its tools hold.
    fn run(&mut self, p: &Pending, mode: &str, emit: &mut dyn FnMut(AgentEvent)) -> (Output, Option<Images>) {
        let specs: &RawValue = self.specs;
        let spec_of = |name: &str| mcp_specs(specs).into_iter().find(|t| t["name"] == name);
        let mut runner = Runner {
            name: self.name,
            provider: "openai",
            session: &self.session,
            dir: self.dir,
            data: self.data,
            store: self.store,
            tools: &mut *self.tools,
            no_images: self.no_images.as_deref(),
            browser_sites: p.name == "browser" && super::member::kept_browser(specs).as_ref().is_some_and(super::member::is_site_browser),
            mcp: self.mcp.map(|(dir, _)| dir),
            mcp_spec: &spec_of,
            answers: self.answers,
            stop: self.stop,
            live: self.live,
            jobs: self.live.jobs.get().filter(|_| crate::harness::native::run::offers_jobs(specs.get())),
        };
        runner.run_with_args(p, mode, emit, clean_citation_args)
    }

    /// Sends `body`, a request of `kind` (turn or compact), as `send`, and
    /// keeps it in openai_requests: its row's id, none when not kept, and
    /// the plan's usage its answer said.
    fn request(&mut self, kind: &str, set: &Settings, body: &[u8], on: impl FnMut(Event<'_>)) -> (Result<responses::Usage, Error>, Option<i64>, Vec<Limit>) {
        // a side question the plan's usage limit refused in this turn holds
        // the turn too: no try goes until the person chooses Retry, a 503's
        // next one neither
        let (store, session, turn) = (self.store, self.session.as_ref(), self.turn);
        let held = || store.side_refused(session, super::USAGE_LIMIT, turn).unwrap_or(false);
        let mut tried = set.pace().untried();
        let scope = store.api_ledger().and_then(|ledger| ledger.capture(self.login.api_epoch(), self.name).map(|attempt| (ledger, attempt)));
        let api =
            (self.login.route() == Route::Api).then(|| ApiRetry { name: self.name, deadline: None, ledger: store.api_ledger(), epoch: self.login.api_epoch() });
        let mut got = send_on(self.url, self.login, session, body, self.stop, &held, kind != "transition", &mut tried, api, on);
        self.retry = tried.retry(&got);
        self.status = if let Err(Error::Status(status, _)) = &got { Some(*status) } else { None };
        self.refusal = if let Err(Error::Status(400, why)) = &got { Some(why.clone()) } else { None };
        if let (Some((ledger, attempt)), Some(limits), Some(at)) = (scope, tried.api_limits, tried.api_observed) {
            ledger.report_at(attempt, self.name, set.model, limits, at);
        }
        // A hold or a failed sign-in before the first try sent no request.
        if tried.tries == 0 {
            return (got, None, tried.limits);
        }
        let row = store::Request { name: self.name, session, turn: self.turn, seq: self.seq, kind, model: set.model, effort: set.effort };
        let changed = kind == "turn" && got.is_ok() && self.history_route != tried.route;
        // a row not kept: the request is not sent again, and the turn goes
        // on; its end says Spend and task cost miss it
        let id = keep_on(self.store, &row, &mut got, &tried, changed)
            .inspect_err(|e| {
                self.unrecorded.0 = self.unrecorded.0.saturating_add(tried.tries);
                self.unrecorded.1 = e.to_string();
            })
            .ok();
        if changed && id.is_some() {
            self.history_route = tried.route;
        }
        self.seq += 1;
        (got, id, tried.limits)
    }

    /// Runs the turn for `text` on `items`, the conversation, which it adds
    /// to; tells `emit` what happens, the turn's end last. False: a write
    /// to the store failed, and `items` holds items the store does not.
    /// Read them again from the store before the next request.
    #[cfg(test)]
    pub fn turn(&mut self, text: &str, set: &Settings, items: &mut Vec<Box<RawValue>>, emit: &mut dyn FnMut(AgentEvent)) -> bool {
        self.turn_with_wake(text, None, None, &[], set, items, emit)
    }

    /// `told`: the background jobs whose ends `text` gives, kept read with
    /// it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn turn_with_wake(
        &mut self,
        text: &str,
        wake: Option<&crate::runtime::hub::QuestionWake>,
        read: Option<crate::runtime::hub::ReadMark>,
        told: &[&str],
        set: &Settings,
        items: &mut Vec<Box<RawValue>>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> bool {
        let text = attachment_hint(text, self.specs);
        let user = item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}));
        // Authentication can stop before the first request. Keep the user
        // item before that wait, including when a compaction comes first.
        // the read is stored with the user item and any saved answers, in
        // one transaction; /stop while it waits keeps none of them
        let stop = || self.stop.load(Ordering::Relaxed);
        let kept = match (wake, read) {
            (Some(wake), read) => wake.keep_native(&self.session, &user, told, read, stop),
            (None, Some(read)) => read.keep_native(&self.session, &user, told, stop),
            (None, None) => self.store.items_add_told(&self.session, std::slice::from_ref(&user), told).map(|()| true),
        };
        match kept {
            Ok(true) => {}
            Ok(false) => {
                emit(AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: TurnRetry::Never });
                return true;
            }
            Err(e) => {
                emit(AgentEvent::TurnEnd {
                    is_error: true,
                    cost: None,
                    window: 0,
                    error: format!("collab cannot keep the conversation: {e}"),
                    retry: TurnRetry::Never,
                });
                return true;
            }
        }
        if let Err(e) = self.web_check() {
            items.push(user);
            emit(AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: e, retry: TurnRetry::Never });
            return true;
        }
        if self.auto && self.history_route == self.login.route() && self.context.max(self.estimate) >= compact_at(set.window, self.login.route()) {
            if let Err(error) = self.compact_before(set, items, true, Some(&user), emit) {
                items.push(user);
                self.ended(error, emit);
                return true;
            }
        } else {
            items.push(user);
        }
        // items[kept..] are not in the store yet
        let mut kept = items.len();
        let mut pending: Vec<Pending> = Vec::new();
        let (mut said, mut thought) = (String::new(), String::new());
        let mut last = String::new();
        let mut resent = false;
        let mut transitioned = false;
        let mut image_retry = ImageRetry::default();
        loop {
            last.clear();
            // in plan mode, the bytes of `said` read line by line for the
            // stream, and whether they end in a plan block
            let (mut scanned, mut open) = (0, false);
            let mut streamed = said.len();
            // the calls this request writes, by output item: their cards
            // show what is whole of their arguments
            let mut writing: Vec<(String, String, String, PartialCall)> = Vec::new();
            // in plan mode, the last message: its plan block goes to the
            // group; a plan approved during the turn ends it
            let planning = self.mode(set.mode) == "plan";
            let sent = match self.next_effort(set, items, &mut kept) {
                Ok(sent) => sent,
                Err(e) => return self.end(format!("collab cannot keep the effort: {e}"), &items[kept..], emit),
            };
            let req = Request {
                model: set.model,
                service_tier: set.pace().tier(),
                input: Input { instructions: self.instructions, items, rejected_images: image_retry.projected(self.rejected_images), updates: sent.updates },
                tools: self.specs,
                tool_choice: "auto",
                parallel_tool_calls: true,
                reasoning: Reasoning { effort: sent.request, summary: "auto" },
                store: false,
                stream: true,
                include: ["reasoning.encrypted_content"],
                prompt_cache_key: &self.session,
                max_output_tokens: None,
            };
            let body = match serde_json::to_vec(&req) {
                Ok(b) => b,
                Err(e) => return self.end(format!("the request: {e}"), &items[kept..], emit),
            };
            let before = items.len();
            // the answer shows as kept once the store keeps it, not before
            let mut answered = false;
            let mut effort = None;
            let (mut got, request, limits) = self.request("turn", &Settings { effort: sent.now, ..*set }, &body, |e| match e {
                Event::Effort(level) => effort = Some(level),
                Event::ApiAttempt(ApiAttempt::Commit) => answered = true,
                Event::ApiAttempt(attempt) => {
                    if matches!(attempt, ApiAttempt::Discard(_)) {
                        items.truncate(before);
                        pending.clear();
                        said.clear();
                        thought.clear();
                        last.clear();
                        writing.clear();
                        (scanned, open) = (0, false);
                        streamed = 0;
                    }
                    emit(AgentEvent::ApiAttempt(attempt));
                }
                Event::CallStart { item, call, name } if !call.is_empty() => {
                    let mut partial = PartialCall::new(name);
                    let shown = crate::harness::native::run::shown_name(name, &partial);
                    emit(partial.preview(call, shown, true));
                    writing.retain(|(seen, ..)| seen != item);
                    writing.push((item.to_owned(), call.to_owned(), name.to_owned(), partial));
                }
                Event::CallStart { .. } => emit(AgentEvent::RequestState(RequestState::Progress)),
                Event::CallDelta { item, delta } => {
                    let mut changed = writing.iter_mut().find(|(i, ..)| i == item);
                    if changed.as_mut().is_some_and(|(.., args)| !args.feed(delta)) {
                        changed = None;
                    }
                    match changed {
                        Some((_, id, name, args)) => {
                            let tool = crate::harness::native::run::shown_name(name, args);
                            emit(args.preview(id, tool, false));
                        }
                        None => emit(AgentEvent::RequestState(RequestState::Progress)),
                    }
                }
                Event::Resending(on) => emit(AgentEvent::Resending(on)),
                Event::Retrying(text) => emit(AgentEvent::RequestRetry(text)),
                Event::RequestState(state) => emit(AgentEvent::RequestState(state)),
                Event::Text(d) if planning => {
                    // whole lines only: a tag line shows nothing once whole
                    said.push_str(d);
                    let mut shown = String::new();
                    while let Some(n) = said[scanned..].find('\n') {
                        let line = &said[scanned..=scanned + n];
                        if plan_line(&mut open, line) {
                            shown.push_str(&crate::text::citations::strip(line));
                        }
                        scanned += n + 1;
                    }
                    if !shown.is_empty() {
                        emit(AgentEvent::Delta(shown));
                    } else {
                        emit(AgentEvent::RequestState(RequestState::Progress));
                    }
                }
                Event::Text(d) => {
                    said.push_str(d);
                    let shown = crate::text::citations::delta(&said, &mut streamed, false);
                    if !shown.is_empty() {
                        emit(AgentEvent::Delta(shown.into_owned()));
                    } else {
                        emit(AgentEvent::RequestState(RequestState::Progress));
                    }
                }
                Event::Summary(d) => {
                    thought.push_str(d);
                    emit(AgentEvent::Preview(Preview::ThoughtDelta(d.to_owned())));
                }
                // a paragraph each: the titles do not run into one another
                Event::SummaryPart => {
                    if !thought.is_empty() {
                        thought.push_str("\n\n");
                        emit(AgentEvent::Preview(Preview::ThoughtDelta("\n\n".into())));
                    }
                }
                Event::Item(raw, timing) => {
                    emit(AgentEvent::RequestState(RequestState::Progress));
                    let Ok(it) = serde_json::from_str::<Item>(raw.get()) else { return };
                    match &*it.kind {
                        "message" if !said.is_empty() && planning => {
                            // the plan goes on its card; the rest shows
                            last = crate::text::citations::strip_owned(std::mem::take(&mut said));
                            (scanned, open) = (0, false);
                            let shown = unplanned(&last);
                            if !shown.trim().is_empty() {
                                emit(AgentEvent::Text(shown));
                            }
                        }
                        "message" if !said.is_empty() => {
                            let tail = crate::text::citations::delta(&said, &mut streamed, true);
                            if !tail.is_empty() {
                                emit(AgentEvent::Delta(tail.into_owned()));
                            }
                            emit(AgentEvent::Text(crate::text::citations::strip_owned(std::mem::take(&mut said))));
                            streamed = 0;
                        }
                        "reasoning" if !thought.is_empty() => emit(AgentEvent::Thinking(std::mem::take(&mut thought))),
                        "function_call" => pending.push(Pending {
                            id: it.call_id.map(Cow::into_owned).unwrap_or_default(),
                            name: it.name.map(Cow::into_owned).unwrap_or_default(),
                            args: it.arguments.map(Cow::into_owned).unwrap_or_default(),
                        }),
                        // the service ran it: a line on the screen, no call
                        // of collab's to run
                        "web_search_call" => {
                            let (name, input) = web_call(raw);
                            emit(AgentEvent::RemoteTool { name, input, timing });
                        }
                        _ => {}
                    }
                    items.push(raw.to_owned());
                }
                // send takes them
                Event::Status(_) | Event::Code(_) | Event::Limits(_) | Event::ApiLimits(_) | Event::ApiFailure(_) | Event::RemoteTool => {}
            });
            if !limits.is_empty() {
                emit(AgentEvent::Limits(limits));
            }
            drop(body);
            self.default_effort(sent, effort);
            if self.effort_refused(set.model, sent, &got) {
                continue;
            }
            match image_retry.observe(self, &got, &items[..before], sent.updates) {
                Ok(true) => {
                    pending.clear();
                    said.clear();
                    thought.clear();
                    continue;
                }
                Ok(false) => {}
                Err(e) => {
                    items.truncate(before);
                    pending.clear();
                    got = Err(Error::Failed(format!("collab cannot keep the rejected image: {e}")));
                    // the answer it took is dropped: the screen drops it too
                    if std::mem::take(&mut answered) {
                        emit(AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
                    }
                }
            }
            if matches!(got, Err(Error::EncryptedReasoning))
                && !transitioned
                && items.len() == kept
                && self.history_route != self.login.route()
                && items.iter().any(|i| encrypted_reasoning(i))
            {
                transitioned = true;
                match self.transition(set, items, emit) {
                    Ok(()) => {
                        kept = items.len();
                        continue;
                    }
                    Err(error) => return self.end(error, &items[kept..], emit),
                }
            }
            // the service refused the web search: no session of this
            // sign-in gets it again, and nothing is sent again; this
            // session's next turn goes on without it
            if let Some(why) = &self.refusal
                && has_web(self.specs)
                && responses::for_web(why)
            {
                let why = format!("HTTP 400: {why}");
                let said = self.web_refused(&why);
                return self.end(format!("web_search refused: {why}. {said}"), &items[kept..], emit);
            }
            // the service refused an MCP tool's spec: it would refuse each
            // request of the session, which goes on without MCP tools
            if let Some(why) = &self.refusal
                && let Some(tool) = mcp_refused(why, self.specs)
            {
                let why = format!("HTTP 400: {why}");
                let said = self.mcp_drop();
                return self.end(format!("The model's service refused MCP tool {tool}: {why}. {said}"), &items[kept..], emit);
            }
            // full before COMPACT_AT showed it (after a resume, context is
            // 0): compacted, the request goes once more
            if matches!(got, Err(Error::Full)) && !resent && self.auto {
                resent = true;
                pending.clear();
                said.clear();
                thought.clear();
                if let Err(error) = self.compact(set, items, true, emit) {
                    return self.end(error, &items[kept..], emit);
                }
                kept = items.len();
                continue;
            }
            let failed = match got {
                Ok(usage) => {
                    (self.context, self.estimate) = (usage.input + usage.output, 0);
                    emit(AgentEvent::Context(self.context, cache_ttl(self.login.route(), set.model, &usage)));
                    // the service took the web search: each new session of
                    // this sign-in gets it now, once this run says so
                    if !*self.web_ok
                        && has_web(self.specs)
                        && let Some(s) = self.login.sign_in()
                    {
                        *self.web_ok = self.store.web_took(&s).is_ok();
                    }
                    None
                }
                Err(Error::Stopped) => Some(String::new()),
                Err(e) => Some(e.to_string()),
            };
            // the round is kept before its calls run: collab may end while
            // one runs, and a resume answers it from calls (member.rs)
            if let Err(e) = self.store.items_add(&self.session, &items[kept..]) {
                // all or none is kept: the answer is gone from the screen,
                // no call of it runs, and the member reads the store again
                // (member.rs); a retry would pay for the request again
                if answered {
                    emit(AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
                }
                items.truncate(kept);
                let mut error = failed.unwrap_or_default();
                if !error.is_empty() {
                    error.push('\n');
                }
                error.push_str(&format!("collab cannot keep the conversation: {e}"));
                emit(AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry: TurnRetry::Never });
                return false;
            }
            kept = items.len();
            if answered {
                emit(AgentEvent::ApiAttempt(ApiAttempt::Commit));
            }
            let called = !pending.is_empty();
            image_retry = ImageRetry::default();
            // every call the model made gets its output, run or not, or
            // the next request is refused for a call with none. Run calls
            // one at a time, including calls that wait for approval.
            let mut failed_call = None;
            // what is recorded of each, and the task the member has, read
            // again after a call that can change it
            let mut made = Vec::with_capacity(pending.len());
            let mut task = None;
            for p in pending.drain(..) {
                let browser = p.name == "browser";
                let class = class(&p.name, &p.args);
                let on = *task.get_or_insert_with(|| self.store.last_claimed(self.name).ok().flatten());
                if class == Class::Collab {
                    task = None;
                }
                let (out, image) = if failed.is_some() || self.stop.load(Ordering::Relaxed) {
                    (error(format!("{} not run: the turn stopped before the call.", p.name)), None)
                } else if self.live.steered() {
                    // the person's message goes first: a call after it may
                    // rest on what it says
                    (error(crate::harness::native::run::steered_out(&p.name)), None)
                } else if let Some(name) = &failed_call {
                    (error(format!("{} not run: an earlier {name} call failed.", p.name)), None)
                } else {
                    let mode = self.mode(set.mode);
                    let result = self.run(&p, &mode, emit);
                    if result.0.is_error && !read_only(&p) {
                        failed_call = Some(p.name);
                    }
                    result
                };
                // an image goes as codex's view_image gives it: the output's
                // content, and its text only to the screens
                let sent = (browser || !matches!(image, Some(Images::One(_)))).then_some(out.text.as_str());
                made.push(store::ToolCall::ended(on, class, sent.map_or(0, str::len), out.is_error));
                let output = match image {
                    Some(Images::One(url)) => one_image(url, sent),
                    Some(Images::Pair(images)) => {
                        let [before, after] = images.map(|bytes| {
                            let mut url = "data:image/png;base64,".to_owned();
                            crate::text::base64(&bytes, &mut url);
                            serde_json::json!({"type": "input_image", "image_url": url, "detail": "high"})
                        });
                        Value::Array(vec![serde_json::json!({"type": "input_text", "text": out.text}), before, after])
                    }
                    None => Value::String(out.text),
                };
                items.push(item(&serde_json::json!({"type": "function_call_output", "call_id": p.id, "output": output})));
            }
            let made = store::ToolCalls { member: self.name, request, calls: &made };
            // the plan, as Codex's plan mode gives it: an Ask nothing waits
            // for, so the turn ends while the plan waits for its approval
            if failed.is_none()
                && !called
                && self.mode(set.mode) == "plan"
                && let Some(plan) = proposed(&last)
            {
                let request_id = format!("{PLAN_ASK}{}", items.len());
                emit(AgentEvent::Ask {
                    request_id,
                    tool: "ExitPlanMode".into(),
                    input: serde_json::json!({ "plan": plan }),
                    suggestions: Value::Null,
                    why: String::new(),
                });
            }
            // a move a Steer message asked for failed: the turn ends, and
            // the message goes as any other
            if let Some(error) = failed.or_else(|| (!called || self.stop.load(Ordering::Relaxed) || self.live.steer_broke()).then(String::new)) {
                return self.end_called(error, &items[kept..], Some(&made), emit);
            }
            // the ends of background jobs since, before the next request,
            // and then the person's Steer messages
            let ended = crate::harness::native::jobs::waiting(self.live);
            if !ended.is_empty() {
                let text = crate::harness::native::jobs::message(&ended);
                items.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]})));
            }
            let steered = self.live.steer_take();
            if !steered.is_empty() {
                let text = crate::harness::native::run::steer_text(&steered);
                items.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]})));
            }
            // the calls ran: their kept results answer them on a read again
            let added = self.store.items_add_called(&self.session, &items[kept..], &crate::harness::native::jobs::ids(&ended), Some(&made));
            crate::harness::native::jobs::settle(self.live, ended);
            match &added {
                Ok(()) => steered.iter().for_each(|(post, _)| emit(AgentEvent::SteerTaken(*post))),
                Err(_) => self.live.steer_put_back(steered),
            }
            if let Err(e) = added {
                emit(AgentEvent::TurnEnd {
                    is_error: true,
                    cost: None,
                    window: 0,
                    error: format!("collab cannot keep the conversation: {e}"),
                    retry: TurnRetry::Never,
                });
                return false;
            }
            if self.auto
                && self.context >= compact_at(set.window, self.login.route())
                && let Err(error) = self.compact(set, items, true, emit)
            {
                self.ended(error, emit);
                return true;
            }
            kept = items.len();
        }
    }

    /// Ends the turn with `error` (none: it went well or was stopped), the
    /// items it has not kept yet written first; false if they are not.
    /// The request loop owns automatic retries for OpenAI.
    fn end(&self, error: String, new: &[Box<RawValue>], emit: &mut dyn FnMut(AgentEvent)) -> bool {
        self.end_called(error, new, None, emit)
    }

    /// `end`, with the record of the calls whose outputs are in `new`.
    fn end_called(&self, mut error: String, new: &[Box<RawValue>], calls: Option<&store::ToolCalls>, emit: &mut dyn FnMut(AgentEvent)) -> bool {
        let kept = self.store.items_add_called(&self.session, new, &[], calls);
        if let Err(e) = &kept {
            if !error.is_empty() {
                error.push('\n');
            }
            error.push_str(&format!("collab cannot keep the conversation: {e}"));
        }
        self.ended(error, emit);
        kept.is_ok()
    }

    /// Ends the turn with `error` (none: it went well or was stopped): a
    /// failure first says the status its last request failed with.
    pub fn ended(&self, error: String, emit: &mut dyn FnMut(AgentEvent)) {
        if let Some(status) = self.status.filter(|_| !error.is_empty()) {
            emit(AgentEvent::FailStatus(status));
        }
        emit(AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: None, window: 0, error, retry: self.retry });
    }
}

#[cfg(test)]
pub(super) mod fake;
#[cfg(all(test, unix))]
pub(crate) mod tests;
