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

//! An OpenAI member as collab drives it (task 883): no process, a thread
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
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;
use serde_json::value::RawValue;

use super::auth::{self, Failure, Login};
use super::rollout;
use super::turn::{Answered, Live, Member, Settings, WEB, item};
use super::{Call, Output, Tools};
use crate::agents::AgentEvent;
use crate::harness::login::Provider;
use crate::harness::{Answer, Features, Harness, Launch, SideAnswer, SideQuestion, SideRun, Started, Turn};
use crate::store::{self, Session};

/// Its models are the ones the signed-in plan lists (task 941): with no
/// sign-in, the pickers show none and `accepts` takes none.
pub(crate) const FEATURES: Features = Features {
    prefix: "openai/",
    icon: "provider:openai",
    models: &[],
    listed: Some(super::models::listed),
    versions: &[],
    // kept as openai/<slug>: the prefix picks the program (tasks 944, 1039)
    bare_aliases: false,
    diff_by_command: true,
    plan_price: Some("Using ChatGPT plan"),
    plan_mode_tool: true,
    context: false,
    rewind: true,
    jobs: false,
    suggestions: true,
    side_chat: Some(&crate::harness::SideChat { prepare: btw }),
};

/// The name a request's `model` field carries: a kept model without its
/// "openai/", or its old alias: a session begun on either goes on
/// with the same bytes (task 1039).
fn slug(model: &str) -> &str {
    model.strip_prefix(FEATURES.prefix).or_else(|| model.strip_prefix(crate::store::openai_rename::OLD_MODEL)).unwrap_or(model)
}

/// How a session begun here is named. It keeps the old name: OpenAI gets
/// it as the session id and the prompt cache key, and Stoolap keeps it,
/// so a new name would start every session's cache cold.
pub(crate) const SESSION: &str = "openai-";

pub(super) fn new_session() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{SESSION}{nanos:x}-{:x}", std::process::id())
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

/// How the OpenAI member works, before its brief: the model has no other
/// instructions. Simplified Technical English (#8724).
const BASE: &str = "You are a coding agent in a terminal. You work in a git worktree.\n\
- Use the shell tool to read files, search, build and test.\n\
- Use the apply_patch tool for each file edit. Do not edit files with the shell.\n\
- Make only the changes that the task needs.\n\
- Before you say that a change is done, run the tests that check the change.\n\
- In plan mode, end the turn with the plan between a <proposed_plan> line and a </proposed_plan> line.";

/// What the thread is told.
enum Cmd {
    /// `seq` counts the sends: /stop cuts each one sent before it.
    Send {
        seq: u64,
        text: String,
        model: Option<String>,
        effort: Option<String>,
        /// The person whose next message it guesses after the turn.
        suggest: Option<String>,
    },
    Model(Option<String>),
    Effort(Option<String>),
    Mode(String),
    Compact,
}

/// collab's own tools, called in its process; none with no hub (a test).
struct Collab(Option<crate::server::Local>);

impl Tools for Collab {
    fn call(&mut self, call: &Call, stop: &AtomicBool) -> Output {
        let Some(local) = &mut self.0 else {
            return Output { text: format!("{} refused: collab's tools are not here.", call.name), is_error: true };
        };
        let args = serde_json::value::to_raw_value(call.args).ok();
        let (text, is_error) = local.call(call.name, args.as_deref(), call.id, stop);
        Output { text, is_error }
    }
}

/// The tools a session keeps sending: `kept`, or those of before task 983
/// (no view_image) if it kept none or they are not JSON.
fn kept_tools(kept: Option<String>) -> Box<RawValue> {
    kept.and_then(|t| RawValue::from_string(t).ok()).unwrap_or_else(|| tools(false, false))
}

/// The tools the model is given: its own (view_image if `images`), then
/// collab's in `mcp::TOOLS`'s order, but `wait` (collab runs the member);
/// then the service's web search if `web`. Made the same for a turn, a
/// turn in plan mode and a side question, so the prompt cache serves all.
fn tools(images: bool, web: bool) -> Box<RawValue> {
    let list: Value = serde_json::from_str(crate::mcp::TOOLS).unwrap_or_default();
    let collab: Vec<Value> = list["tools"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|t| t["name"] != "wait")
        .map(|t| serde_json::json!({"type": "function", "name": t["name"], "description": t["description"], "strict": false, "parameters": t["inputSchema"]}))
        .collect();
    super::turn::specs(&collab, images, web)
}

/// An OpenAI member running: its thread, and what reaches it.
pub struct OpenAi {
    cmds: Option<Sender<Cmd>>,
    answers: Sender<Answered>,
    /// The running turn's stop, which the stream and a command read.
    stop: Arc<AtomicBool>,
    /// The stop of a guess at the person's next message: a new send,
    /// /stop and the member's end make it of no use.
    hint: Arc<AtomicBool>,
    /// The last send /stop cut; `ENDED` once the member ends. A send still
    /// in the channel then never runs.
    cut: Arc<AtomicU64>,
    /// Its mode as collab said last: a send's planning, or the mode set
    /// since. Its turn reads it at each call, so a plan approved during
    /// the turn lets the next call write (task 993).
    live: Arc<Live>,
    sent: u64,
    thread: Option<JoinHandle<()>>,
}

/// `cut` once the member ends: every send is cut, and the thread returns.
const ENDED: u64 = u64::MAX;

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
    /// turn::Member's `web_ok`.
    web_ok: bool,
    /// What its fresh instructions are made of, besides its name and dir.
    place: String,
    root: PathBuf,
    model: Option<String>,
    effort: Option<String>,
    mode: String,
    /// OpenAi::live: over `mode` while it says so.
    live: Arc<Live>,
    login: SignIn,
    store: Session,
    /// The tokens its context held after the last answer; at its start,
    /// its session's last answer's, 0 after a compaction or with none.
    context: u64,
    /// turn::Member's `estimate`: what its conversation holds while no
    /// answer has measured it (task 963).
    estimate: u64,
    /// A full context compacts itself: turn::Member's `auto`.
    auto: bool,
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
    managed: Option<Option<Arc<crate::hub::Hub>>>,
}

enum Reply {
    NotAsked,
    Waiting(Receiver<()>, Instant),
    Cancelled,
}

const SIGN_IN_TIME: Duration = Duration::from_secs(600);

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

    fn recover(&mut self, why: &Failure, stop: &AtomicBool) -> Result<(), Failure> {
        let stopped = || Failure::SignIn("OpenAI: sign-in stopped; run `collab login codex`".into());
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
                        return Err(Failure::SignIn("OpenAI: sign-in timed out; run `collab login codex`".into()));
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
}

/// The most of a project's AGENTS.md a member is told, in bytes: codex's
/// limit. Each request sends it.
const PROJECT_DOC_MAX: usize = 32 * 1024;

/// The project's AGENTS.md, which the codex CLI gives its model and a
/// OpenAI member has from here: its worktree `dir`'s, else the main
/// checkout `root`'s (a file kept out of git is only there). It is read
/// for a new session and at a compaction: between them, the session's
/// instructions stay the same bytes.
fn project_doc(dir: &Path, root: &Path) -> Option<String> {
    [dir, root].iter().find_map(|d| doc_start(&d.join("AGENTS.md")))
}

/// The first PROJECT_DOC_MAX bytes of the file at `path`, as text: no
/// more of it is read. A character the limit cuts, or bytes that are not
/// UTF-8, end the text before them. None for no file or no text.
fn doc_start(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(PROJECT_DOC_MAX as u64).read_to_end(&mut bytes).ok()?;
    let valid = match std::str::from_utf8(&bytes) {
        Ok(_) => bytes.len(),
        Err(e) => e.valid_up_to(),
    };
    let text = std::str::from_utf8(&bytes[..valid]).ok()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Starts member `l` on a thread of its own; its events come on `tx` as
/// `ix`'s. It goes on with the conversation kept for its session, or a
/// codex thread's from its rollout; else it begins a new one.
pub fn start(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    let (url, login) = auth::effective(l.hub).map_err(io::Error::other)?;
    let login = match login {
        Err(Failure::Other(error)) => return Err(io::Error::other(error)),
        login => login,
    };
    let home = rollout::home().ok_or_else(|| io::Error::other("no home directory for codex's threads"))?;
    let db = stoolap::Database::open(&l.paths.dsn).map_err(io::Error::other)?;
    let store = Session::new(db).map_err(io::Error::other)?.with_api_spend(l.hub.map(|h| &h.api_spend));
    let (session, items, gone) = match (l.session, l.rewind_at) {
        (Some(s), Some(at)) => fork(&store, s, at, new_session)?,
        _ => resume(&store, &home, l.session, new_session)?,
    };
    let (instructions, specs) = match store.prompt_of(&session).map_err(io::Error::other)? {
        Some((kept, tools)) => (kept, kept_tools(tools)),
        // a new session, or one from before they were kept (950)
        None => {
            let web = super::turn::web_offer(&store, login.as_ref().ok().and_then(|l| l.sign_in()).as_deref(), &session);
            let (fresh, specs) = (instructions(l.name, l.place, l.dir, &l.paths.root, web), self::tools(true, web));
            store.prompt_set(&session, &fresh, Some(specs.get())).map_err(io::Error::other)?;
            (fresh, specs)
        }
    };
    let (cmds, rx) = mpsc::channel();
    let (answers, answered) = mpsc::channel();
    let (stop, hint) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let cut = Arc::new(AtomicU64::new(0));
    let (tx, flag, hint_, cut_) = (tx.clone(), stop.clone(), hint.clone(), cut.clone());
    let thread_name = format!("openai-{}", l.name);
    // the conversation it goes on with, unmeasured until its first answer:
    // a full one compacts before its first request, not after the service
    // refuses it (task 963)
    let estimate = estimated_context(&instructions, &specs, &items);
    let mut own = Own {
        name: l.name.to_owned(),
        dir: l.dir.to_path_buf(),
        data: l.paths.data.clone(),
        url: format!("{url}/responses"),
        history_route: store.request_route(&session).map_err(io::Error::other)?.unwrap_or_default(),
        session,
        instructions,
        specs,
        no_images: None,
        web_ok: false,
        place: l.place.to_owned(),
        root: l.paths.root.clone(),
        model: l.model.map(str::to_owned),
        effort: l.effort.map(str::to_owned),
        mode: l.mode.to_owned(),
        // started while its plan waits: plan until collab sets a mode
        live: Arc::new(Live { planning: AtomicBool::new(l.mode == "plan"), ..Live::default() }),
        login: SignIn { ix, events: tx.clone(), reply: Reply::NotAsked, starting: true, login, managed: Some(l.hub.cloned()) },
        store,
        context: 0,
        estimate,
        auto: true,
        // it joins the group here: one already connected is the start's error
        collab: Collab(l.hub.map(|h| crate::server::Local::join(h.clone(), l.paths, l.name)).transpose()?),
    };
    let live = own.live.clone();
    let hub = l.hub.cloned();
    let thread = std::thread::Builder::new().name(thread_name).spawn(move || {
        // Keep admission until the worker drops its session. A previously
        // stopped member can still be unwinding when shutdown begins.
        let _work = match &hub {
            Some(hub) => match hub.admit() {
                Some(work) => Some(work),
                None => return,
            },
            None => None,
        };
        // the models the plan lists, once as it starts (fable #9487): a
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
        run(own, items, &rx, &answered, &flag, &hint_, &cut_, &mut |e| {
            let _ = tx.send((ix, e));
        });
        let _ = tx.send((ix, AgentEvent::Exited));
    })?;
    Ok(Started { proc: Box::new(OpenAi { cmds: Some(cmds), answers, stop, hint, cut, live, sent: 0, thread: Some(thread) }), prompt: None, resuming: false })
}

/// What member `name`'s model is told before its conversation, now: its
/// place in the group, its worktree `dir`'s AGENTS.md (else `root`'s) and
/// the skills of the user ($HOME, read here) and of the project; how to
/// use the web if it has the web search.
fn instructions(name: &str, place: &str, dir: &Path, root: &Path, web: bool) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    instructions_at(name, place, dir, root, web, home.as_deref())
}

/// What the user tells every Claude Code session, ~/.claude/CLAUDE.md:
/// the model reads only AGENTS.md, so an OpenAI member has it from collab.
fn users() -> Option<String> {
    // a test's conversations do not open with the file of who runs it
    if cfg!(test) {
        return None;
    }
    std::fs::read_to_string(std::env::home_dir()?.join(".claude/CLAUDE.md")).ok()
}

/// The member's brief, its place, and what the user tells every session,
/// when they wrote any.
fn with_users(brief: &str, place: &str, users: Option<&str>) -> String {
    match users.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => format!("{brief}\n\n{place}\n\nThe user's own instructions for every project (their ~/.claude/CLAUDE.md):\n\n{u}"),
        None => format!("{brief}\n\n{place}"),
    }
}

/// [`instructions`], with the user's skills under `home`.
fn instructions_at(name: &str, place: &str, dir: &Path, root: &Path, web: bool, home: Option<&Path>) -> String {
    let brief = crate::mcp::codex_brief(crate::mcp::BRIEF).replace("{name}", name).replace("{idle}", crate::mcp::IDLE_MANAGED);
    let base = if web { Cow::Owned(format!("{BASE}{WEB}")) } else { Cow::Borrowed(BASE) };
    let mut instructions = format!("{base}\n\n{}", with_users(&brief, place, users().as_deref()));
    if let Some(doc) = project_doc(dir, root) {
        instructions.push_str(AGENTS_HEAD);
        instructions.push_str(&doc);
    }
    if let Some(skills) = super::skills::list(home, dir, root) {
        instructions.push_str("\n\n");
        instructions.push_str(&skills);
    }
    instructions
}

/// What comes before the project's AGENTS.md in the instructions.
const AGENTS_HEAD: &str = "\n\nThe project's own instructions (its AGENTS.md):\n\n";

/// Bytes per token, as o200k_base counts collab's own instructions (4.1
/// to 4.9) and tools' JSON (4.13) (task 1012): an estimate's only ratios.
const TEXT_BYTES_PER_TOKEN: f64 = 4.3;
const JSON_BYTES_PER_TOKEN: f64 = 4.1;

/// The tokens `bytes` of text, or of JSON, take, estimated from their size:
/// collab's one estimate (fable #10617). Not for images or encrypted
/// reasoning, whose tokens are not in proportion to their bytes: those
/// [`estimated_context`] counts as codex does.
pub fn estimated_tokens(bytes: usize, json: bool) -> u64 {
    (bytes as f64 / if json { JSON_BYTES_PER_TOKEN } else { TEXT_BYTES_PER_TOKEN }).round() as u64
}

/// The tokens a session's kept prompt takes, estimated from its size: its
/// system prompt, AGENTS.md, skill list and tools (task 1012). The
/// conversation is not read (fable #10612).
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
/// high a little: a compaction a little early, never a refusal (task 963).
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
    let mut items = Vec::new();
    store.items_of(side.session, &mut items).map_err(io::Error::other)?;
    if side.active {
        let n = reply_at(&items, side.last_reply).ok_or_else(|| io::Error::other("wait for the member's turn to end"))?;
        items.truncate(n);
    }
    items.push(item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": super::super::side_prompt(&side)}]})));
    // the session's own instructions and tools, so the prompt cache serves
    // its prefix; nothing is kept here
    let (instructions, tools) = match store.prompt_of(side.session).map_err(io::Error::other)? {
        Some((kept, tools)) => (kept, kept_tools(tools)),
        None => (instructions(l.name, l.place, l.dir, &l.paths.root, false), tools(true, false)),
    };
    let effort = l.effort.or_else(|| (login.route() == auth::Route::Api).then(|| super::models::api_model(&model).1).flatten());
    let (session, effort, name) = (side.session.to_owned(), effort.map(str::to_owned), l.name.to_owned());
    let url = format!("{url}/responses");
    let hub = l.hub.cloned();
    Ok(SideRun::Exchange(Box::new(move || {
        let _work = hub.as_ref().map(|h| h.admit().ok_or_else(|| io::Error::other("collab is closing"))).transpose()?;
        // the codex wrapper's side question ends after 90 s too
        let alone = AtomicBool::new(false);
        let stop = hub.as_deref().map_or(&alone, crate::hub::Hub::stop_flag);
        match super::turn::aside(
            &url,
            &mut *login,
            &store,
            &name,
            "btw",
            &model,
            effort.as_deref(),
            &instructions,
            &items,
            &tools,
            &session,
            stop,
            Duration::from_secs(90),
        ) {
            // an empty one too: its plan's usage is told; the tui says
            // there was no answer
            Ok((text, usage, limits)) => Ok(SideAnswer::Text { text, cost: None, cached: usage.cached, limits }),
            Err(e) => Err(io::Error::other(e.to_string())),
        }
    })))
}

/// How many of `items` reply `at` ends: none when `at` is not one of them.
fn reply_at(items: &[Box<RawValue>], at: &str) -> Option<usize> {
    at.split_once('-').and_then(|(n, _)| n.parse::<usize>().ok()).filter(|&n| n <= items.len() && reply_id(&items[..n]).as_deref() == Some(at))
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
fn answer_open(store: &Session, session: &str, items: &mut Vec<Box<RawValue>>) -> io::Result<()> {
    let mut open: Vec<(String, String)> = Vec::new();
    for raw in items.iter() {
        let Ok(seen) = serde_json::from_str::<Seen>(raw.get()) else { continue };
        let id = seen.call_id.unwrap_or_default();
        match &*seen.kind {
            "function_call" => open.push((id.into_owned(), seen.name.map(Cow::into_owned).unwrap_or_default())),
            "function_call_output" => open.retain(|(o, _)| *o != id),
            _ => {}
        }
    }
    let from = items.len();
    for (id, name) in open {
        let text = match store.call_of(session, &id).map_err(io::Error::other)? {
            Some(store::Call::Done { text, .. }) => text,
            // kept for none: it changed nothing
            None if super::turn::UNKEPT.contains(&&*name) => format!("{name} not run: collab stopped first. Call it again."),
            _ => super::turn::unknown(&name),
        };
        items.push(item(&serde_json::json!({"type": "function_call_output", "call_id": id, "output": text})));
    }
    store.items_add(session, &items[from..]).map_err(io::Error::other)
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
    while let Ok(cmd) = rx.recv() {
        if cut.load(Ordering::SeqCst) == ENDED {
            return;
        }
        // a send's text, or none for /compact
        let (text, model, effort, suggest) = match cmd {
            Cmd::Send { seq, text, model, effort, suggest } => {
                // a /stop of the turn before is spent; one that comes after
                // this sees `cut` here, or sets `stop` after it
                stop.store(false, Ordering::SeqCst);
                hint.store(false, Ordering::SeqCst);
                if seq <= cut.load(Ordering::SeqCst) {
                    emit(AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
                    continue;
                }
                (Some(text), model, effort, suggest)
            }
            Cmd::Compact => {
                stop.store(false, Ordering::SeqCst);
                (None, None, None, None)
            }
            Cmd::Model(m) => {
                own.model = m;
                continue;
            }
            Cmd::Effort(e) => {
                own.effort = e;
                continue;
            }
            Cmd::Mode(m) => {
                own.mode = m;
                continue;
            }
        };
        let model = model.or_else(|| own.model.clone());
        let effort = effort.or_else(|| own.effort.clone());
        // the turn borrows `own` whole: the mode is its own; plan mode over
        // it is `own.live`, which each call reads (task 993)
        let mode = own.mode.clone();
        let Some(model) = model.as_deref().map(slug) else {
            emit(AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error: "no model: pick openai/<model>".into() });
            continue;
        };
        if let Err(error) = own.login.prepare() {
            emit(AgentEvent::TurnEnd { is_error: !stop.load(Ordering::Acquire), cost: 0.0, window: 0, error: error.to_string() });
            continue;
        }
        let (window, default_effort) = windows(model, own.login.route());
        let set = Settings { model, effort: effort.as_deref().or(default_effort), mode: &mode, window };
        let done = catch_unwind(AssertUnwindSafe(|| {
            let ended = turn(&mut own, text.as_deref(), &set, &mut items, answers, stop, emit);
            if let Some(human) = suggest.as_deref().filter(|_| ended) {
                guess(&mut own, human, &set, &mut items, hint, emit);
            }
        }));
        if done.is_err() {
            emit(AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error: "the member failed in its turn (a panic)".into() });
            return;
        }
    }
}

/// Runs a turn on `text`, or a /compact with none; whether it ended with
/// no error.
#[allow(clippy::too_many_arguments)]
fn turn(
    own: &mut Own,
    text: Option<&str>,
    set: &Settings,
    items: &mut Vec<Box<RawValue>>,
    answers: &Receiver<Answered>,
    stop: &AtomicBool,
    emit: &mut dyn FnMut(AgentEvent),
) -> bool {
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
        fresh: &|web| (instructions(&own.name, &own.place, &own.dir, &own.root, web), tools(true, web)),
        web_ok: &mut own.web_ok,
        no_images: &mut own.no_images,
        answers,
        stop,
        live: &own.live,
        context: own.context,
        estimate: own.estimate,
        auto: own.auto,
        turn: super::turn::now_ms(),
        seq: 0,
    };
    // the turn's end waits for its reply's id: collab takes a turn's
    // rewind point at its end; it gives the screen the model's window
    let mut end = None;
    let window = set.window.unwrap_or(0);
    // the screen's share of it from the turn's first request (task 966)
    if window > 0 {
        emit(AgentEvent::Window(window));
    }
    let mut hold = |e: AgentEvent| match e {
        AgentEvent::TurnEnd { is_error, cost, error, .. } => end = Some(AgentEvent::TurnEnd { is_error, cost, window, error }),
        e => emit(e),
    };
    // a new conversation begins with the decisions the user keeps, as a
    // wrapped member's `initialize` gives them: an item of their own, kept
    // before it is sent, so the instructions stay the same bytes for the
    // session and a compaction can put them anew (task 945); one kept
    // later comes as its notice in a read
    // one not kept ends the turn before any request: the next goes again
    let mut kept = Ok(());
    if text.is_some() && items.is_empty() {
        let standing = crate::server::standing_decisions(&own.store);
        if !standing.is_empty() {
            let it = item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": standing}]}));
            match own.store.items_add(&own.session, std::slice::from_ref(&it)) {
                Ok(()) => items.push(it),
                Err(e) => kept = Err(format!("collab cannot keep the conversation: {e}")),
            }
        }
    }
    match (text, kept) {
        (Some(_), Err(error)) => hold(AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error }),
        (Some(text), Ok(())) => m.turn(text, set, items, &mut hold),
        (None, _) => {
            let error = m.compact(set, items, false, &mut hold).err().unwrap_or_default();
            hold(AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: 0.0, window: 0, error });
        }
    }
    (own.context, own.estimate) = (m.context, m.estimate);
    own.auto = m.auto;
    own.history_route = m.history_route;
    if let std::borrow::Cow::Owned(session) = m.session {
        own.session = session;
    }
    if let Some(id) = reply_id(items) {
        emit(AgentEvent::Reply(id));
    }
    let ended = matches!(end, Some(AgentEvent::TurnEnd { is_error: false, .. }));
    if let Some(e) = end {
        emit(e);
    }
    ended
}

/// How long a guess at the person's next message may take.
const GUESS_TIME: Duration = Duration::from_secs(20);

/// The most words a guess may have: the prompt asks for 12.
const GUESS_WORDS: usize = 20;

/// After a turn the person's message started: one request, as a side
/// question's, for `human`'s next message, which the empty composer offers
/// (task 978). Nothing of it is kept but its row. It ends at `hint`; a
/// failure, an empty or a long answer, and a plan whose usage is low this
/// run or at 80% in a window give none, and nothing else happens.
fn guess(own: &mut Own, human: &str, set: &Settings, items: &mut Vec<Box<RawValue>>, hint: &AtomicBool, emit: &mut dyn FnMut(AgentEvent)) {
    if hint.load(Ordering::SeqCst) || super::low(&own.url, own.login.sign_in().as_deref()) {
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
        set.effort,
        &own.instructions,
        items,
        &own.specs,
        &own.session,
        hint,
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
/// hash of the last, so a compaction since is seen and not cut wrong.
fn reply_id(items: &[Box<RawValue>]) -> Option<String> {
    let last = items.last()?;
    // FNV-1a: the same in every build and run
    let hash = last.get().bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    Some(format!("{}-{hash:x}", items.len()))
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
    // its copy goes on with `from`'s instructions, as its prefix holds them
    if let Some((kept, tools)) = store.prompt_of(from).map_err(io::Error::other)? {
        store.prompt_set(&session, &kept, tools.as_deref()).map_err(io::Error::other)?;
        if store.request_route(from).map_err(io::Error::other)? == Some(auth::Route::Api) {
            store.set_prompt_route(&session, auth::Route::Api).map_err(io::Error::other)?;
        }
    }
    Ok((session, items, None))
}

impl OpenAi {
    fn tell(&self, cmd: Cmd) -> io::Result<()> {
        self.cmds.as_ref().and_then(|c| c.send(cmd).ok()).ok_or_else(|| io::Error::other("the member has ended"))
    }
}

impl Harness for OpenAi {
    fn send(&mut self, text: &str, turn: &Turn) -> io::Result<()> {
        self.sent += 1;
        // a guess still asked is of no use now
        self.hint.store(true, Ordering::SeqCst);
        // set here, in collab's order of sends and modes: a send still in
        // the channel takes no approval back (task 993)
        self.live.planning.store(turn.planning, Ordering::SeqCst);
        self.tell(Cmd::Send {
            seq: self.sent,
            text: text.to_owned(),
            model: turn.model.map(str::to_owned),
            effort: turn.effort.map(str::to_owned),
            suggest: turn.suggest.map(str::to_owned),
        })
    }

    fn compact(&mut self) -> io::Result<()> {
        self.hint.store(true, Ordering::SeqCst);
        self.tell(Cmd::Compact)
    }

    /// Stops the running turn and a guess after it, and cuts each send
    /// still in the channel.
    fn interrupt(&mut self) -> io::Result<()> {
        self.cut.fetch_max(self.sent, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        self.hint.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn hush(&mut self) {
        self.hint.store(true, Ordering::SeqCst);
    }

    fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        self.tell(Cmd::Model(model.map(str::to_owned)))
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.tell(Cmd::Effort(effort.map(str::to_owned)))
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        // a plan approved: the running turn's next call reads it at once,
        // the mode first, as the turn's own may be plan
        if mode == "plan" {
            self.live.planning.store(true, Ordering::SeqCst);
        } else {
            *self.live.mode.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(mode.to_owned());
            self.live.planning.store(false, Ordering::SeqCst);
        }
        self.tell(Cmd::Mode(mode.to_owned()))
    }

    fn answer(&mut self, request_id: &str, answer: Answer) -> io::Result<()> {
        // a plan's Ask is no request: its turn has ended
        if request_id.starts_with(super::turn::PLAN_ASK) {
            return Ok(());
        }
        let refused = match answer {
            Answer::Allow { .. } => None,
            Answer::Deny(why) => Some(why.to_owned()),
        };
        self.answers.send(Answered { id: request_id.to_owned(), refused }).map_err(|_| io::Error::other("the member has ended"))
    }

    /// Ends the turn and the thread: the stream and a running command see
    /// the stop at once; the thread runs no command still in the channel.
    fn kill(&mut self) {
        self.cut.store(ENDED, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        self.hint.store(true, Ordering::SeqCst);
        self.cmds = None;
    }

    fn wait(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for OpenAi {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[test]
    fn the_user_s_own_instructions_reach_an_openai_member() {
        let with = with_users("brief", "place", Some("No Co-Author lines.\n"));
        assert!(with.starts_with("brief\n\nplace\n\n") && with.ends_with("CLAUDE.md):\n\nNo Co-Author lines."), "{with}");
        // none written, or an empty file: as it was
        assert_eq!(with_users("brief", "place", None), "brief\n\nplace");
        assert_eq!(with_users("brief", "place", Some(" \n")), "brief\n\nplace");
    }

    /// An OpenAI member's thread on a fake login that never calls out: its
    /// events, and the member.
    /// The thread takes no command until `go` is sent or dropped, so a test
    /// can queue sends and /stop before it.
    fn member() -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        member_at("http://127.0.0.1:1/v1/responses", None, db)
    }

    /// member() on the service at `url`, on `model`, kept in `db`.
    fn member_at(url: &str, model: Option<&str>, db: stoolap::Database) -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
        member_on(url, model, db, Box::new(auth::Token("sk-test".into())))
    }

    /// member_at() on `login`.
    fn member_on(
        url: &str,
        model: Option<&str>,
        db: stoolap::Database,
        login: Box<dyn Login>,
    ) -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
        member_on_session(url, model, db, login, "s1")
    }

    fn member_on_session(
        url: &str,
        model: Option<&str>,
        db: stoolap::Database,
        login: Box<dyn Login>,
        session: &str,
    ) -> (OpenAi, Receiver<(usize, AgentEvent)>, tempfile::TempDir, Sender<()>) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, events) = mpsc::channel();
        let store = Session::new(db).unwrap();
        let mut items = Vec::new();
        store.items_of(session, &mut items).unwrap();
        let (instructions, specs) =
            store.prompt_of(session).unwrap().map_or_else(|| (BASE.into(), tools(true, false)), |(text, specs)| (text, kept_tools(specs)));
        // as start() has it
        let estimate = estimated_context(&instructions, &specs, &items);
        let own = Own {
            name: "ann".into(),
            dir: dir.path().into(),
            // apart from its dir, where a write runs
            data: dir.path().join("data"),
            url: url.into(),
            session: session.into(),
            history_route: store.request_route(session).unwrap().unwrap_or_default(),
            instructions,
            specs,
            no_images: None,
            web_ok: false,
            place: String::new(),
            root: dir.path().into(),
            model: model.map(str::to_owned),
            effort: None,
            mode: "auto".into(),
            live: Arc::new(Live::default()),
            login: SignIn { ix: 0, events: tx.clone(), reply: Reply::NotAsked, starting: false, login: Ok(login), managed: None },
            store,
            context: 0,
            estimate,
            auto: true,
            collab: Collab(None),
        };
        let live = own.live.clone();
        let (cmds, rx) = mpsc::channel();
        let (answers, answered) = mpsc::channel();
        let (stop, hint) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let cut = Arc::new(AtomicU64::new(0));
        let (flag, hint_, cut_) = (stop.clone(), hint.clone(), cut.clone());
        let (go, held) = mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = held.recv();
            run(own, items, &rx, &answered, &flag, &hint_, &cut_, &mut |e| {
                let _ = tx.send((0, e));
            });
            let _ = tx.send((0, AgentEvent::Exited));
        });
        (OpenAi { cmds: Some(cmds), answers, stop, hint, cut, live, sent: 0, thread: Some(thread) }, events, dir, go)
    }

    #[test]
    fn a_credential_transition_retries_after_reopen_and_after_rewind() {
        use super::super::turn::tests::{answer, calls, output, server};
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let open = || {
            let db = stoolap::Database::open(&dsn).unwrap();
            crate::store::init_schema(&db).unwrap();
            db
        };
        let refused = r#"{"error":{"code":"invalid_encrypted_content"}}"#;
        let refusal = format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{refused}", refused.len());
        let sealed = r#"data: {"type":"response.output_item.done","item":{"type":"reasoning","encrypted_content":"sealed"}}"#;
        let first = format!("{sealed}\n\n{}", answer("old reply"));
        let summary = answer("uncommitted summary");
        let (partial, completed) = summary.rsplit_once("data: ").unwrap();
        assert!(partial.contains("response.output_item.done") && completed.contains("response.completed"));
        let (url, got) = server(vec![
            Some(calls("call-1", "shell", serde_json::json!({"command":"touch marker"}))),
            Some(first),
            Some(refusal.clone()),
            Some(partial.to_owned()),
            Some(refusal.clone()),
            Some(answer("kept summary")),
            Some(answer("resumed")),
            Some(refusal),
            Some(answer("rewind summary")),
            Some(answer("rewound")),
        ]);

        let at = {
            let db = open();
            let store = Session::new(db.clone()).unwrap();
            store.save_session("ann", "s1", Some("origin")).unwrap();
            store.prompt_set("s1", BASE, Some(tools(true, false).get())).unwrap();
            store.post(1, "semih", "say", "old rule", &crate::store::About::default()).unwrap();
            store.toggle_kept(1).unwrap();
            let login = Box::new(super::super::api_key::ApiKey::parse("sk-test".into()).unwrap());
            let (mut n, events, work, go) = member_on(&url, Some("openai/gpt-test"), db, login);
            drop(go);
            n.send("do it once", &NO_MODEL).unwrap();
            assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
            assert!(work.path().join("marker").is_file());
            n.kill();
            n.wait();
            assert_eq!(store.request_route("s1").unwrap(), Some(auth::Route::Api));
            let mut items = Vec::new();
            store.items_of("s1", &mut items).unwrap();
            reply_id(&items).unwrap()
        };
        let ask = |db, session: &str, text: &str, ok| {
            let login = Box::new(auth::Token("test-plan".into()));
            let (mut n, events, work, go) = member_on_session(&url, Some("openai/gpt-test"), db, login, session);
            drop(go);
            n.send(text, &NO_MODEL).unwrap();
            let (events, _) = turn_and_next(&events, Duration::ZERO);
            let last = events.last().unwrap();
            if ok {
                assert_eq!(last, "end: false ");
            } else {
                assert!(last.contains("stream ended before the response completed"), "{last}");
            }
            n.kill();
            n.wait();
            assert!(!work.path().join("marker").exists(), "the saved tool must not run again");
        };
        ask(open(), "s1", "change credential", false);
        {
            let store = Session::new(open()).unwrap();
            assert_eq!(store.saved_session("ann").unwrap().unwrap().0, "s1");
            assert_eq!(store.request_route("s1").unwrap(), Some(auth::Route::Api));
            store.toggle_kept(1).unwrap();
            store.post(906, "semih", "say", "Use apply_patch for edits.", &crate::store::About::default()).unwrap();
            store.toggle_kept(906).unwrap();
        }
        ask(open(), "s1", "try again", true);
        let (resumed, forked) = {
            let store = Session::new(open()).unwrap();
            let (resumed, origin) = store.saved_session("ann").unwrap().unwrap();
            assert_ne!(resumed, "s1");
            assert_eq!(origin.as_deref(), Some("origin"));
            assert_eq!(store.request_route(&resumed).unwrap(), Some(auth::Route::Plan));
            let (forked, _, gone) = fork(&store, "s1", &at, || "rewind".into()).unwrap();
            assert!(gone.is_none());
            store.save_session("ann", &forked, Some("origin")).unwrap();
            (resumed, forked)
        };
        ask(open(), &forked, "back to the old reply", true);
        let store = Session::new(open()).unwrap();
        let rewound = store.saved_session("ann").unwrap().unwrap().0;
        assert_ne!(rewound, forked);
        assert_eq!(store.request_route(&rewound).unwrap(), Some(auth::Route::Plan));
        let only_standing = |body: &Value| texts(body).into_iter().filter(|text| text.starts_with(crate::server::STANDING)).collect::<Vec<_>>();
        let current = format!("{}#906 semih [say] Use apply_patch for edits.\n\n", crate::server::STANDING);
        let old = format!("{}#1 semih [say] old rule\n\n", crate::server::STANDING);
        for (session, expected) in [("s1", &old), (resumed.as_str(), &current), (rewound.as_str(), &current)] {
            let mut items = Vec::new();
            store.items_of(session, &mut items).unwrap();
            assert_eq!(only_standing(&serde_json::json!({"input": items})), [expected.as_str()], "{session}");
        }
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 10);
        for (reject, summarize, old) in [(2, 3, "s1"), (4, 5, "s1"), (7, 8, forked.as_str())] {
            assert_eq!(got[reject]["prompt_cache_key"], old);
            assert_eq!(got[summarize]["prompt_cache_key"], old);
            assert!(got[reject]["input"].as_array().unwrap().iter().any(|item| item["encrypted_content"] == "sealed"));
            assert!(got[summarize]["input"].as_array().unwrap().iter().all(|item| item.get("encrypted_content").is_none()));
            assert_eq!(output(&got[summarize], "call-1"), output(&got[1], "call-1"));
        }
        assert_eq!(got[6]["prompt_cache_key"], resumed);
        assert_eq!(only_standing(&got[6]), [current.as_str()]);
        assert!(texts(&got[6]).iter().any(|t| t.contains("kept summary")));
        assert!(texts(&got[6]).iter().all(|t| !t.contains("uncommitted summary")));
        assert_eq!(got[9]["prompt_cache_key"], rewound);
        assert_eq!(only_standing(&got[9]), [current.as_str()]);
        assert!(texts(&got[8]).iter().all(|t| t != "try again"));
        assert!(texts(&got[9]).iter().any(|t| t.contains("rewind summary")));
    }

    const NO_MODEL: Turn = Turn { model: None, effort: None, planning: false, suggest: None };

    /// A turn the person's post starts: its member guesses @semih's next
    /// message after it.
    const FROM_SEMIH: Turn = Turn { model: None, effort: None, planning: false, suggest: Some("semih") };

    /// The events up to the next turn's end, and the one after it within
    /// `after`, if any, each as label() names it.
    fn turn_and_next(events: &Receiver<(usize, AgentEvent)>, after: Duration) -> (Vec<String>, Option<String>) {
        let mut got = Vec::new();
        loop {
            let e = events.recv_timeout(Duration::from_secs(5)).unwrap().1;
            let end = matches!(e, AgentEvent::TurnEnd { .. });
            got.push(label(&e));
            if end {
                return (got, events.recv_timeout(after).ok().map(|e| label(&e.1)));
            }
        }
    }

    fn label(e: &AgentEvent) -> String {
        match e {
            AgentEvent::Suggestion(s) => format!("suggestion: {s}"),
            AgentEvent::TurnEnd { is_error, error, .. } => format!("end: {is_error} {error}"),
            _ => "other".into(),
        }
    }

    fn texts(body: &Value) -> Vec<String> {
        body["input"].as_array().unwrap().iter().map(|i| i["content"][0]["text"].as_str().unwrap_or_default().to_owned()).collect()
    }

    #[test]
    fn a_new_attachment_names_the_image_tool_only_if_the_session_has_it() {
        use super::super::turn::tests::{answer, server};
        let old = "#1 semih [say] See [image: /tmp/my shot.png (open it with Read)]";
        let new = "#1 semih [say] See [image: /tmp/my shot.png (open it with view_image)]";
        let old_user = item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": old}]}));
        for (specs, expected) in [(None, old), (Some(tools(false, false)), old), (Some(tools(true, false)), new)] {
            let db = stoolap::Database::open_in_memory().unwrap();
            crate::store::init_schema(&db).unwrap();
            let store = Session::new(db.clone()).unwrap();
            store.prompt_set("s1", BASE, specs.as_deref().map(RawValue::get)).unwrap();
            store.items_add("s1", std::slice::from_ref(&old_user)).unwrap();
            let (url, got) = server(vec![Some(answer("ok")), Some(answer("continue")), Some(answer("ok"))]);
            let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
            drop(go);
            n.send(old, &FROM_SEMIH).unwrap();
            let (end, next) = turn_and_next(&events, Duration::from_secs(5));
            assert_eq!(end.last().map(String::as_str), Some("end: false "));
            assert_eq!(next.as_deref(), Some("suggestion: continue"));
            drop(n);
            let mut kept = Vec::new();
            store.items_of("s1", &mut kept).unwrap();
            assert_eq!(kept[0].get(), old_user.get());
            let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
            drop(go);
            n.send("continue", &NO_MODEL).unwrap();
            let (end, _) = turn_and_next(&events, Duration::ZERO);
            assert_eq!(end.last().map(String::as_str), Some("end: false "));
            let got = got.lock().unwrap();
            assert_eq!(got.len(), 3);
            let from_store: Value = serde_json::from_str(kept[1].get()).unwrap();
            for request in got.iter() {
                assert_eq!(texts(request)[..2], [old, expected]);
                assert_eq!(request["input"][1], from_store);
            }
        }
    }

    /// semih #9966: after a turn @semih's post started, one request on the
    /// conversation with the ask last guesses their next message: the
    /// same instructions, tools and cache key, no tool call. The
    /// conversation does not keep the ask: the next turn sends none.
    #[test]
    fn a_turn_the_person_started_ends_with_a_guess_at_their_next_message() {
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let (url, got) = server(vec![Some(answer("The tests pass.")), Some(answer("  run clippy too\nand more")), Some(answer("ok"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("check the tests", &FROM_SEMIH).unwrap();
        let (ended, next) = turn_and_next(&events, Duration::from_secs(5));
        assert_eq!(ended.last().map(String::as_str), Some("end: false "));
        assert_eq!(next.as_deref(), Some("suggestion: run clippy too"));
        // the next turn, a wake: no guess after it
        n.send("go on", &NO_MODEL).unwrap();
        let (_, after) = turn_and_next(&events, Duration::from_millis(500));
        assert!(after.is_none(), "{after:?}");
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 3);
        let (main, guess, next) = (&got[0], &got[1], &got[2]);
        for key in ["_instructions", "tools", "prompt_cache_key", "model"] {
            assert_eq!(main[key], guess[key], "{key}");
        }
        assert_eq!(guess["tool_choice"], "none");
        // the conversation, its answer, then the ask
        let mut asked = texts(guess);
        let ask = asked.pop().unwrap();
        assert!(ask.contains("next message that @semih will probably send"), "{ask}");
        let mut conversation = texts(main);
        conversation.push("The tests pass.".into());
        assert_eq!(asked, conversation);
        assert!(texts(next).iter().all(|t| !t.contains("will probably send")), "the ask was kept");
        let mut out = String::new();
        Session::new(db).unwrap().query("SELECT kind FROM openai_requests ORDER BY id", 4096, &mut out).unwrap();
        let kinds: Vec<&str> = out.lines().skip(1).filter(|l| !l.starts_with('(')).map(str::trim).collect();
        assert_eq!(kinds, ["turn", "suggest", "turn"]);
    }

    /// Task 993: plan mode holds while collab says so, and ends as the
    /// person approves, also for a send already in the channel.
    #[test]
    fn a_plan_sent_back_still_refuses_a_write_and_an_approved_one_does_not() {
        use super::super::turn::tests::{answer, calls, output, server};
        let touch = |f: &str| Some(calls(f, "shell", serde_json::json!({"command": format!("touch {f}")})));
        let (url, got) = server(vec![touch("a"), Some(answer("x")), touch("b"), Some(answer("x")), touch("c"), Some(answer("x"))]);
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let (mut n, events, dir, go) = member_at(&url, Some("openai/gpt-test"), db);
        let plan = Turn { planning: true, ..NO_MODEL };
        // its own mode plan, as for one started while its plan waits
        // (astra #10251)
        n.set_mode("plan").unwrap();
        drop(go);
        n.send("plan it", &plan).unwrap();
        turn_and_next(&events, Duration::ZERO);
        // sent back: it plans still
        n.send("sent back", &plan).unwrap();
        turn_and_next(&events, Duration::ZERO);
        // approved: collab leaves plan mode first, then sends the verdict
        n.set_mode("auto").unwrap();
        n.send("approved", &NO_MODEL).unwrap();
        turn_and_next(&events, Duration::ZERO);
        let got = got.lock().unwrap();
        for (req, f) in [(1, "a"), (3, "b")] {
            assert!(output(&got[req], f).contains("you are planning"), "{f}: {}", output(&got[req], f));
            assert!(!dir.path().join(f).exists(), "{f}");
        }
        assert_eq!(output(&got[5], "c"), "exit code: 0\n");
        assert!(dir.path().join("c").exists());
    }

    /// A send that plans, still in the channel as the plan is approved:
    /// its turn writes.
    #[test]
    fn a_plan_approved_before_its_send_runs_lets_that_turn_write() {
        use super::super::turn::tests::{answer, calls, output, server};
        let (url, got) = server(vec![Some(calls("a", "shell", serde_json::json!({"command": "touch a"}))), Some(answer("x"))]);
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let (mut n, events, dir, go) = member_at(&url, Some("openai/gpt-test"), db);
        n.send("plan it", &Turn { planning: true, ..NO_MODEL }).unwrap();
        n.set_mode("auto").unwrap();
        go.send(()).unwrap();
        turn_and_next(&events, Duration::ZERO);
        assert_eq!(output(&got.lock().unwrap()[1], "a"), "exit code: 0\n");
        assert!(dir.path().join("a").exists());
    }

    /// Waits until the server got `n` requests.
    fn asked(got: &std::sync::Mutex<Vec<Value>>, n: usize) {
        let end = Instant::now() + Duration::from_secs(5);
        while got.lock().unwrap().len() < n {
            assert!(Instant::now() < end, "no request {n}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A new send cuts a guess still asked: no suggestion comes, and the
    /// next turn runs at once; so does /stop.
    #[test]
    fn a_send_or_stop_cuts_the_guess_and_a_long_or_failed_one_shows_nothing() {
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let long = "word ".repeat(21);
        let refused = "HTTP/1.1 503 No\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}".to_owned();
        let answers = vec![Some(answer("a")), None, Some(answer("b")), None, Some(answer("c")), Some(answer(&long)), Some(answer("d")), Some(refused)];
        let (url, got) = server(answers);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("one", &FROM_SEMIH).unwrap();
        turn_and_next(&events, Duration::ZERO);
        // the guess's stream is held open: the next send cuts it
        asked(&got, 2);
        let start = Instant::now();
        n.send("two", &FROM_SEMIH).unwrap();
        let (ended, next) = turn_and_next(&events, Duration::ZERO);
        assert!(ended.iter().all(|e| !e.starts_with("suggestion")), "{ended:?}");
        assert!(start.elapsed() < Duration::from_secs(5), "the guess was not cut");
        assert!(next.is_none(), "{next:?}");
        // the second guess is held too: /stop on the ended turn cuts it
        asked(&got, 4);
        n.hush();
        // its row comes once the stream is cut, long before the hold ends
        let store = Session::new(db.clone()).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            let mut out = String::new();
            store.query("SELECT error FROM openai_requests WHERE kind = 'suggest' AND error = 'stopped'", 4096, &mut out).unwrap();
            if out.lines().skip(1).filter(|l| !l.starts_with('(')).count() == 2 {
                break;
            }
            assert!(Instant::now() < end, "the guess was not cut: {out}");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(events.try_recv().is_err(), "a guess showed");
        n.send("three", &FROM_SEMIH).unwrap();
        // a long guess shows nothing
        let (ended, next) = turn_and_next(&events, Duration::from_millis(500));
        assert!(ended.iter().chain(&next).all(|e| !e.starts_with("suggestion")), "{ended:?} {next:?}");
        // a refused one neither, and it is not sent again
        n.send("four", &FROM_SEMIH).unwrap();
        let (_, next) = turn_and_next(&events, Duration::from_millis(500));
        assert!(next.is_none(), "{next:?}");
        assert_eq!(got.lock().unwrap().len(), 8);
    }

    /// A login whose first token is good; then the person must sign in.
    struct EndsAfterOne(u32);

    impl Login for EndsAfterOne {
        fn access(&mut self, _: &AtomicBool) -> Result<String, Failure> {
            self.0 += 1;
            if self.0 == 1 { Ok("t".into()) } else { Err(Failure::SignIn("signed out".into())) }
        }
        fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
            Ok(false)
        }
    }

    #[test]
    fn signing_in_with_an_api_key_does_not_resume_a_waiting_plan_request() {
        let home = tempfile::tempdir().unwrap();
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(crate::hub::Hub::new(Session::new(db).unwrap()).unwrap());
        let stop = AtomicBool::new(false);
        let (tx, _) = mpsc::channel();
        let (reply, rx) = mpsc::channel();
        let mut pending = SignIn {
            ix: 0,
            events: tx,
            reply: Reply::Waiting(rx, Instant::now() + Duration::from_secs(1)),
            starting: false,
            login: Err(Failure::SignIn(auth::NOT_SIGNED_IN.into())),
            managed: Some(Some(hub.clone())),
        };
        hub.openai_selection.lock().unwrap().test_api =
            Some(auth::TestApi { url: "http://127.0.0.1:1/v1".into(), home: home.path().to_owned(), env: Some("test-api-key".into()) });
        reply.send(()).unwrap();
        assert!(matches!(pending.access(&stop), Err(Failure::Other(message)) if message.contains("Send the request again")));
        assert_eq!(pending.route(), auth::Route::Plan);
        pending.prepare().unwrap();
        assert_eq!(pending.route(), auth::Route::Api);
    }

    /// astra, task 1006: a member's sign-in request says why, as its
    /// login failed: none kept, or one that can no longer be used (a
    /// refused refresh: login's tests give its failure that need).
    #[test]
    fn a_sign_in_request_says_why() {
        use crate::harness::login::Need;
        struct Fails(Failure);
        impl Login for Fails {
            fn access(&mut self, _: &AtomicBool) -> Result<String, Failure> {
                Err(self.0.clone())
            }
            fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
                Ok(false)
            }
        }
        for (failure, need) in [(auth::NOT_SIGNED_IN, Need::Missing), ("signed out", Need::Ended)] {
            let (tx, events) = mpsc::channel();
            let login: Box<dyn Login> = Box::new(Fails(Failure::SignIn(failure.into())));
            let mut s = SignIn { ix: 0, events: tx, reply: Reply::NotAsked, starting: false, login: Ok(login), managed: None };
            let asked = std::thread::spawn(move || s.access(&AtomicBool::new(false)));
            let Ok((0, AgentEvent::LoginNeeded(Provider::Codex, got, reply))) = events.recv_timeout(Duration::from_secs(5)) else { panic!("no sign-in asked") };
            assert_eq!(got, need, "{failure}");
            // the window canceled: the access fails, nothing waits on
            drop(reply);
            assert!(asked.join().unwrap().is_err());
        }
    }

    /// astra #10085: a guess whose sign-in ended asks nobody to sign in,
    /// sends nothing and keeps no request.
    #[test]
    fn a_guess_never_asks_for_a_sign_in() {
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let (url, got) = server(vec![Some(answer("a")), Some(answer("b"))]);
        let (mut n, events, _dir, go) = member_on(&url, Some("openai/gpt-test"), db.clone(), Box::new(EndsAfterOne(0)));
        drop(go);
        n.send("one", &FROM_SEMIH).unwrap();
        let (ended, next) = turn_and_next(&events, Duration::from_millis(500));
        assert_eq!(ended.last().map(String::as_str), Some("end: false "));
        // no LoginNeeded, no suggestion: nothing after the turn's end
        assert!(next.is_none(), "{next:?}");
        assert_eq!(got.lock().unwrap().len(), 1);
        let mut out = String::new();
        Session::new(db).unwrap().query("SELECT kind FROM openai_requests", 4096, &mut out).unwrap();
        let kinds: Vec<&str> = out.lines().skip(1).filter(|l| !l.starts_with('(')).map(str::trim).collect();
        assert_eq!(kinds, ["turn"]);
    }

    /// fable #9997: once the plan's usage limit refused a request of this
    /// run, its service's members guess no more.
    #[test]
    fn no_guess_once_the_plan_s_usage_is_low() {
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let body = r#"{"error":{"code":"subscription_sharing_usage_unavailable","message":"m"}}"#;
        let low = format!("HTTP/1.1 503 No\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let (url, got) = server(vec![Some(answer("a")), Some(low), Some(answer("b"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db);
        drop(go);
        n.send("one", &FROM_SEMIH).unwrap();
        turn_and_next(&events, Duration::from_millis(500));
        assert!(super::super::low(&url, None));
        n.send("two", &FROM_SEMIH).unwrap();
        let (_, next) = turn_and_next(&events, Duration::from_millis(500));
        assert!(next.is_none(), "{next:?}");
        assert_eq!(got.lock().unwrap().len(), 3);
    }

    /// A token whose sign-in the test names: another account's sign-in on
    /// the same service.
    struct Named(Arc<Mutex<&'static str>>);

    impl Login for Named {
        fn access(&mut self, _: &AtomicBool) -> Result<String, Failure> {
            Ok("t".into())
        }
        fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
            Ok(false)
        }
        fn sign_in(&self) -> Option<String> {
            Some((*self.0.lock().unwrap()).to_owned())
        }
    }

    /// task 987: while a window of the plan was last told at 80% or over,
    /// no guess; an answer that tells only another window keeps it so;
    /// one that tells it less starts them again (astra #10862). Another
    /// sign-in's usage does not stop them.
    #[test]
    fn no_guess_while_a_plan_window_is_at_80_percent() {
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let head = |five: Option<u32>, week: Option<u32>| {
            let five = five.map(|u| format!("x-codex-primary-used-percent: {u}\r\nx-codex-primary-window-minutes: 300\r\n")).unwrap_or_default();
            let week = week.map(|u| format!("x-codex-secondary-used-percent: {u}\r\nx-codex-secondary-window-minutes: 10080\r\n")).unwrap_or_default();
            format!("HTTP/1.1 200 OK\r\n{five}{week}connection: close\r\n\r\n")
        };
        let (url, got) = server(vec![
            Some(format!("{}{}", head(Some(20), Some(81)), answer("a"))),
            Some(format!("{}{}", head(Some(20), None), answer("b"))),
            Some(format!("{}{}", head(None, Some(79)), answer("c"))),
            Some(answer("go on")),
            Some(format!("{}{}", head(None, Some(85)), answer("d"))),
            Some(answer("e")),
            Some(answer("as b")),
        ]);
        let who = Arc::new(Mutex::new("a"));
        let (mut n, events, _dir, go) = member_on(&url, Some("openai/gpt-test"), db, Box::new(Named(who.clone())));
        drop(go);
        let mut turn = |text: &str, wait: Duration| {
            n.send(text, &FROM_SEMIH).unwrap();
            turn_and_next(&events, wait).1
        };
        let short = Duration::from_millis(500);
        // the week at 81%: none
        assert_eq!(turn("one", short), None);
        // only the five hours told: the week's 81% stays
        assert_eq!(turn("two", short), None);
        assert_eq!(got.lock().unwrap().len(), 2);
        // the week at 79%: one again
        assert_eq!(turn("three", Duration::from_secs(5)).as_deref(), Some("suggestion: go on"));
        // the week at 85% under a; b signs in, its answer tells none
        assert_eq!(turn("four", short), None);
        *who.lock().unwrap() = "b";
        assert_eq!(turn("five", Duration::from_secs(5)).as_deref(), Some("suggestion: as b"));
    }

    /// The next event: a turn's end, as (is_error, error).
    fn ended(events: &Receiver<(usize, AgentEvent)>) -> (bool, String) {
        match events.recv_timeout(Duration::from_secs(5)).unwrap().1 {
            AgentEvent::TurnEnd { is_error, error, .. } => (is_error, error),
            _ => panic!("not a turn's end"),
        }
    }

    #[test]
    fn a_send_stopped_before_the_thread_takes_it_never_runs() {
        let (mut n, events, _dir, go) = member();
        n.send("one", &NO_MODEL).unwrap();
        n.send("two", &NO_MODEL).unwrap();
        n.interrupt().unwrap();
        n.send("three", &NO_MODEL).unwrap();
        go.send(()).unwrap();
        // a send that ran would end with "no model"; a cut one, stopped
        assert_eq!(ended(&events), (false, String::new()));
        assert_eq!(ended(&events), (false, String::new()));
        let (is_error, error) = ended(&events);
        assert!(is_error && error.contains("no model"), "the send after /stop runs: {error}");
    }

    #[test]
    fn kill_with_sends_queued_runs_none_and_ends() {
        let (mut n, events, _dir, go) = member();
        n.send("one", &NO_MODEL).unwrap();
        n.send("two", &NO_MODEL).unwrap();
        n.kill();
        go.send(()).unwrap();
        let start = Instant::now();
        n.wait();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(matches!(events.recv_timeout(Duration::from_secs(1)).unwrap().1, AgentEvent::Exited), "no turn ran");
    }

    #[test]
    fn a_turn_with_no_model_ends_with_why_and_the_member_goes_on() {
        let (mut n, events, _dir, _) = member();
        n.send("hi", &NO_MODEL).unwrap();
        let (_, e) = events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(e, AgentEvent::TurnEnd { is_error: true, error, .. } if error.contains("no model")));
        n.set_mode("plan").unwrap();
        n.compact().unwrap();
        let (_, e) = events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(e, AgentEvent::TurnEnd { is_error: true, .. }));
    }

    #[test]
    fn the_project_s_agents_md_is_the_worktree_s_else_the_main_checkout_s() {
        let (dir, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert_eq!(project_doc(dir.path(), root.path()), None, "no file adds nothing");
        std::fs::write(root.path().join("AGENTS.md"), "\nmain rules\n").unwrap();
        assert_eq!(project_doc(dir.path(), root.path()).as_deref(), Some("main rules"));
        // an empty file in the worktree is none: the main checkout's holds
        std::fs::write(dir.path().join("AGENTS.md"), " \n").unwrap();
        assert_eq!(project_doc(dir.path(), root.path()).as_deref(), Some("main rules"));
        std::fs::write(dir.path().join("AGENTS.md"), "worktree rules").unwrap();
        assert_eq!(project_doc(dir.path(), root.path()).as_deref(), Some("worktree rules"));
        // a long file is read to codex's limit only; the limit falls in the
        // middle of an é here, which goes whole
        let long = format!("a{}", "é".repeat(PROJECT_DOC_MAX));
        assert!(long.len() > 2 * PROJECT_DOC_MAX && !long.is_char_boundary(PROJECT_DOC_MAX));
        std::fs::write(dir.path().join("AGENTS.md"), &long).unwrap();
        let cut = project_doc(dir.path(), root.path()).unwrap();
        assert_eq!(cut.len(), PROJECT_DOC_MAX - 1);
        assert!(long.starts_with(&cut));
    }

    #[test]
    fn the_tools_are_the_own_then_collab_s_in_order_without_wait() {
        let all: Value = serde_json::from_str(tools(true, false).get()).unwrap();
        assert_eq!((all.as_array().unwrap().len(), &all[0]["type"]), (1, &Value::from("namespace")));
        // the service's web search goes after the namespace, as codex sends it
        let web: Value = serde_json::from_str(tools(true, true).get()).unwrap();
        assert_eq!((&web[0], &web[1]), (&all[0], &serde_json::json!({"type": "web_search", "external_web_access": true})));
        assert_eq!(web.as_array().unwrap().len(), 2);
        let list = all[0]["tools"].as_array().unwrap();
        let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
        let mcp: Value = serde_json::from_str(crate::mcp::TOOLS).unwrap();
        let collab: Vec<&str> = mcp["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).filter(|n| *n != "wait").collect();
        assert_eq!(names[..3], ["shell", "apply_patch", "view_image"]);
        assert_eq!(names[3..], collab[..]);
        assert!(names.contains(&"plan_mode"));
        // one name, one tool: collab's do not take the own tools' names
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
        assert!(list[2..].iter().all(|t| t["type"] == "function" && t["strict"] == false && t["parameters"]["type"] == "object"));
        // the same bytes each time: a turn's and a side question's prefix
        assert_eq!(tools(true, true).get(), tools(true, true).get());
        // a session from before view_image: the same list without it
        let old: Value = serde_json::from_str(tools(false, false).get()).unwrap();
        let mut without = all.clone();
        without[0]["tools"].as_array_mut().unwrap().remove(2);
        assert_eq!(old, without);
        // what a session kept goes as it is; none, or no JSON, is the old list
        assert_eq!(kept_tools(Some("[1]".into())).get(), "[1]");
        assert_eq!(kept_tools(None).get(), tools(false, false).get());
        assert_eq!(kept_tools(Some("not json".into())).get(), tools(false, false).get());
    }

    #[test]
    fn the_instructions_hold_the_project_s_agents_md() {
        // the same file makes the same bytes, so a prefix made from them
        // stays in the prompt cache
        let (dir, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = tempfile::tempdir().unwrap();
        let now = || instructions_at("ann", "", dir.path(), root.path(), false, Some(home.path()));
        assert!(!now().contains("AGENTS.md"));
        std::fs::write(dir.path().join("AGENTS.md"), "worktree rules").unwrap();
        let said = now();
        assert!(said.ends_with("The project's own instructions (its AGENTS.md):\n\nworktree rules"), "{said}");
        assert_eq!(said, now());
        // the web line only with the web search, at BASE's end
        assert!(!said.contains("web_search"));
        let web = instructions_at("ann", "", dir.path(), root.path(), true, Some(home.path()));
        assert_eq!(web.replacen(WEB, "", 1), said);
        assert!(web.starts_with(&format!("{BASE}{WEB}\n\n")));
        // the user's skills come after it (task 986)
        let at = home.path().join(".claude/skills/pin");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("SKILL.md"), "---\nname: pin\ndescription: Pin a run.\n---\n").unwrap();
        let said = now();
        let list = super::super::skills::list(Some(home.path()), dir.path(), root.path()).unwrap();
        assert!(said.ends_with(&format!("worktree rules\n\n{list}")), "{said}");
        assert!(list.ends_with(&format!("- pin: Pin a run. ({})", at.join("SKILL.md").display())));
        // its parts by size for the Context window (task 1012), the skills
        // found after an AGENTS.md that quotes their intro
        assert_eq!((estimated_tokens(43, false), estimated_tokens(41, true)), (10, 10));
        let est = |bytes: usize, json: bool| estimated_tokens(bytes, json);
        let doc = format!("worktree rules\n\n{}", super::super::skills::INTRO);
        std::fs::write(dir.path().join("AGENTS.md"), &doc).unwrap();
        let said = now();
        let system = said.find(AGENTS_HEAD).unwrap();
        let web_only = Some(r#"[{"type":"web_search"}]"#.to_owned());
        assert_eq!(
            prompt_tokens(&said, web_only.clone()),
            [est(system, false), est(AGENTS_HEAD.len() + doc.len(), false), est(2 + list.len(), false), est(23, true)]
        );
        // a quote with no list after it is AGENTS.md's, and a split by a
        // character of two or more bytes is no panic (astra #10686)
        std::fs::remove_dir_all(&at).unwrap();
        for doc in [format!("€\n\n{}", super::super::skills::INTRO), format!("€\n\n{} and more", super::super::skills::INTRO)] {
            std::fs::write(dir.path().join("AGENTS.md"), &doc).unwrap();
            let said = now();
            assert_eq!(prompt_tokens(&said, web_only.clone()), [est(system, false), est(AGENTS_HEAD.len() + doc.len(), false), 0, est(23, true)], "{doc}");
        }
        // none of either: all is the system prompt's; no kept tools, the old list
        assert_eq!(prompt_tokens(BASE, None), [est(BASE.len(), false), 0, 0, est(tools(false, false).get().len(), true)]);
    }

    #[test]
    fn a_kept_session_goes_on_and_one_with_nothing_kept_is_new() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db).unwrap();
        let kept: Vec<Box<RawValue>> = [r#"{"type":"message","role":"user"}"#, r#"{"type":"message","role":"assistant"}"#]
            .iter()
            .map(|s| RawValue::from_string((*s).into()).unwrap())
            .collect();
        store.items_add("s1", &kept).unwrap();
        let home = tempfile::tempdir().unwrap();
        let (session, items, gone) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
        assert_eq!((session.as_str(), gone), ("s1", None));
        assert_eq!(items.iter().map(|i| i.get()).collect::<Vec<_>>(), kept.iter().map(|i| i.get()).collect::<Vec<_>>());
        // a codex thread with no rollout is gone, and says why; no session asked is new
        let (session, items, gone) = resume(&store, home.path(), Some("thread-1"), || "new".into()).unwrap();
        assert_eq!((session.as_str(), items.len(), gone.as_deref()), ("new", 0, Some("no rollout of thread thread-1")));
        let (session, items, gone) = resume(&store, home.path(), None, || "new".into()).unwrap();
        assert_eq!((session.as_str(), items.len(), gone), ("new", 0, None));
    }

    /// Session "s1" kept in `db`: `turns` user messages, of BASE's
    /// instructions and tools, estimated at `tokens` in all.
    fn kept_session(db: &stoolap::Database, tokens: u64, turns: usize) {
        let msg = |n: usize| item(&serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "a".repeat(n)}]}));
        let specs = tools(true, false);
        let mut items: Vec<_> = (0..turns).map(|_| msg(0)).collect();
        let each = (tokens - estimated_context(BASE, &specs, &items)) as f64 * JSON_BYTES_PER_TOKEN / turns as f64;
        items = (0..turns).map(|_| msg(each as usize)).collect();
        // the last one to the token
        let mut n = each as usize;
        while estimated_context(BASE, &specs, &items) != tokens {
            n = if estimated_context(BASE, &specs, &items) < tokens { n + 1 } else { n - 1 };
            items[turns - 1] = msg(n);
        }
        Session::new(db.clone()).unwrap().items_add("s1", &items).unwrap();
    }

    /// The kinds of the requests kept in `db`, in order.
    fn kinds(db: &stoolap::Database) -> Vec<String> {
        let mut out = String::new();
        Session::new(db.clone()).unwrap().query("SELECT kind FROM openai_requests ORDER BY id", 4096, &mut out).unwrap();
        out.lines().skip(1).filter(|l| !l.starts_with('(')).map(|l| l.trim().to_owned()).collect()
    }

    /// Task 963: a conversation it goes on with (a codex thread, a session
    /// after a restart) is estimated before its first request: one past
    /// 90% of the window compacts first, not after a refusal; near the
    /// line, 89% does not, 91% does (fable #10617).
    #[test]
    fn a_full_conversation_it_goes_on_with_compacts_before_its_first_request() {
        use super::super::turn::WINDOW;
        use super::super::turn::tests::{answer, server};
        for (share, want) in [(89, vec!["turn"]), (91, vec!["compact", "turn"])] {
            let db = stoolap::Database::open_in_memory().unwrap();
            crate::store::init_schema(&db).unwrap();
            kept_session(&db, WINDOW * share / 100, 4);
            let (url, _) = server(vec![Some(answer(if want.len() == 2 { "sum" } else { "ok" })), Some(answer("ok"))]);
            let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
            drop(go);
            n.send("go on", &NO_MODEL).unwrap();
            assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "), "{share}%");
            assert_eq!(kinds(&db), want, "{share}%");
        }
    }

    /// Task 963: one larger than the window: the compaction's own request
    /// leaves the oldest user turns out until it fits, so no request is
    /// refused; after it, a restart estimates the summary and does not
    /// compact again (fable #10617, 4).
    #[test]
    fn one_larger_than_the_window_is_compacted_in_a_request_that_fits() {
        use super::super::turn::WINDOW;
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        kept_session(&db, WINDOW * 3 / 2, 6);
        let (url, got) = server(vec![Some(answer("sum")), Some(answer("ok")), Some(answer("ok"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        assert_eq!(kinds(&db), ["compact", "turn"]);
        let (size, input) = first_request(&got);
        // 3 of the 6 turns, 64.6k tokens each, and the ask for a summary
        assert!(size <= WINDOW && input.len() == 4, "{size} tokens in {} items", input.len());
        drop(n);
        // a restart on the compacted session: its summary is small
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("and now", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        assert_eq!(kinds(&db), ["compact", "turn", "turn"]);
    }

    /// The first request `got`: its tokens as [`estimated_context`] counts
    /// them, and its items.
    fn first_request(got: &std::sync::Mutex<Vec<serde_json::Value>>) -> (u64, Vec<serde_json::Value>) {
        let sent = got.lock().unwrap()[0].clone();
        let input: Vec<Box<RawValue>> = sent["input"].as_array().unwrap().iter().map(|i| RawValue::from_string(i.to_string()).unwrap()).collect();
        let size = estimated_context(sent["_instructions"].as_str().unwrap(), &RawValue::from_string(sent["tools"].to_string()).unwrap(), &input);
        (size, sent["input"].as_array().unwrap().clone())
    }

    /// astra #10714: a conversation that fills the window to the token
    /// leaves room for the ask for a summary in its first request.
    #[test]
    fn a_conversation_that_fills_the_window_is_cut_for_the_ask_too() {
        use super::super::turn::WINDOW;
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        kept_session(&db, WINDOW, 4);
        let (url, got) = server(vec![Some(answer("sum")), Some(answer("ok"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        assert_eq!(kinds(&db), ["compact", "turn"]);
        let (size, input) = first_request(&got);
        // 3 of the 4 turns, and the ask
        assert!(size <= WINDOW && input.len() == 4, "{size} tokens in {} items", input.len());
    }

    /// astra #10714: one user turn whose tool output is past the window
    /// alone: the output is cut before the first request, its call kept
    /// with it.
    #[test]
    fn one_turn_past_the_window_has_its_output_cut_before_the_first_request() {
        use super::super::turn::WINDOW;
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let items = [
            serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "read the log"}]}),
            serde_json::json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{\"command\":\"cat log\"}"}),
            serde_json::json!({"type": "function_call_output", "call_id": "c1", "output": "a".repeat(WINDOW as usize * 6)}),
        ];
        Session::new(db.clone()).unwrap().items_add("s1", &items.iter().map(item).collect::<Vec<_>>()).unwrap();
        let (url, got) = server(vec![Some(answer("sum")), Some(answer("ok"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        assert_eq!(kinds(&db), ["compact", "turn"]);
        let (size, input) = first_request(&got);
        assert!(size <= WINDOW, "{size} tokens");
        assert_eq!(input.len(), 4);
        assert_eq!((&input[1]["call_id"], &input[2]["call_id"]), (&serde_json::json!("c1"), &serde_json::json!("c1")));
        assert!(input[2]["output"].as_str().unwrap().len() < 100, "{}", input[2]["output"]);
    }

    /// Task 963: /stop while the compaction before the first request
    /// runs ends the turn with the conversation as it was kept; the next
    /// start decides the same (fable #10617, 6).
    #[test]
    fn a_stop_in_the_compaction_before_the_first_request_keeps_the_conversation() {
        use super::super::turn::WINDOW;
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        kept_session(&db, WINDOW * 95 / 100, 4);
        let mut before = Vec::new();
        Session::new(db.clone()).unwrap().items_of("s1", &mut before).unwrap();
        let (url, got) = server(vec![None, Some(answer("sum")), Some(answer("ok"))]);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        // the compaction's request waits on the server
        let start = Instant::now();
        while got.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let start = Instant::now();
        n.interrupt().unwrap();
        let (ended, _) = turn_and_next(&events, Duration::ZERO);
        assert!(ended.last().is_some_and(|e| e.starts_with("end: ")), "{ended:?}");
        assert!(start.elapsed() < Duration::from_secs(5), "/stop cut the wait");
        // kept as it was, the message too
        let mut after = Vec::new();
        Session::new(db.clone()).unwrap().items_of("s1", &mut after).unwrap();
        assert_eq!(after[..before.len()].iter().map(|i| i.get()).collect::<Vec<_>>(), before.iter().map(|i| i.get()).collect::<Vec<_>>());
        drop(n);
        let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        assert_eq!(kinds(&db).iter().filter(|k| *k == "compact").count(), 2, "{:?}", kinds(&db));
    }

    /// What the estimate costs a member's start (task 963, fable #10617 5):
    /// a 1 MB conversation of text, tool calls and reasoning, and a 20 MB
    /// one that holds 16 images of 1 MB too. Run alone:
    /// cargo test --release estimate_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn estimate_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let raw = |v: Value| RawValue::from_string(v.to_string()).unwrap();
        // a round as a turn keeps it: ~10 KB
        let round = |n: usize| {
            [
                raw(
                    serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("ask {n}\n{}", "x".repeat(2_000))}]}),
                ),
                raw(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "e".repeat(3_000)})),
                raw(serde_json::json!({"type": "function_call", "call_id": format!("c{n}"), "name": "shell", "arguments": "{\"command\":\"cargo test -q\"}"})),
                raw(serde_json::json!({"type": "function_call_output", "call_id": format!("c{n}"), "output": "ok \"quoted\"\n".repeat(300)})),
                raw(serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done ".repeat(200)}]})),
            ]
        };
        let small: Vec<Box<RawValue>> = (0..100).flat_map(round).collect();
        let mut large: Vec<Box<RawValue>> = (0..400).flat_map(round).collect();
        let url = format!("data:image/png;base64,{}", "A".repeat(1 << 20));
        large.extend((0..16).map(|n| {
            raw(serde_json::json!({"type": "function_call_output", "call_id": format!("i{n}"), "output": [{"type": "input_image", "image_url": url}]}))
        }));
        let specs = tools(true, false);
        for (what, items) in [("1 MB", &small), ("20 MB with 16 images", &large)] {
            let bytes: usize = items.iter().map(|i| i.get().len()).sum();
            let (allocs, heap) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
            let start = Instant::now();
            let tokens = estimated_context(BASE, &specs, items);
            let took = start.elapsed();
            let (allocs, heap) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - heap);
            println!("{what}: {bytes} bytes, {} items, {tokens} tokens: {took:?}, {allocs} allocations, {heap} bytes", items.len());
        }
    }

    /// What the estimate counts: an image at codex's 1844 tokens, not its
    /// bytes; encrypted reasoning at 3/4 of its length less 650 bytes.
    #[test]
    fn an_image_and_encrypted_reasoning_are_estimated_as_codex_does() {
        let raw = |v: Value| RawValue::from_string(v.to_string()).unwrap();
        let url = format!("data:image/png;base64,{}", "A".repeat(400_000));
        let image = raw(serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_image", "image_url": url}]}));
        let none = raw(serde_json::json!({"type": "message", "role": "user", "content": []}));
        assert_eq!(estimated_item(&image), estimated_item(&none) + 1844 + 9, "1844 and the part's own JSON");
        let shot = raw(serde_json::json!({"type": "function_call_output", "call_id": "c", "output": [{"type": "input_image", "image_url": url}]}));
        let none = raw(serde_json::json!({"type": "function_call_output", "call_id": "c", "output": []}));
        assert_eq!(estimated_item(&shot), estimated_item(&none) + 1844 + 9);
        let sealed = raw(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "x".repeat(4_000)}));
        let open = raw(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": ""}));
        assert_eq!(estimated_item(&sealed), estimated_item(&open) + (3_000_u64 - 650).div_ceil(4));
        // text: its JSON at 4.1 bytes a token
        let text = raw(serde_json::json!({"type": "function_call_output", "call_id": "c", "output": "b".repeat(4_100)}));
        assert_eq!(estimated_item(&text), estimated_tokens(text.get().len(), true));
    }

    #[test]
    fn a_codex_thread_goes_on_from_its_rollout_read_once() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db).unwrap();
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("sessions/2026/12/07");
        std::fs::create_dir_all(&dir).unwrap();
        let rollout = dir.join("rollout-2026-12-07T10-00-00-t1.jsonl");
        let lines = [
            r#"{"ordinal":0,"type":"session_meta","payload":{"id":"t1"}}"#,
            r#"{"ordinal":1,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}}"#,
            r#"{"ordinal":2,"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hello"}]}}"#,
        ];
        std::fs::write(&rollout, lines.join("\n")).unwrap();
        let (session, items, gone) = resume(&store, home.path(), Some("t1"), || "new".into()).unwrap();
        assert_eq!((session.as_str(), items.len(), gone), ("t1", 2, None), "the thread's id goes on");
        // kept: the next start reads the store, not the rollout
        std::fs::remove_file(&rollout).unwrap();
        let (session, again, _) = resume(&store, home.path(), Some("t1"), || "new".into()).unwrap();
        assert_eq!(session, "t1");
        assert_eq!(again.iter().map(|i| i.get()).collect::<Vec<_>>(), items.iter().map(|i| i.get()).collect::<Vec<_>>());
        // a rollout with no message the member can use is gone too
        std::fs::write(dir.join("rollout-2026-12-07T11-00-00-t3.jsonl"), r#"{"ordinal":0,"type":"session_meta","payload":{"id":"t3"}}"#).unwrap();
        let (_, _, gone) = resume(&store, home.path(), Some("t3"), || "new".into()).unwrap();
        assert_eq!(gone.as_deref(), Some("thread t3 holds no message"));
        // back on codex, the OpenAI rows move to a name of their own: the
        // next move reads the thread again, with what codex added (task 964)
        store.openai_move("t1", "t1~openai-1").unwrap();
        let mut moved = Vec::new();
        store.items_of("t1~openai-1", &mut moved).unwrap();
        assert_eq!(moved.len(), 2);
        // a call codex ended before its output is not read: only messages
        // are, so no call is left open
        let call = r#"{"ordinal":3,"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c1","arguments":"{}"}}"#;
        let later = r#"{"ordinal":4,"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"later"}]}}"#;
        std::fs::write(&rollout, [&lines[..], &[call, later]].concat().join("\n")).unwrap();
        let (session, items, _) = resume(&store, home.path(), Some("t1"), || "new".into()).unwrap();
        assert_eq!((session.as_str(), items.len()), ("t1", 3));
        assert!(items.iter().all(|i| !i.get().contains("c1")) && items[2].get().contains("later"));
        let mut kept = Vec::new();
        store.items_of("t1", &mut kept).unwrap();
        assert_eq!(kept.len(), 3);
    }

    /// Task 964, astra #10730: a codex thread moved to OpenAI goes to the
    /// service once in its first request, the OpenAI answer is kept across
    /// a restart, and moved aside, the thread is read again with what codex
    /// added after it, without the OpenAI turns.
    #[test]
    fn a_thread_moved_to_openai_is_sent_once_and_its_openai_turns_kept() {
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("sessions/2026/12/08");
        std::fs::create_dir_all(&dir).unwrap();
        let rollout = dir.join("rollout-2026-12-08T10-00-00-s1.jsonl");
        let say = |n: u32, role: &str, kind: &str, text: &str| {
            format!(
                r#"{{"ordinal":{n},"type":"response_item","payload":{{"type":"message","role":"{role}","content":[{{"type":"{kind}","text":"{text}"}}]}}}}"#
            )
        };
        let lines = [
            r#"{"ordinal":0,"type":"session_meta","payload":{"id":"s1"}}"#.to_owned(),
            say(1, "user", "input_text", "on codex"),
            say(2, "assistant", "output_text", "codex says"),
        ];
        std::fs::write(&rollout, lines.join("\n")).unwrap();
        resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
        let (url, got) = server(vec![Some(answer("openai says")), Some(answer("ok"))]);
        for ask in ["on openai", "after a restart"] {
            let (mut n, events, _dir, go) = member_at(&url, Some("openai/gpt-test"), db.clone());
            drop(go);
            n.send(ask, &NO_MODEL).unwrap();
            let (end, _) = turn_and_next(&events, Duration::ZERO);
            assert_eq!(end.last().map(String::as_str), Some("end: false "));
        }
        let got = got.lock().unwrap();
        assert_eq!(texts(&got[0]), ["on codex", "codex says", "on openai"]);
        assert_eq!(texts(&got[1]), ["on codex", "codex says", "on openai", "openai says", "after a restart"]);
        // moved back and to OpenAI again: the thread with codex's turn after it
        store.openai_move("s1", "s1~openai-1").unwrap();
        let more = [lines[0].clone(), lines[1].clone(), lines[2].clone(), say(3, "user", "input_text", "back on codex")];
        std::fs::write(&rollout, more.join("\n")).unwrap();
        let (_, items, _) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
        let text = |i: &RawValue| serde_json::from_str::<Value>(i.get()).unwrap()["content"][0]["text"].as_str().unwrap().to_owned();
        assert_eq!(items.iter().map(|i| text(i)).collect::<Vec<_>>(), ["on codex", "codex says", "back on codex"]);
        let mut kept = Vec::new();
        store.items_of("s1~openai-1", &mut kept).unwrap();
        assert_eq!(kept.len(), 6, "the OpenAI turns stay saved");
    }

    /// Task 1039: a session begun on the old "native/X" goes on as
    /// "openai/X" with the same model, instructions, tools and cache key,
    /// its conversation the one before and the new turn after it.
    #[test]
    fn a_session_begun_on_the_old_prefix_goes_on_with_the_same_bytes() {
        use super::super::turn::tests::{answer, server};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let (url, got) = server(vec![Some(answer("one")), Some(answer("two"))]);
        for (model, ask) in [("native/gpt-test", "first"), ("openai/gpt-test", "after the rename")] {
            let (mut n, events, _dir, go) = member_at(&url, Some(model), db.clone());
            drop(go);
            n.send(ask, &NO_MODEL).unwrap();
            assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        }
        let got = got.lock().unwrap();
        for key in ["model", "_instructions", "tools", "prompt_cache_key"] {
            assert_eq!(got[0][key], got[1][key], "{key}");
        }
        assert_eq!(got[1]["model"], "gpt-test");
        assert_eq!(texts(&got[1]), ["first", "one", "after the rename"]);
    }

    #[test]
    fn a_migrated_disk_session_replays_its_raw_items_and_cache_key() {
        use super::super::turn::tests::{answer, server_on};
        use crate::store::openai_rename;
        let disk = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", disk.path().join("db").display());
        let legacy = stoolap::Database::open(&dsn).unwrap();
        openai_rename::old_schema(&legacy);
        let session = "native-saved";
        let item = r#"{ "type":"reasoning", "id":"rs_test", "encrypted_content":"unchanged", "summary":[] }"#;
        legacy.execute("INSERT INTO sessions (name, session) VALUES ('ann', $1)", (session,)).unwrap();
        legacy.execute("INSERT INTO native_items (session, item) VALUES ($1, $2)", (session, item)).unwrap();
        legacy.execute("INSERT INTO native_prompts (session, instructions) VALUES ($1, 'the kept instructions')", (session,)).unwrap();
        drop(legacy);

        let db = stoolap::Database::open(&dsn).unwrap();
        openai_rename::init(&db, disk.path()).unwrap();
        let saved = Session::new(db.clone()).unwrap().saved_session("ann").unwrap().unwrap().0;
        assert_eq!(saved, session);
        let (url, got) = server_on(vec![Some(answer("continued"))], true);
        let (mut n, events, _dir, go) = member_on_session(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), &saved);
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        let got = got.lock().unwrap();
        assert_eq!(got[0]["prompt_cache_key"], session);
        assert_eq!(got[0]["_instructions"], "the kept instructions");
        assert!(got[0]["_raw"].as_str().unwrap().contains(item));
    }

    /// Task 1099: a session saved before move_lines was listed goes on with
    /// the tools and instructions it was sent with, its items and its
    /// call/output pairs byte for byte; move_lines comes with a new session.
    #[test]
    fn a_session_saved_before_move_lines_goes_on_with_its_own_tools() {
        use super::super::turn::tests::{answer, server_on};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db.clone()).unwrap();
        let mut old: Value = serde_json::from_str(tools(false, false).get()).unwrap();
        // collab's tools sit in a namespace among the others
        for spec in old.as_array_mut().unwrap() {
            if let Some(inner) = spec["tools"].as_array_mut() {
                inner.retain(|t| t["name"] != "move_lines");
            }
        }
        let old = old.to_string();
        let items = [
            r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"split it"}]}"#,
            r#"{"type":"function_call","call_id":"c1","name":"apply_patch","arguments":"{\"patch\":\"x\"}"}"#,
            r#"{"type":"function_call_output","call_id":"c1","output":"Success."}"#,
        ];
        let raw: Vec<Box<RawValue>> = items.iter().map(|s| RawValue::from_string((*s).into()).unwrap()).collect();
        store.items_add("before-1099", &raw).unwrap();
        store.prompt_set("before-1099", "the kept instructions", Some(&old)).unwrap();
        store.call_started("before-1099", "c1", "apply_patch").unwrap();
        store.call_done("before-1099", "c1", "Success.", false).unwrap();
        db.execute("INSERT INTO sessions (name, session) VALUES ('ann', 'before-1099')", ()).unwrap();
        let (url, got) = server_on(vec![Some(answer("went on"))], true);
        let (mut n, events, _dir, go) = member_on_session(&url, Some("openai/gpt-test"), db, Box::new(auth::Token("sk-test".into())), "before-1099");
        drop(go);
        n.send("go on", &NO_MODEL).unwrap();
        assert_eq!(turn_and_next(&events, Duration::ZERO).0.last().map(String::as_str), Some("end: false "));
        let got = got.lock().unwrap();
        let sent: Value = serde_json::from_str(got[0]["_raw"].as_str().unwrap()).unwrap();
        assert_eq!(sent["tools"].to_string(), old, "the tools it was sent with");
        assert!(!sent["tools"].to_string().contains("move_lines"));
        assert_eq!((sent["input"][0]["role"].as_str(), sent["input"][0]["content"][0]["text"].as_str()), (Some("developer"), Some("the kept instructions")));
        let body = got[0]["_raw"].as_str().unwrap();
        assert!(items.iter().all(|i| body.contains(i)), "{body}");
        let input = sent["input"].as_array().unwrap();
        let pairs = |kind: &str| input.iter().filter(|i| i["type"] == kind && i["call_id"] == "c1").count();
        assert_eq!((pairs("function_call"), pairs("function_call_output")), (1, 1));
        // a new session gets move_lines
        assert!(tools(false, false).get().contains(r#""name":"move_lines""#));
    }

    #[test]
    fn a_rewind_forks_the_conversation_at_a_reply_and_keeps_the_old_one() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db).unwrap();
        let raw = |s: &str| RawValue::from_string(s.into()).unwrap();
        let all = vec![
            raw(r#"{"type":"message","role":"user","content":"one"}"#),
            raw(r#"{"type":"message","role":"assistant","content":"first"}"#),
            raw(r#"{"type":"message","role":"user","content":"two"}"#),
            raw(r#"{"type":"message","role":"assistant","content":"second"}"#),
        ];
        let texts = |items: &[Box<RawValue>]| items.iter().map(|i| i.get().to_owned()).collect::<Vec<_>>();
        store.items_add("s1", &all).unwrap();
        store.prompt_set("s1", "you are @ann", Some("[1]")).unwrap();
        store.set_prompt_route("s1", auth::Route::Api).unwrap();
        // the reply id after "first", as its turn's end told it
        let at = reply_id(&all[..2]).unwrap();
        assert_ne!(Some(&at), reply_id(&all).as_ref());
        let (session, items, gone) = fork(&store, "s1", &at, || "s2".into()).unwrap();
        assert_eq!((session.as_str(), gone), ("s2", None));
        assert_eq!(texts(&items), texts(&all[..2]));
        let (mut kept, mut old) = (Vec::new(), Vec::new());
        store.items_of("s2", &mut kept).unwrap();
        store.items_of("s1", &mut old).unwrap();
        assert_eq!((texts(&kept), texts(&old)), (texts(&all[..2]), texts(&all)), "the fork is kept, the old one stays whole");
        // it goes on with the instructions and tools its prefix was sent with (950, 983)
        assert_eq!(store.prompt_of("s2").unwrap(), Some(("you are @ann".to_owned(), Some("[1]".to_owned()))));
        assert_eq!(store.request_route("s2").unwrap(), Some(auth::Route::Api));
        let (copy, _, _) = fork(&store, "s2", &at, || "copy-of-copy".into()).unwrap();
        assert_eq!(store.request_route(&copy).unwrap(), Some(auth::Route::Api));
        // a compaction since replaced the reply: a new empty session, and why
        store.items_set("s1", &[raw(r#"{"type":"message","role":"user","content":"two"}"#), raw(r#"{"type":"compaction"}"#)], None, None).unwrap();
        let (session, items, gone) = fork(&store, "s1", &at, || "s3".into()).unwrap();
        assert_eq!((session.as_str(), items.len()), ("s3", 0));
        assert!(gone.is_some_and(|w| w.contains("compaction")));
        // an id that is not one goes the same way
        assert!(fork(&store, "s1", "x", || "s4".into()).unwrap().2.is_some());
    }

    #[test]
    fn a_call_cut_by_collab_s_end_gets_its_output_on_resume() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db).unwrap();
        // a round kept before its calls ran, and collab ended: c1 had
        // finished, c2 was running, c0 was answered in a round before
        let round: Vec<Box<RawValue>> = [
            r#"{"type":"function_call","call_id":"c0","name":"shell","arguments":"{}"}"#,
            r#"{"type":"function_call_output","call_id":"c0","output":"zero"}"#,
            r#"{"type":"message","role":"user"}"#,
            r#"{"type":"function_call","call_id":"c1","name":"shell","arguments":"{}"}"#,
            r#"{"type":"function_call","call_id":"c2","name":"apply_patch","arguments":"{}"}"#,
            // a read keeps no row: it changed nothing, and goes again
            r#"{"type":"function_call","call_id":"c3","name":"read","arguments":"{}"}"#,
            // an image read neither: the file is not read on resume (983)
            r#"{"type":"function_call","call_id":"c4","name":"view_image","arguments":"{\"path\":\"s.png\"}"}"#,
        ]
        .iter()
        .map(|s| RawValue::from_string((*s).into()).unwrap())
        .collect();
        store.items_add("s1", &round).unwrap();
        store.call_started("s1", "c1", "shell").unwrap();
        store.call_done("s1", "c1", "exit code: 0\none\n", false).unwrap();
        store.call_started("s1", "c2", "apply_patch").unwrap();
        let home = tempfile::tempdir().unwrap();
        let (_, items, _) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
        let out = |id: &str| -> Vec<String> {
            items
                .iter()
                .map(|i| serde_json::from_str::<serde_json::Value>(i.get()).unwrap())
                .filter(|v| v["type"] == "function_call_output" && v["call_id"] == id)
                .map(|v| v["output"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(out("c0"), ["zero"]);
        assert_eq!(out("c1"), ["exit code: 0\none\n"], "the kept result");
        assert!(matches!(&out("c2")[..], [t] if t.starts_with("apply_patch not run again: collab stopped while it ran")));
        assert_eq!(out("c3"), ["read not run: collab stopped first. Call it again."]);
        assert_eq!(out("c4"), ["view_image not run: collab stopped first. Call it again."]);
        assert_eq!(items.len(), 11);
        // the outputs are kept: a second resume adds none
        let (_, again, _) = resume(&store, home.path(), Some("s1"), || "new".into()).unwrap();
        assert_eq!(again.iter().map(|i| i.get()).collect::<Vec<_>>(), items.iter().map(|i| i.get()).collect::<Vec<_>>());
    }

    #[test]
    fn kill_ends_the_thread_and_says_so() {
        let (mut n, events, _dir, _) = member();
        let start = Instant::now();
        n.kill();
        n.wait();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(matches!(events.recv_timeout(Duration::from_secs(1)).unwrap().1, AgentEvent::Exited));
        assert!(n.send("hi", &NO_MODEL).is_err());
    }
}
