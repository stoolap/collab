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

//! An OpenAI member as collab drives it: no process, a thread
//! of its own that runs each turn (`turn`), told what to do on a channel.
//! /stop sets its stop flag, which the stream and a running command read;
//! its end ends the thread, and a panic in a turn ends only this member.

use std::borrow::Cow;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use serde_json::Value;
use serde_json::value::RawValue;

use super::auth::{self, Failure, Login};
use super::rollout;
use super::turn::{Answered, Live, Member, Pace, Settings, WEB, WEB_SOURCES, item};
use crate::harness::native;
use crate::harness::native::Tools;
pub use crate::harness::native::prompt::estimated_tokens;
use crate::harness::native::prompt::{self, AGENTS_HEAD, BASE, Collab};
use crate::harness::native::thread::{Cmd, ENDED, Handle};
use crate::harness::{EffortChange, Features, Launch, SideAnswer, SideQuestion, SideRun, Speed, Started, runs_watched};
use crate::runtime::member::{AgentEvent, TurnRetry, sign_in::Provider};
use crate::store::{self, Session};

/// Its models are the ones the signed-in plan lists: with no
/// sign-in, the pickers show none and `accepts` takes none.
pub(crate) const FEATURES: Features = Features {
    prefix: crate::model_names::OPENAI_MODEL,
    icon: "provider:openai",
    models: &[],
    listed: Some(super::models::listed),
    versions: &[],
    // kept as openai/<slug>: the prefix picks the program
    bare_aliases: false,
    diff_by_command: true,
    auto_compact: true,
    plan_price: Some("Using ChatGPT plan"),
    plan_mode_tool: true,
    context: false,
    context_total_only: None,
    rewind: true,
    jobs: true,
    steer_jobs: true,
    suggestions: true,
    side_chat: Some(&crate::harness::SideChat { prepare: btw }),
    recap: Some(recap),
    records_requests: true,
    idle_compaction: false,
    plan_marker: None,
    mode: None,
    bare_model: false,
    prompt_attested: true,
    stop_ends_start: false,
    trust_blocks_start: false,
    lost_session: None,
    mcp_news: crate::harness::McpNews::Own,
    move_lines_asks: false,
    always_allow: true,
    billing: crate::harness::Billing::Collab,
    turn_tokens: false,
    turns_usage: false,
    efforts: None,
    default_effort: Some("default · OpenAI model default"),
    speed: Some(super::models::speed),
    effort_change: Some(|model, api| match api {
        false => EffortChange::MayLoseCache,
        true if super::models::takes_effort_updates(model, auth::Route::Api) => EffortChange::KeepsCache,
        true => EffortChange::LosesCache,
    }),
    catalog_ids: false,
};

/// The name a request's `model` field carries: a kept model without its
/// "openai/", or its old alias: a session begun on either goes on
/// with the same bytes.
fn slug(model: &str) -> &str {
    model.strip_prefix(FEATURES.prefix).or_else(|| model.strip_prefix(crate::model_names::OLD_MODEL)).unwrap_or(model)
}

pub(super) fn new_session() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{}{nanos:x}-{:x}", crate::model_names::OPENAI_SESSION, std::process::id())
}

/// Model `model`'s context window ("openai/gpt-6-sol") on `route`: the API
/// list's on the API route, the kept plan list's on the plan route, 0 for
/// a model the list does not know. A member's card has it before its first
/// turn after a restart.
pub fn window(model: &str, route: auth::Route) -> u64 {
    windows(slug(model), route).0.unwrap_or(0)
}

/// The window and default effort of model `slug` on `route`.
fn windows(slug: &str, route: auth::Route) -> (Option<u64>, Option<&'static str>) {
    if route == auth::Route::Api { super::models::api_model(slug) } else { (super::models::window(slug), None) }
}

/// The tools a session keeps sending: `kept`, or those of before view_image
/// (no view_image) if it kept none or they are not JSON.
fn kept_tools(kept: Option<String>) -> Box<RawValue> {
    kept.and_then(|t| RawValue::from_string(t).ok()).unwrap_or_else(|| tools(false, false))
}

/// `tools_with` no MCP tool: a session's tools before its first turn
/// offers them.
fn tools(images: bool, web: bool) -> Box<RawValue> {
    tools_with(images, web, &[], false, false, false, false)
}

/// The tools the model is given: its own (view_image if `images`), then
/// collab's in `mcp::TOOLS`'s order, but `wait` (collab runs the member),
/// then `mcp`, the MCP tools' specs; then the service's web search if
/// `web`. Made the same for a turn, a turn in plan mode and a side
/// question, so the prompt cache serves all.
fn tools_with(images: bool, web: bool, mcp: &[Value], questions: bool, job_status: bool, task_edits: bool, compare_shots: bool) -> Box<RawValue> {
    let mut collab: Vec<Value> = prompt::collab_tools(images, questions, task_edits, compare_shots)
        .iter()
        .map(|t| serde_json::json!({"type": "function", "name": t["name"], "description": t["description"], "strict": false, "parameters": t["inputSchema"]}))
        .collect();
    if job_status && let Ok(spec) = serde_json::from_str(prompt::JOB_STATUS) {
        collab.push(spec);
    }
    if mcp.iter().any(is_site_browser) {
        crate::runtime::mcp::with_site_asks(&mut collab);
    }
    collab.extend_from_slice(mcp);
    super::turn::specs(&collab, images, web)
}

fn browser_spec() -> Value {
    use crate::runtime::mcp::Query;
    browser_spec_of(if crate::platform::browser::SITE_SUPPORTED { Query::Site } else { Query::Visual })
}

fn browser_spec_of(set: crate::runtime::mcp::Query) -> Value {
    let mut spec = crate::runtime::mcp::browser_spec_of(set);
    let parameters = spec["inputSchema"].take();
    serde_json::json!({"type":"function", "name":spec["name"], "description":spec["description"], "strict":false, "parameters":parameters})
}

pub(super) fn has_questions(specs: &RawValue) -> bool {
    has_function(specs, "ask")
}

pub(super) fn kept_browser(specs: &RawValue) -> Option<Value> {
    let mut all: Vec<Value> = serde_json::from_str(specs.get()).ok()?;
    let Value::Array(tools) = all.first_mut()?.get_mut("tools")?.take() else { return None };
    tools.into_iter().find(|t| t["name"] == "browser" && t["type"] == "function")
}

pub(super) fn is_site_browser(spec: &Value) -> bool {
    spec["name"] == "browser" && spec["description"].as_str().is_some_and(|description| description.contains(crate::runtime::mcp::SITE_DESCRIPTION))
}

fn has_function(specs: &RawValue, name: &str) -> bool {
    serde_json::from_str::<Vec<Value>>(specs.get())
        .is_ok_and(|list| list.iter().any(|t| t["type"] == "namespace" && t["tools"].as_array().is_some_and(|tools| tools.iter().any(|t| t["name"] == name))))
}

pub(super) fn has_task_edits(specs: &RawValue) -> bool {
    serde_json::from_str::<Vec<Value>>(specs.get()).is_ok_and(|list| {
        list.iter().filter_map(|t| t["tools"].as_array()).flatten().any(|t| t["name"] == "post" && t["parameters"]["properties"]["retry"].is_object())
    })
}

/// What the thread works with, made before it starts so a failure is the
/// start's error.
struct Own {
    name: String,
    dir: PathBuf,
    data: PathBuf,
    /// Where its requests go: the service, or a test's fake one.
    url: String,
    session: String,
    history_route: auth::Route,
    /// The session's kept instructions and tools (turn::Member).
    instructions: String,
    specs: Box<RawValue>,
    /// Why view_image refuses in this run: the service refused an image.
    no_images: Option<String>,
    rejected_images: super::turn::RejectedImages,
    efforts: super::turn::Efforts,
    /// The person's MCP server settings and the project's identity.
    mcp: Option<(PathBuf, u64)>,
    /// A new session that has sent nothing: its first turn adds the MCP
    /// tools the person approved to its tools, which then stay as they
    /// are for the session.
    mcp_due: bool,
    /// turn::Member's `web_ok`.
    web_ok: bool,
    /// What its fresh instructions are made of, besides its name and dir.
    place: String,
    root: PathBuf,
    model: Option<String>,
    effort: Option<String>,
    speed: Option<Speed>,
    mode: String,
    /// OpenAi::live: over `mode` while it says so.
    live: Arc<Live>,
    login: SignIn,
    store: Session,
    /// The tokens its context held after the last answer; at its start,
    /// its session's last answer's, 0 after a compaction or with none.
    context: u64,
    /// turn::Member's `estimate`: what its conversation holds while no
    /// answer has measured it.
    estimate: u64,
    /// A full context compacts itself: turn::Member's `auto`.
    auto: bool,
    /// A write to the store failed: the conversation is read again from
    /// the store before the next request.
    unkept: bool,
    collab: Collab,
}

/// A worker's sign-in request. The screen can start it before the first
/// message arrives. Only a turn's own token operation waits for the reply.
struct SignIn {
    ix: usize,
    events: Sender<(usize, AgentEvent)>,
    reply: Reply,
    starting: bool,
    login: auth::Loaded,
    managed: Option<Option<Arc<crate::runtime::hub::Hub>>>,
}

enum Reply {
    NotAsked,
    Waiting(Receiver<()>, Instant),
    Cancelled,
}

const SIGN_IN_TIME: Duration = Duration::from_secs(600);
const SIGN_IN_STOPPED: &str = "OpenAI: sign-in stopped; run `collab login openai`";

impl SignIn {
    fn load(&self) -> auth::Loaded {
        match &self.managed {
            Some(hub) => auth::effective(hub.as_ref()).map_err(Failure::from)?.1,
            None => auth::signed_in(),
        }
    }

    fn prepare(&mut self) -> Result<(), Failure> {
        if self.managed.is_some() {
            self.login = self.load();
        }
        match &self.login {
            Err(why @ Failure::Other(_)) => Err(why.clone()),
            // The turn saves the user's message before access can wait for sign-in.
            Err(Failure::SignIn(_)) | Ok(_) => Ok(()),
        }
    }

    fn reload(&mut self) -> Result<(), Failure> {
        let next = self.load()?;
        // A turn that waited for sign-in already has its model and body.
        // A newly saved API key can start the next turn, not this plan turn.
        if self.route() != next.route() {
            return Err("The OpenAI credential changed. Send the request again.".into());
        }
        self.login = Ok(next);
        self.reply = Reply::NotAsked;
        Ok(())
    }

    fn ask(&mut self, why: &Failure) {
        if matches!(self.reply, Reply::NotAsked) {
            let (reply, rx) = mpsc::channel();
            let _ = self.events.send((self.ix, AgentEvent::LoginNeeded(Provider::Codex, why.need(), reply)));
            self.reply = Reply::Waiting(rx, Instant::now() + SIGN_IN_TIME);
        }
    }

    /// Closes a window the start opened that no turn waited on yet: a
    /// /stop can end the turn before its request asks for access. True if
    /// one was open.
    fn close(&mut self) -> bool {
        let open = matches!(self.reply, Reply::Waiting(..));
        if open {
            self.reply = Reply::Cancelled;
        }
        open
    }

    /// The end of a turn /stop ended before it waited on a window: one the
    /// start opened closes, and the turn ends as that wait does.
    fn stopped(&mut self) -> AgentEvent {
        let error = if self.close() { SIGN_IN_STOPPED.into() } else { String::new() };
        AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: None, window: 0, error, retry: TurnRetry::Never }
    }

    fn recover(&mut self, why: &Failure, stop: &AtomicBool) -> Result<(), Failure> {
        let stopped = || Failure::SignIn(SIGN_IN_STOPPED.into());
        if stop.load(Ordering::Acquire) {
            self.reply = Reply::Cancelled;
            return Err(stopped());
        }
        if matches!(self.reply, Reply::Cancelled) {
            // A new wake must not open a window again after cancellation.
            // A separate sign-in can still give it a usable login.
            return self.reload();
        }
        self.ask(why);
        if let Reply::Waiting(rx, end) = std::mem::replace(&mut self.reply, Reply::Cancelled) {
            while !stop.load(Ordering::Acquire) {
                let left = end.saturating_duration_since(Instant::now());
                match rx.recv_timeout(left.min(Duration::from_millis(50))) {
                    Ok(()) if !stop.load(Ordering::Acquire) => {
                        return self.reload();
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) if left.is_zero() => {
                        return Err(Failure::SignIn("OpenAI: sign-in timed out; run `collab login openai`".into()));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => break,
                }
            }
        }
        Err(stopped())
    }
}

impl Login for SignIn {
    fn route(&self) -> auth::Route {
        self.login.as_ref().map_or(auth::Route::Plan, |login| login.route())
    }

    fn api_epoch(&self) -> Option<u64> {
        self.login.as_ref().ok()?.api_epoch()
    }

    fn access(&mut self, stop: &AtomicBool) -> Result<String, Failure> {
        let got = match &mut self.login {
            Ok(login) => login.access(stop),
            Err(error) => Err(error.clone()),
        };
        if let Err(why @ Failure::SignIn(_)) = &got {
            if self.starting {
                self.login = Err(why.clone());
                return got;
            }
            self.recover(&why.clone(), stop)?;
            if let Ok(login) = &mut self.login {
                return login.access(stop);
            }
        }
        got
    }

    fn refused(&mut self, token: &str, stop: &AtomicBool) -> Result<bool, Failure> {
        let got = self.login.as_mut().map_err(|failure| failure.clone())?.refused(token, stop);
        if let Err(why @ Failure::SignIn(_)) = &got {
            self.recover(&why.clone(), stop)?;
            // This 401 rejected the request before its stream started.
            return Ok(true);
        }
        got
    }

    fn keep(&mut self, stop: &AtomicBool, write: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        self.login.as_mut().map_err(|failure| failure.clone())?.keep(stop, write)
    }

    fn sign_in(&self) -> Option<String> {
        self.login.as_ref().ok()?.sign_in()
    }

    fn quota_id(&self) -> Option<super::QuotaId> {
        self.login.as_ref().ok()?.quota_id()
    }
}

/// The instructions and tools of `session`, as kept, else `fresh` ones,
/// kept now; and whether its first turn offers the MCP tools. A session
/// with no items has sent no request yet: it is offered them, though a
/// start before kept its tools, as no offer may have followed.
fn prompt(
    store: &Session,
    session: &str,
    items: &[Box<RawValue>],
    fresh: impl FnOnce() -> (String, Box<RawValue>),
) -> io::Result<(String, Box<RawValue>, bool)> {
    let (instructions, specs) = match store.prompt_of(session).map_err(io::Error::other)? {
        Some((kept, tools)) => (kept, kept_tools(tools)),
        // a new session, or one from before they were kept
        None => {
            let (fresh, specs) = fresh();
            store.prompt_set(session, &fresh, Some(specs.get())).map_err(io::Error::other)?;
            (fresh, specs)
        }
    };
    Ok((instructions, specs, items.is_empty()))
}

/// Starts member `l` on a thread of its own; its events come on `tx` as
/// `ix`'s. It goes on with the conversation kept for its session, or a
/// codex thread's from its rollout; else it begins a new one.
pub fn start(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    let (url, login) = auth::effective(l.hub).map_err(io::Error::other)?;
    let login = match login {
        Err(Failure::Other(error)) => return Err(io::Error::other(String::from(error))),
        login => login,
    };
    let home = rollout::home().ok_or_else(|| io::Error::other("no home directory for codex's threads"))?;
    let db = stoolap::Database::open(&l.paths.dsn).map_err(io::Error::other)?;
    let store = Session::new(db).map_err(io::Error::other)?.with_api_spend(l.hub.map(|h| &h.api_spend));
    let (session, items, gone) = match (l.session, l.rewind_at) {
        (Some(s), Some(at)) => fork(&store, s, at, new_session)?,
        _ => resume(&store, &home, l.session, new_session)?,
    };
    let user = crate::platform::paths::user_home();
    let skills = super::skills::discover(user.as_deref(), l.dir, &l.paths.root);
    let (instructions, specs, mcp_due) = prompt(&store, &session, &items, || {
        let web = super::turn::web_offer(&store, login.as_ref().ok().and_then(|l| l.sign_in()).as_deref(), &session);
        let brief = prompt::brief(l.name, runs_watched(&l.paths.data, l.name));
        let instructions = prompt::instructions_with_skills(&instruction_base(web, true), &brief, l.place, l.dir, &l.paths.root, skills.prompt());
        let browser = (items.is_empty() && l.hub.is_some() && crate::browser::available()).then(browser_spec);
        (instructions, tools_with(true, web, browser.as_slice(), items.is_empty() && l.hub.is_some(), items.is_empty(), items.is_empty(), items.is_empty()))
    })?;
    let (cmds, rx) = mpsc::channel();
    let (answers, answered) = mpsc::channel();
    let (stop, hint) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let cut = Arc::new(AtomicU64::new(0));
    let (tx, flag, hint_, cut_) = (tx.clone(), stop.clone(), hint.clone(), cut.clone());
    let thread_name = format!("openai-{}", l.name);
    // the conversation it goes on with, unmeasured until its first answer:
    // a full one compacts before its first request, not after the service
    // refuses it
    let estimate = estimated_context(&instructions, &specs, &items);
    let questions = has_questions(&specs);
    let task_edits = has_task_edits(&specs);
    let quick_tasks = prompt::has_quick_tasks(&specs);
    let mut own = Own {
        name: l.name.to_owned(),
        dir: l.dir.to_path_buf(),
        data: l.paths.data.clone(),
        url: format!("{url}/responses"),
        history_route: store.request_route(&session).map_err(io::Error::other)?.unwrap_or_default(),
        rejected_images: super::turn::RejectedImages::load(&store, &session)?,
        efforts: super::turn::Efforts::load(&store, &session).map_err(io::Error::other)?,
        session,
        instructions,
        specs,
        no_images: None,
        mcp: l.hub.and_then(|h| h.mcp()).map(|dir| (dir.to_owned(), crate::platform::paths::project_id(&l.paths.root))),
        mcp_due,
        web_ok: false,
        place: l.place.to_owned(),
        root: l.paths.root.clone(),
        model: l.model.map(str::to_owned),
        effort: l.effort.map(str::to_owned),
        speed: l.speed,
        mode: l.mode.to_owned(),
        // started while its plan waits: plan until collab sets a mode
        live: Arc::new(Live {
            planning: AtomicBool::new(l.mode == "plan"),
            quick_tasks: AtomicBool::new(quick_tasks),
            moves: l.hub.map(|hub| hub.moves.clone()).unwrap_or_default(),
            forward: l.hub.map(|hub| hub.personal_mcp.clone()).unwrap_or_default(),
            ..Live::default()
        }),
        login: SignIn { ix, events: tx.clone(), reply: Reply::NotAsked, starting: true, login, managed: Some(l.hub.cloned()) },
        store,
        context: 0,
        estimate,
        auto: true,
        unkept: false,
        // it joins the group here: one already connected is the start's error
        collab: Collab(
            l.hub
                .map(|h| {
                    crate::runtime::server::Local::join(h.clone(), l.paths, l.name).map(|local| local.with_questions(questions).with_task_edits(task_edits))
                })
                .transpose()?,
        ),
    };
    let job_store = Session::new(stoolap::Database::open(&l.paths.dsn).map_err(io::Error::other)?).map_err(io::Error::other)?;
    let _ = own.live.jobs.set(native::jobs::Jobs::new(ix, tx.clone(), job_store, &own.session, native::jobs::Jobs::dir(&l.paths.data, l.name)));
    let live = own.live.clone();
    let hub = l.hub.cloned();
    let thread = crate::platform::log::spawn(std::thread::Builder::new().name(thread_name), move || {
        // Keep admission until the worker drops its session. A previously
        // stopped member can still be unwinding when shutdown begins.
        let _work = match &hub {
            Some(hub) => match hub.admit() {
                Some(work) => Some(work),
                None => return,
            },
            None => None,
        };
        let _ = tx.send((ix, AgentEvent::Skills(skills.names())));
        // the models the plan lists, once as it starts: a
        // failure keeps the list before; a login's or the service's shows
        // in its first turn
        if own.login.route() == auth::Route::Plan {
            let _ = super::models::refresh(&url, &mut own.login, &flag);
        }
        own.login.starting = false;
        let _ = tx.send((ix, AgentEvent::Session(own.session.clone())));
        if let (Err(why), false) = (&own.login.login, flag.load(Ordering::Acquire)) {
            let why = why.clone();
            own.login.ask(&why);
        }
        if let Some(why) = gone {
            let _ = tx.send((ix, AgentEvent::SessionGone(why)));
        }
        // the point before its first message here
        if let Some(id) = reply_id(&items) {
            let _ = tx.send((ix, AgentEvent::Reply(id)));
        }
        // the ends of jobs a restart stopped, or that it did not read
        if own.live.jobs.get().is_some_and(|jobs| jobs.load()) {
            let _ = tx.send((ix, AgentEvent::JobEnded));
        }
        run(own, items, &rx, &answered, &flag, &hint_, &cut_, &mut |e| {
            let _ = tx.send((ix, e));
        });
        let _ = tx.send((ix, AgentEvent::Exited));
    })?;
    Ok(Started {
        proc: Box::new(Handle::new(cmds, answers, stop, hint, cut, live, thread)),
        prompt: None,
        first_note_brief: None,
        resuming: false,
        other_address: false,
    })
}

/// What member `name`'s model is told before its conversation, now: its
/// place in the group, its worktree `dir`'s AGENTS.md (else `root`'s) and
/// the skills of the user (their home, read here) and of the project; how to
/// use the web if it has the web search.
fn instructions(name: &str, data: &Path, place: &str, dir: &Path, root: &Path, web: bool, sources: bool) -> String {
    let home = crate::platform::paths::user_home();
    instructions_at(&prompt::brief(name, runs_watched(data, name)), place, dir, root, web, sources, home.as_deref())
}

/// [`instructions`], with the user's skills under `home`: native's, with
/// the web's line after BASE when it has the web search.
fn instructions_at(brief: &str, place: &str, dir: &Path, root: &Path, web: bool, sources: bool, home: Option<&Path>) -> String {
    prompt::instructions_at(&instruction_base(web, sources), brief, place, dir, root, home)
}

fn instruction_base(web: bool, sources: bool) -> Cow<'static, str> {
    if web { Cow::Owned(format!("{BASE}{WEB}{}", if sources { WEB_SOURCES } else { "" })) } else { Cow::Borrowed(BASE) }
}

/// The tokens a session's kept prompt takes, estimated from its size: its
/// system prompt, AGENTS.md, skill list and tools. The
/// conversation is not read.
pub fn prompt_tokens(instructions: &str, tools: Option<String>) -> [u64; 4] {
    let end = instructions.len();
    // the skills last, after an AGENTS.md that may quote their intro: a
    // list is one only when each line after it is a skill or a count
    let list = |at: &usize| {
        let rest = &instructions[at + 2 + super::skills::INTRO.len()..];
        rest.strip_prefix('\n').is_some_and(|r| r.lines().all(|l| l.starts_with("- ") || l.starts_with(|c: char| c.is_ascii_digit())))
    };
    let skills = instructions.rfind(&format!("\n\n{}", super::skills::INTRO)).filter(list).unwrap_or(end);
    let agents = instructions[..skills].find(AGENTS_HEAD).unwrap_or(skills);
    [
        estimated_tokens(agents, false),
        estimated_tokens(skills - agents, false),
        estimated_tokens(end - skills, false),
        estimated_tokens(kept_tools(tools).get().len(), true),
    ]
}

/// What one image costs the context, in bytes at 4 a token: codex's
/// RESIZED_IMAGE_BYTES_ESTIMATE (context_manager/history.rs), 1844 tokens.
const IMAGE_BYTES: usize = 7373;

/// The tokens a request with `instructions`, `specs` and `items` holds,
/// estimated as codex's estimate_token_count does, with no tokenizer: each
/// item's JSON with its images and encrypted reasoning taken out, an image
/// at IMAGE_BYTES, encrypted reasoning at 3/4 of its length less 650 bytes,
/// at 4 bytes a token. The item's keys and escapes count too, so it errs
/// high a little: a compaction a little early, never a refusal.
pub(super) fn estimated_context(instructions: &str, specs: &RawValue, items: &[Box<RawValue>]) -> u64 {
    estimated_tokens(instructions.len(), false) + estimated_tokens(specs.get().len(), true) + items.iter().map(|i| estimated_item(i)).sum::<u64>()
}

/// One item's tokens, as [`estimated_context`] counts them.
pub(super) fn estimated_item(raw: &RawValue) -> u64 {
    #[derive(serde::Deserialize)]
    struct Part<'a> {
        // its length alone: as JSON, borrowed, never copied
        #[serde(default, borrow)]
        image_url: Option<&'a RawValue>,
    }
    #[derive(serde::Deserialize)]
    struct Est<'a> {
        #[serde(default, borrow)]
        encrypted_content: Option<&'a RawValue>,
        #[serde(default, borrow)]
        content: Option<Vec<Part<'a>>>,
        // a text, or parts with an image: read as parts only then, so a
        // long text is not copied
        #[serde(default, borrow)]
        output: Option<&'a RawValue>,
    }
    let mut json = raw.get().len();
    let Ok(e) = serde_json::from_str::<Est>(raw.get()) else {
        return estimated_tokens(json, true);
    };
    let output: Vec<Part> = e.output.filter(|o| o.get().starts_with('[')).and_then(|o| serde_json::from_str(o.get()).ok()).unwrap_or_default();
    let parts = e.content.iter().flatten().chain(&output);
    let mut other = 0;
    // a string's length, its quotes left out
    let len = |v: &RawValue| v.get().len().saturating_sub(2);
    for url in parts.filter_map(|p| p.image_url) {
        json = json.saturating_sub(len(url));
        other += IMAGE_BYTES;
    }
    if let Some(sealed) = e.encrypted_content {
        json = json.saturating_sub(len(sealed));
        other += (len(sealed) * 3 / 4).saturating_sub(650);
    }
    estimated_tokens(json, true) + other.div_ceil(4) as u64
}

/// A side question (/btw): one request on a copy of the member's kept
/// conversation, with no tool and nothing kept or called. While a turn
/// runs, the copy ends at its last reply, as no call in it is open there.
fn btw(l: &Launch, side: SideQuestion) -> io::Result<SideRun> {
    let model = l.model.map(|m| slug(m).to_owned()).ok_or_else(|| io::Error::other("no model: pick openai/<model>"))?;
    let (url, login) = auth::effective(l.hub).map_err(io::Error::other)?;
    let mut login = login.map_err(|e| io::Error::other(e.to_string()))?;
    let store =
        Session::new(stoolap::Database::open(&l.paths.dsn).map_err(io::Error::other)?).map_err(io::Error::other)?.with_api_spend(l.hub.map(|h| &h.api_spend));
    let items = side_items(&store, &side)?;
    // the session's own instructions and tools, so the prompt cache serves
    // its prefix; nothing is kept here
    let (instructions, tools) = match store.prompt_of(side.session).map_err(io::Error::other)? {
        Some((kept, tools)) => (kept, kept_tools(tools)),
        None => (instructions(l.name, &l.paths.data, l.place, l.dir, &l.paths.root, false, false), tools(true, false)),
    };
    let effort = l.effort.or_else(|| (login.route() == auth::Route::Api).then(|| super::models::api_model(&model).1).flatten());
    let (session, effort, speed, name) = (side.session.to_owned(), effort.map(str::to_owned), l.speed, l.name.to_owned());
    let url = format!("{url}/responses");
    let hub = l.hub.cloned();
    Ok(SideRun::Exchange(Box::new(move |cancelled| {
        let _work = hub.as_ref().map(|h| h.admit().ok_or_else(|| io::Error::other("collab is closing"))).transpose()?;
        // the codex wrapper's side question ends after 90 s too
        match super::turn::aside(
            &url,
            &mut *login,
            &store,
            &name,
            "btw",
            &model,
            Pace { effort: effort.as_deref(), speed },
            &instructions,
            &items,
            &tools,
            &session,
            cancelled,
            Duration::from_secs(90),
        ) {
            // an empty one too: its plan's usage is told; the tui says
            // there was no answer
            Ok((text, usage, limits)) => Ok(SideAnswer::Text { text, cost: None, cached: usage.cached, limits }),
            Err(crate::http::Error::PlanRefused { limited: true, message }) => Ok(SideAnswer::PlanLimit(message)),
            Err(e) => Err(io::Error::other(e.to_string())),
        }
    })))
}

/// The side question's copy of the member's kept conversation, the
/// question last. While a turn runs, it ends at the turn's last reply.
/// After a restart a call may still have no output: the copy gives it the
/// output its resume will keep (`answer_open`), and keeps nothing.
pub(super) fn side_items(store: &Session, side: &SideQuestion) -> io::Result<Vec<Box<RawValue>>> {
    let mut items = Vec::new();
    store.items_of(side.session, &mut items).map_err(io::Error::other)?;
    if side.active {
        let n = reply_at(&items, side.last_reply).ok_or_else(|| io::Error::other("wait for the member's turn to end"))?;
        items.truncate(n);
    }
    give_outputs(store, side.session, &mut items, false)?;
    items.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": super::super::side_prompt(side)}]})));
    Ok(items)
}

/// The recap's output cap: its line and the reasoning a low effort spends
/// before it. Guesses, the nearest kept requests, used at most 99 output
/// tokens with 81 of reasoning.
pub(super) const RECAP_OUTPUT: u32 = 600;

/// The person's recap: one request with the recap prompt and `records`,
/// with no history and no tool, kept as this member's of kind recap. Its
/// own cache key, the member's model at low effort when the model takes
/// one. A refused login (401, 403, the plan's subscription_sharing codes)
/// is PermissionDenied, so no recap goes on its own after it. Its route
/// comes from the login it sends with, not from the member's last turn.
fn recap(l: &Launch, records: &str, _api: Option<bool>) -> io::Result<SideRun> {
    let model = l.model.map(|m| slug(m).to_owned()).ok_or_else(|| io::Error::other("no model: pick openai/<model>"))?;
    let (url, login) = auth::effective(l.hub).map_err(io::Error::other)?;
    let mut login = login.map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
    let store =
        Session::new(stoolap::Database::open(&l.paths.dsn).map_err(io::Error::other)?).map_err(io::Error::other)?.with_api_spend(l.hub.map(|h| &h.api_spend));
    let items = [item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": records}]}))];
    let effort = l.effort.or_else(|| (login.route() == auth::Route::Api).then(|| super::models::api_model(&model).1).flatten()).map(|_| "low");
    let (session, name) = (format!("recap:{}", l.name), l.name.to_owned());
    let url = format!("{url}/responses");
    let hub = l.hub.cloned();
    Ok(SideRun::Exchange(Box::new(move |cancelled| {
        let _work = hub.as_ref().map(|h| h.admit().ok_or_else(|| io::Error::other("collab is closing"))).transpose()?;
        let tools = RawValue::from_string("[]".into()).map_err(io::Error::other)?;
        match super::turn::aside_capped(
            &url,
            &mut *login,
            &store,
            &name,
            "recap",
            &model,
            effort,
            crate::harness::RECAP_PROMPT,
            &items,
            &tools,
            &session,
            Some(RECAP_OUTPUT),
            cancelled,
            Duration::from_secs(60),
        ) {
            Ok((text, usage, limits)) => Ok(SideAnswer::Text { text, cost: None, cached: usage.cached, limits }),
            Err(e) => Err(recap_error(e)),
        }
    })))
}

fn recap_error(error: crate::http::Error) -> io::Error {
    use crate::http::Error;
    let refused = matches!(error, Error::Status(401 | 403, _) | Error::PlanRefused { .. });
    io::Error::new(if refused { io::ErrorKind::PermissionDenied } else { io::ErrorKind::Other }, error.to_string())
}

/// How many of `items` reply `at` ends: none when `at` is not one of them.
fn reply_at(items: &[Box<RawValue>], at: &str) -> Option<usize> {
    let count = at.split_once('-')?.0.parse::<usize>().ok()?;
    let (last, _) = items.iter().enumerate().filter(|(_, i)| store::effort_of(i).is_none()).nth(count.checked_sub(1)?)?;
    Some(last + 1).filter(|&n| reply_id(&items[..n]).as_deref() == Some(at))
}

/// The session to go on with, its conversation, and why `asked` is gone
/// when it is. `asked`'s conversation is kept in the store; with none
/// kept, it is a codex thread's, read once from its rollout under `home`
/// and kept. A thread that cannot be read is gone, and `new` names the
/// session begun instead.
fn resume(store: &Session, home: &Path, asked: Option<&str>, new: impl FnOnce() -> String) -> io::Result<(String, Vec<Box<RawValue>>, Option<String>)> {
    let mut items = Vec::new();
    let Some(s) = asked else { return Ok((new(), items, None)) };
    store.items_of(s, &mut items).map_err(io::Error::other)?;
    if !items.is_empty() {
        answer_open(store, s, &mut items)?;
        return Ok((s.to_owned(), items, None));
    }
    match rollout::import(home, s) {
        Ok(items) if !items.is_empty() => {
            store.items_add(s, &items).map_err(io::Error::other)?;
            Ok((s.to_owned(), items, None))
        }
        Ok(_) => Ok((new(), items, Some(format!("thread {s} holds no message")))),
        Err(why) => Ok((new(), items, Some(why))),
    }
}

#[derive(serde::Deserialize)]
struct Seen<'a> {
    #[serde(rename = "type")]
    kind: Cow<'a, str>,
    #[serde(default)]
    call_id: Option<Cow<'a, str>>,
    #[serde(default)]
    name: Option<Cow<'a, str>>,
}

/// Gives each call in `items` with no output one, kept too: a round is
/// kept before its calls run (turn.rs), so collab may have ended while one
/// ran. A call done has its kept result; else it may have run, unknown.
/// The API refuses a list with a call and no output.
/// The turn that ended early kept no record of these calls: they get theirs
/// with their outputs, by the session's last request, which made them.
pub(super) fn answer_open(store: &Session, session: &str, items: &mut Vec<Box<RawValue>>) -> io::Result<()> {
    let from = items.len();
    let mut calls = give_outputs(store, session, items, true)?;
    if calls.is_empty() {
        return Ok(());
    }
    let made = store.last_turn_request(session).map_err(io::Error::other)?;
    if let Some((_, member)) = &made {
        let task = store.last_claimed(member).map_err(io::Error::other)?;
        calls.iter_mut().for_each(|call| call.task = task);
    }
    let made = made.as_ref().map(|(request, member)| store::ToolCalls { member, request: Some(*request), calls: &calls });
    store.items_add_called(session, &items[from..], &[], made.as_ref()).map_err(io::Error::other)
}

/// Gives each call in `items` with no output one, as `answer_open` says,
/// and what to record of each, but its task.
/// With `keep`, an MCP call started and not done is kept as unknown too.
/// Without, nothing is written: a side question's copy.
fn give_outputs(store: &Session, session: &str, items: &mut Vec<Box<RawValue>>, keep: bool) -> io::Result<Vec<store::ToolCall>> {
    let mut calls = Vec::new();
    let mut open: Vec<(String, String, usize)> = Vec::new();
    for (i, raw) in items.iter().enumerate() {
        let Ok(seen) = serde_json::from_str::<Seen>(raw.get()) else { continue };
        let id = seen.call_id.unwrap_or_default();
        match &*seen.kind {
            "function_call" => open.push((id.into_owned(), seen.name.map(Cow::into_owned).unwrap_or_default(), i)),
            "function_call_output" => open.retain(|(o, _, _)| *o != id),
            _ => {}
        }
    }
    for (id, name, i) in open {
        let mut failed = true;
        let text = match store.call_of(session, &id).map_err(io::Error::other)? {
            Some(store::Call::Done { text, is_error }) => {
                failed = is_error;
                text
            }
            Some(store::Call::Started(_)) if keep && name.starts_with(crate::mcp_tools::OPENAI) => {
                let text = super::turn::unknown(&name);
                store.mcp_unknown(session, &id, &name, &text, true).map_err(io::Error::other)?;
                text
            }
            None if super::turn::unkept(&name, read_before(&name, &items[i])) => format!("{name} not run: collab stopped first. Call it again."),
            _ => super::turn::unknown(&name),
        };
        let (text, image) = if name == "browser" {
            use crate::harness::native::run::{Images, browser_result};
            let (result, image) = browser_result(crate::browser::Output::from_record(text, false));
            let image = match image {
                Some(Images::One(url)) => Some(super::turn::one_image(url, Some(&result.text))),
                _ => None,
            };
            (result.text, image)
        } else {
            (text, None)
        };
        calls.push(store::ToolCall::ended(None, crate::rules::class::class(&name, &arguments(&items[i])), text.len(), failed));
        let output = image.unwrap_or_else(|| text.into());
        items.push(item(&serde_json::json!({"type": "function_call_output", "call_id": id, "output": output})));
    }
    Ok(calls)
}

/// The arguments of the call `raw`, their JSON text.
fn arguments(raw: &RawValue) -> String {
    #[derive(serde::Deserialize)]
    struct Call {
        #[serde(default)]
        arguments: String,
    }
    serde_json::from_str::<Call>(raw.get()).map_or_else(|_| String::new(), |call| call.arguments)
}

fn read_before(name: &str, raw: &RawValue) -> Option<i64> {
    if name != "read" {
        return None;
    }
    let args: Value = serde_json::from_str(&arguments(raw)).ok()?;
    args["before"].as_i64()
}

/// The thread: each command as it comes, on the conversation `items`,
/// until collab ends the member.
#[allow(clippy::too_many_arguments)]
fn run(
    mut own: Own,
    mut items: Vec<Box<RawValue>>,
    rx: &Receiver<Cmd>,
    answers: &Receiver<Answered>,
    stop: &AtomicBool,
    hint: &AtomicBool,
    cut: &AtomicU64,
    emit: &mut dyn FnMut(AgentEvent),
) {
    // a turn's end tells the Steer messages it did not keep first
    let live = own.live.clone();
    let emit = &mut |e: AgentEvent| {
        for before in live.steer_before(&e, stop) {
            emit(before);
        }
        emit(e);
    };
    while let Ok(cmd) = rx.recv() {
        if cut.load(Ordering::SeqCst) == ENDED {
            return;
        }
        // a send's text, or none for /compact
        let (seq, text, wake, read, model, effort, suggest, jobs) = match cmd {
            Cmd::Send { seq, text, wake, read, model, effort, suggest, jobs } => {
                hint.store(false, Ordering::SeqCst);
                (seq, Some(text), wake, read, model, effort, suggest, jobs)
            }
            Cmd::Compact { seq } => (seq, None, None, None, None, None, None, false),
            Cmd::Model(m) => {
                own.model = m;
                continue;
            }
            Cmd::Effort(e) => {
                own.effort = e;
                continue;
            }
            Cmd::Speed(s) => {
                own.speed = s;
                continue;
            }
            Cmd::Mode(m) => {
                own.mode = m;
                continue;
            }
        };
        // a /stop of the turn before is spent; one that comes after this
        // sees `cut` here, or sets `stop` after it
        stop.store(false, Ordering::SeqCst);
        if seq <= cut.load(Ordering::SeqCst) {
            emit(own.login.stopped());
            continue;
        }
        // a wake for jobs' ends with none left ends with no request
        let Some((text, waiting)) = native::jobs::with_ends(&own.live, text, jobs) else {
            emit(AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: TurnRetry::Never });
            continue;
        };
        let model = model.or_else(|| own.model.clone());
        let effort = effort.or_else(|| own.effort.clone());
        // the turn borrows `own` whole: the mode is its own; plan mode over
        // it is `own.live`, which each call reads
        let mode = own.mode.clone();
        let Some(model) = model.as_deref().map(slug) else {
            native::jobs::settle(&own.live, waiting);
            emit(AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "no model: pick openai/<model>".into(), retry: TurnRetry::Never });
            continue;
        };
        if let Err(error) = own.login.prepare() {
            native::jobs::settle(&own.live, waiting);
            emit(AgentEvent::TurnEnd { is_error: !stop.load(Ordering::Acquire), cost: None, window: 0, error: error.to_string(), retry: TurnRetry::Never });
            continue;
        }
        let (window, default_effort) = windows(model, own.login.route());
        let set = Settings { model, effort: effort.as_deref().or(default_effort), mode: &mode, window, speed: own.speed };
        let told = native::jobs::ids(&waiting);
        let done = catch_unwind(AssertUnwindSafe(|| {
            let ended = turn(&mut own, (text.as_deref(), wake.as_ref(), read), &told, &set, &mut items, answers, stop, emit);
            if let Some(human) = suggest.as_deref().filter(|_| ended) {
                guess(&mut own, human, &set, &mut items, hint, emit);
            }
        }));
        drop(told);
        native::jobs::settle(&own.live, waiting);
        if done.is_err() {
            emit(AgentEvent::TurnEnd {
                is_error: true,
                cost: None,
                window: 0,
                error: "the member failed in its turn (a panic)".into(),
                retry: TurnRetry::Never,
            });
            return;
        }
    }
}

/// Adds the MCP tools the person approved to a new session's tools, kept
/// with the session, and shows why each other is not offered. False if
/// the turn ended: /stop came first (the next turn tries again), or the
/// tools could not be kept.
fn offer_mcp(own: &mut Own, items: &[Box<RawValue>], stop: &AtomicBool, emit: &mut dyn FnMut(AgentEvent)) -> bool {
    let Some((dir, project)) = &own.mcp else {
        own.mcp_due = false;
        return true;
    };
    let mut offer = crate::mcp_tools::offer(&own.live.forward.pool, dir, *project, crate::mcp_tools::OPENAI, stop);
    for notice in offer.notices.drain(..) {
        emit(AgentEvent::McpNotice(notice));
    }
    own.collab.report_mcp_changes(&mut offer);
    if stop.load(Ordering::Acquire) {
        emit(own.login.stopped());
        return false;
    }
    for note in &offer.notes {
        emit(AgentEvent::Text(format!("[collab] {note}\n")));
    }
    let mcp: Vec<Value> = kept_browser(&own.specs).into_iter().chain(offer.tools.iter().map(|(full, tool)| super::turn::mcp_spec(full, tool))).collect();
    let specs = tools_with(
        true,
        super::turn::has_web(&own.specs),
        &mcp,
        has_questions(&own.specs),
        has_function(&own.specs, "job_status"),
        has_task_edits(&own.specs),
        has_function(&own.specs, "compare_shots"),
    );
    // a start before this one may have kept an offer: this one replaces it
    if specs.get() != own.specs.get() {
        if let Err(e) = own.store.prompt_set(&own.session, &own.instructions, Some(specs.get())) {
            emit(AgentEvent::TurnEnd {
                is_error: true,
                cost: None,
                window: 0,
                error: format!("collab cannot keep the MCP tools: {e}"),
                retry: TurnRetry::Never,
            });
            return false;
        }
        own.estimate = estimated_context(&own.instructions, &specs, items);
        own.live.quick_tasks.store(prompt::has_quick_tasks(&specs), Ordering::Release);
        own.specs = specs;
    }
    own.mcp_due = false;
    true
}

/// Runs a turn on `text`, or a /compact with none; whether it ended with
/// no error.
#[allow(clippy::too_many_arguments)]
fn turn(
    own: &mut Own,
    (text, wake, read): (Option<&str>, Option<&crate::runtime::hub::QuestionWake>, Option<crate::runtime::hub::ReadMark>),
    told: &[&str],
    set: &Settings,
    items: &mut Vec<Box<RawValue>>,
    answers: &Receiver<Answered>,
    stop: &AtomicBool,
    emit: &mut dyn FnMut(AgentEvent),
) -> bool {
    if own.unkept
        && let Err(e) = reread(own, items)
    {
        emit(AgentEvent::TurnEnd {
            is_error: true,
            cost: None,
            window: 0,
            error: format!("collab cannot keep the conversation: {e}"),
            retry: TurnRetry::Never,
        });
        return false;
    }
    if own.mcp_due && text.is_some() && items.is_empty() && !offer_mcp(own, items, stop, emit) {
        return false;
    }
    let sources = own.instructions.strip_prefix(BASE).and_then(|rest| rest.strip_prefix(WEB)).is_some_and(|rest| rest.starts_with(WEB_SOURCES));
    let questions = own.collab.0.is_some();
    let mut m = Member {
        url: &own.url,
        login: &mut own.login,
        name: &own.name,
        session: std::borrow::Cow::Borrowed(&own.session),
        history_route: own.history_route,
        dir: &own.dir,
        data: &own.data,
        store: &own.store,
        tools: &mut own.collab,
        instructions: &mut own.instructions,
        specs: &mut own.specs,
        fresh: &|web, mcp| {
            // A compaction can offer the local browser to an older session.
            // Only a new session can gain site access.
            let fallback;
            let mcp = if questions && !mcp.iter().any(|tool| tool["name"] == "browser") && crate::browser::available() {
                let local = browser_spec_of(crate::runtime::mcp::Query::Visual);
                fallback = std::iter::once(local).chain(mcp.iter().cloned()).collect::<Vec<_>>();
                fallback.as_slice()
            } else {
                mcp
            };
            (instructions(&own.name, &own.data, &own.place, &own.dir, &own.root, web, sources), tools_with(true, web, mcp, questions, true, true, true))
        },
        web_ok: &mut own.web_ok,
        no_images: &mut own.no_images,
        rejected_images: &mut own.rejected_images,
        efforts: &mut own.efforts,
        mcp: own.mcp.as_ref().map(|(dir, project)| (dir.as_path(), *project)),
        answers,
        stop,
        live: &own.live,
        context: own.context,
        estimate: own.estimate,
        auto: own.auto,
        turn: super::turn::now_ms(),
        seq: 0,
        unrecorded: (0, String::new()),
        retry: TurnRetry::Never,
        status: None,
        refusal: None,
    };
    // the turn's end waits for its reply's id: collab takes a turn's
    // rewind point at its end; it gives the screen the model's window
    let mut end = None;
    let window = set.window.unwrap_or(0);
    // the screen's share of it from the turn's first request
    if window > 0 {
        emit(AgentEvent::Window(window));
    }
    let mut hold = |e: AgentEvent| match e {
        AgentEvent::TurnEnd { is_error, cost, error, retry, .. } => end = Some(AgentEvent::TurnEnd { is_error, cost, window, error, retry }),
        e => emit(e),
    };
    // a new conversation begins with the decisions the user keeps, as a
    // wrapped member's `initialize` gives them: an item of their own, kept
    // before it is sent, so the instructions stay the same bytes for the
    // session and a compaction can put them anew; one kept
    // later comes as its notice in a read
    // one not kept ends the turn before any request: the next goes again
    let mut kept = Ok(());
    let mut synced = true;
    if text.is_some() && items.is_empty() {
        let standing = crate::runtime::server::standing_decisions(&own.store);
        if !standing.is_empty() {
            let it = item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": standing}]}));
            match own.store.items_add(&own.session, std::slice::from_ref(&it)) {
                Ok(()) => items.push(it),
                Err(e) => kept = Err(format!("collab cannot keep the conversation: {e}")),
            }
        }
    }
    match (text, kept) {
        (Some(_), Err(error)) => hold(AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry: TurnRetry::Never }),
        (Some(text), Ok(())) => synced = m.turn_with_wake(text, wake, read, told, set, items, &mut hold),
        (None, _) => {
            let error = m.compact(set, items, false, &mut hold).err().unwrap_or_default();
            m.ended(error, &mut hold);
        }
    }
    (own.context, own.estimate) = (m.context, m.estimate);
    own.auto = m.auto;
    own.history_route = m.history_route;
    let unrecorded = std::mem::take(&mut m.unrecorded);
    if let std::borrow::Cow::Owned(session) = m.session {
        own.session = session;
    }
    // memory goes back to what the store keeps; one that fails is read
    // again at the next turn's start
    own.unkept |= !synced;
    if own.unkept {
        let _ = reread(own, items);
    }
    // /rewind finds a reply in the store: none it lacks is told
    if !own.unkept
        && let Some(id) = reply_id(items)
    {
        emit(AgentEvent::Reply(id));
    }
    // a /stop that ended the turn before it waited on the start's window
    // closes the window and ends as that wait does
    if stop.load(Ordering::Acquire)
        && own.login.close()
        && let Some(AgentEvent::TurnEnd { is_error: is_error @ false, error, .. }) = &mut end
    {
        (*is_error, *error) = (true, SIGN_IN_STOPPED.into());
    }
    let ended = matches!(end, Some(AgentEvent::TurnEnd { is_error: false, .. }));
    // once a turn, before its end: its requests Spend does not count
    if unrecorded.0 > 0 {
        emit(AgentEvent::Unrecorded(unrecorded.0, unrecorded.1));
    }
    if let Some(e) = end {
        emit(e);
    }
    ended
}

/// Puts in `items` the conversation the store keeps, after a failed write
/// left them ahead of it. Each open call gets the output a resume gives it:
/// a call that ran gives its kept result, and no call runs again.
fn reread(own: &mut Own, items: &mut Vec<Box<RawValue>>) -> io::Result<()> {
    let mut kept = Vec::new();
    own.store.items_of(&own.session, &mut kept).map_err(io::Error::other)?;
    answer_open(&own.store, &own.session, &mut kept)?;
    *items = kept;
    own.unkept = false;
    Ok(())
}

/// How long a guess at the person's next message may take.
const GUESS_TIME: Duration = Duration::from_secs(20);

/// The most words a guess may have: the prompt asks for 12.
const GUESS_WORDS: usize = 20;

/// After a turn the person's message started: one request, as a side
/// question's, for `human`'s next message, which the empty composer offers.
/// Nothing of it is kept but its row. It ends at `hint`; a
/// failure, an empty or a long answer, and a plan whose usage is low this
/// run or at 80% in a window give none, and nothing else happens.
fn guess(own: &mut Own, human: &str, set: &Settings, items: &mut Vec<Box<RawValue>>, hint: &AtomicBool, emit: &mut dyn FnMut(AgentEvent)) {
    if hint.load(Ordering::SeqCst) || super::low(&own.url, &own.login) {
        return;
    }
    // the login under the sign-in: a guess never asks the person to sign in
    let Ok(login) = own.login.login.as_mut() else { return };
    let ask = super::super::suggest_prompt(human);
    items.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": ask}]})));
    let got = super::turn::aside(
        &own.url,
        &mut **login,
        &own.store,
        &own.name,
        "suggest",
        set.model,
        Pace { effort: set.effort, speed: set.speed },
        &own.instructions,
        items,
        &own.specs,
        &own.session,
        &|| hint.load(Ordering::Relaxed),
        GUESS_TIME,
    );
    items.pop();
    let Ok((text, _, limits)) = got else { return };
    if !limits.is_empty() {
        emit(AgentEvent::Limits(limits));
    }
    let line = text.trim().lines().next().unwrap_or_default().trim();
    if !line.is_empty() && line.split_whitespace().count() <= GUESS_WORDS && !hint.load(Ordering::SeqCst) {
        emit(AgentEvent::Suggestion(line.to_owned()));
    }
}

/// The id /rewind goes back to the end of `items` by: their count, and a
/// hash of the last, so a compaction since is seen and not cut wrong. An
/// effort update is not counted: 0.8.0 finds the same reply.
fn reply_id(items: &[Box<RawValue>]) -> Option<String> {
    let counted = || items.iter().filter(|i| store::effort_of(i).is_none());
    let last = counted().next_back()?;
    // FNV-1a: the same in every build and run
    let hash = last.get().bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    Some(format!("{}-{hash:x}", counted().count()))
}

/// /rewind: a new session, named by `new`, with `from`'s conversation up
/// to reply `at`; `from` stays as it is. A reply no longer there gives an
/// empty one, and why.
fn fork(store: &Session, from: &str, at: &str, new: impl FnOnce() -> String) -> io::Result<(String, Vec<Box<RawValue>>, Option<String>)> {
    let mut items = Vec::new();
    store.items_of(from, &mut items).map_err(io::Error::other)?;
    let n = reply_at(&items, at);
    let session = new();
    let Some(n) = n else {
        return Ok((session, Vec::new(), Some(format!("session {from} no longer holds that reply: a compaction replaced it"))));
    };
    items.truncate(n);
    store.items_add(&session, &items).map_err(io::Error::other)?;
    if let Some(images) = store.rejected_images(from).map_err(io::Error::other)? {
        store.keep_rejected_images(&session, &images).map_err(io::Error::other)?;
    }
    store.prompt_fork(from, &session).map_err(io::Error::other)?;
    Ok((session, items, None))
}

#[cfg(all(test, unix))]
mod tests;
