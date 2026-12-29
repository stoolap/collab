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

//! A member on a saved endpoint, `others/<name>/<model>`: no process, a
//! thread of its own (`native::thread`) that runs each turn as Chat
//! Completions requests (`chat`) and collab's tools as `native::run` runs
//! them. The conversation is kept as Chat messages, each round before its
//! calls run, so a call is never run twice after collab ends.

use std::borrow::Cow;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::chat::{self, Answer, Failure};
use super::endpoint::{self, Endpoint};
use crate::harness::native::Tools;
use crate::harness::native::jobs::{self, Jobs};
use crate::harness::native::plan::{PLAN_ASK, proposed, unplanned};
use crate::harness::native::prompt::{self, BASE, Collab, RETAINED, SUMMARIZE, SUMMARY, estimated_tokens};
use crate::harness::native::run::{Answered, Live, Pending, Runner, error, unkept, unknown};
use crate::harness::native::thread::{Cmd, ENDED, Handle};
use crate::harness::{Features, Launch, Listed, Started, runs_watched};
use crate::runtime::member::{AgentEvent, Preview, RequestState, TurnRetry};
use crate::store::{self, Session};

/// Its models are those of the saved endpoints; a model no endpoint lists
/// is not taken.
pub(crate) const FEATURES: Features = Features {
    prefix: endpoint::PREFIX,
    icon: "cpu",
    models: &[],
    listed: Some(listed),
    versions: &[],
    bare_aliases: false,
    diff_by_command: true,
    auto_compact: true,
    plan_price: None,
    plan_mode_tool: true,
    context: false,
    context_total_only: None,
    rewind: false,
    jobs: true,
    steer_jobs: true,
    suggestions: false,
    side_chat: None,
    recap: None,
    records_requests: false,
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
    billing: crate::harness::Billing::Unknown,
    turn_tokens: false,
    turns_usage: true,
    efforts: Some(&["default"]),
    default_effort: Some("default"),
    speed: None,
    effort_change: None,
    catalog_ids: false,
};

/// How a session begun here is named.
const SESSION: &str = "others-";

/// The longest wait for the next part of an answer.
const IDLE: Duration = Duration::from_secs(300);

/// The waits before each new try of a request that failed for a reason
/// another try may not have (429, 5xx, a lost connection).
const RETRIES: [u64; 3] = [1, 2, 4];

/// Why view_image refuses: no image goes to an endpoint.
const NO_IMAGES: &str = "this member's endpoint takes no images";

/// The models of each endpoint saved under collab's home, as
/// `<name>/<model id>` and the model's name.
fn listed() -> Vec<Listed> {
    let Ok(home) = crate::platform::paths::collab_home() else { return Vec::new() };
    endpoint::list(&home)
        .into_iter()
        .filter_map(|(_, e)| e.ok())
        .flat_map(|e| {
            let name = e.name;
            e.models.into_iter().map(move |m| (format!("{name}/{}", m.id), m.name))
        })
        .collect()
}

fn new_session(endpoint: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{SESSION}{nanos:x}-{:x}@{endpoint}", std::process::id())
}

/// A session on an Others endpoint cannot go to a different endpoint or
/// provider. Without an endpoint in an older ID, there is no match.
pub(crate) fn session_matches(session: &str, model: Option<&str>) -> bool {
    let target = model.and_then(endpoint::split_model).map(|(name, _)| name);
    match (session.strip_prefix(SESSION), target) {
        (None, None) => true,
        (Some(id), Some(target)) => id.split_once('@').is_some_and(|(_, name)| name == target),
        _ => false,
    }
}

/// A Chat message as the conversation keeps it.
fn message(v: &Value) -> Box<RawValue> {
    // a Value always writes as JSON
    RawValue::from_string(v.to_string()).unwrap_or_else(|_| Box::<RawValue>::default())
}

/// The tools the model is given, as Chat Completions takes them: a command
/// and a patch, then collab's in `mcp::TOOLS`'s order, but `wait` and, with
/// no `questions`, `ask`. A shot comparison returns paths, not images.
fn tools(questions: bool, job_status: bool, browser: bool) -> io::Result<Box<RawValue>> {
    let mut own: Vec<Value> = serde_json::from_str(&format!("[{}]", prompt::OWN_TOOLS)).map_err(io::Error::other)?;
    if job_status {
        own.push(serde_json::from_str(prompt::JOB_STATUS).map_err(io::Error::other)?);
    }
    let own = own.iter().map(|t| (&t["name"], &t["description"], &t["parameters"]));
    let mut collab = prompt::collab_tools(true, questions, job_status, job_status);
    if browser {
        collab.push(crate::runtime::mcp::browser_spec_of(crate::runtime::mcp::Query::Visual));
    }
    let list: Vec<Value> = own
        .chain(collab.iter().map(|t| (&t["name"], &t["description"], &t["inputSchema"])))
        .map(|(name, description, parameters)| json!({"type": "function", "function": {"name": name, "description": description, "parameters": parameters}}))
        .collect();
    serde_json::value::to_raw_value(&list).map_err(io::Error::other)
}

fn has_questions(specs: &RawValue) -> bool {
    serde_json::from_str::<Vec<Value>>(specs.get()).is_ok_and(|list| list.iter().any(|t| t["function"]["name"] == "ask"))
}

fn has_task_edits(specs: &RawValue) -> bool {
    serde_json::from_str::<Vec<Value>>(specs.get())
        .is_ok_and(|list| list.iter().any(|t| t["function"]["name"] == "post" && t["function"]["parameters"]["properties"]["retry"].is_object()))
}

/// The system message of `instructions`, as each request sends it.
fn system(instructions: &str) -> String {
    json!({"role": "system", "content": instructions}).to_string()
}

/// What the thread works with, made before it starts so a failure is the
/// start's error.
struct Own {
    name: String,
    dir: PathBuf,
    data: PathBuf,
    /// collab's home, where the endpoints are saved.
    home: PathBuf,
    session: String,
    /// The session's kept system message and tools, the same bytes for
    /// each request.
    system: String,
    instructions: String,
    specs: Box<RawValue>,
    model: Option<String>,
    mode: String,
    live: Arc<Live>,
    store: Session,
    /// The tokens its context holds: the endpoint's count after the last
    /// answer, else the estimate of what was sent.
    context: u64,
    /// A write to the store failed: the conversation is read again from
    /// the store before the next request.
    unkept: bool,
    collab: Collab,
    /// The waits before a new try.
    retries: [Duration; 3],
}

/// Starts member `l` on a thread of its own; its events come on `tx` as
/// `ix`'s. It goes on with its session's kept conversation, else begins a
/// new one.
pub fn start(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    let home = crate::platform::paths::collab_home()?;
    start_in(l, ix, tx, home)
}

fn start_in(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>, home: PathBuf) -> io::Result<Started> {
    let (name, _) = l.model.and_then(endpoint::split_model).ok_or_else(|| io::Error::other("Choose a saved endpoint model with /model."))?;
    let store = Session::new(stoolap::Database::open(&l.paths.dsn).map_err(io::Error::other)?).map_err(io::Error::other)?;
    let mut items = Vec::new();
    let session = match l.session.filter(|s| session_matches(s, l.model)) {
        Some(s) => {
            store.items_of(s, &mut items).map_err(io::Error::other)?;
            answer_open(&store, s, &mut items)?;
            s.to_owned()
        }
        None => new_session(name),
    };
    let user = crate::platform::paths::user_home();
    let skills = crate::harness::native::skills::discover(user.as_deref(), l.dir, &l.paths.root);
    let (instructions, specs) = prompt_kept(&store, &session, || {
        let brief = prompt::brief(l.name, runs_watched(&l.paths.data, l.name));
        let fresh = prompt::instructions_with_skills(BASE, &brief, l.place, l.dir, &l.paths.root, skills.prompt());
        let managed = items.is_empty() && l.hub.is_some();
        Ok((fresh, tools(managed, items.is_empty(), managed && crate::browser::available())?))
    })?;
    let questions = has_questions(&specs);
    let task_edits = has_task_edits(&specs);
    let quick_tasks = prompt::has_quick_tasks(&specs);
    let own = Own {
        name: l.name.to_owned(),
        dir: l.dir.to_path_buf(),
        data: l.paths.data.clone(),
        home,
        context: estimated(&system(&instructions), &specs, &items),
        system: system(&instructions),
        instructions,
        session,
        specs,
        model: l.model.map(str::to_owned),
        mode: l.mode.to_owned(),
        // started while its plan waits: plan until collab sets a mode
        live: Arc::new(Live {
            planning: AtomicBool::new(l.mode == "plan"),
            quick_tasks: AtomicBool::new(quick_tasks),
            moves: l.hub.map(|hub| hub.moves.clone()).unwrap_or_default(),
            forward: l.hub.map(|hub| hub.personal_mcp.clone()).unwrap_or_default(),
            ..Live::default()
        }),
        store,
        unkept: false,
        // it joins the group here: one already connected is the start's error
        collab: Collab(
            l.hub
                .map(|h| {
                    crate::runtime::server::Local::join(h.clone(), l.paths, l.name).map(|local| local.with_questions(questions).with_task_edits(task_edits))
                })
                .transpose()?,
        ),
        retries: RETRIES.map(Duration::from_secs),
    };
    let (cmds, rx) = mpsc::channel();
    let (answers, answered) = mpsc::channel();
    let (stop, hint) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let cut = Arc::new(AtomicU64::new(0));
    let job_store = Session::new(stoolap::Database::open(&l.paths.dsn).map_err(io::Error::other)?).map_err(io::Error::other)?;
    let _ = own.live.jobs.set(Jobs::new(ix, tx.clone(), job_store, &own.session, Jobs::dir(&l.paths.data, l.name)));
    let (tx, flag, cut_) = (tx.clone(), stop.clone(), cut.clone());
    let live = own.live.clone();
    let hub = l.hub.cloned();
    let thread = crate::platform::log::spawn(std::thread::Builder::new().name(format!("others-{}", l.name)), move || {
        // admitted until the thread drops its session
        let _work = match &hub {
            Some(hub) => match hub.admit() {
                Some(work) => Some(work),
                None => return,
            },
            None => None,
        };
        let _ = tx.send((ix, AgentEvent::Skills(skills.names())));
        // the use Spend reads as its session starts is its endpoint's
        if let Some((name, _)) = own.model.as_deref().and_then(endpoint::split_model) {
            let _ = tx.send((ix, AgentEvent::Provider(endpoint::provider(name))));
        }
        let _ = tx.send((ix, AgentEvent::Session(own.session.clone())));
        // the ends of jobs a restart stopped, or that it did not read
        if own.live.jobs.get().is_some_and(|jobs| jobs.load()) {
            let _ = tx.send((ix, AgentEvent::JobEnded));
        }
        run(own, items, &rx, &answered, &flag, &cut_, &mut |e| {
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

/// The instructions and tools `session` keeps; a session that keeps none
/// keeps `fresh`'s. A session sends the same bytes in each request, also
/// after collab changes its prompt, so the endpoint's cache holds.
fn prompt_kept(store: &Session, session: &str, fresh: impl FnOnce() -> io::Result<(String, Box<RawValue>)>) -> io::Result<(String, Box<RawValue>)> {
    if let Some((kept, Some(specs))) = store.prompt_of(session).map_err(io::Error::other)? {
        return Ok((kept, RawValue::from_string(specs).map_err(io::Error::other)?));
    }
    let (text, specs) = fresh()?;
    store.prompt_set(session, &text, Some(specs.get())).map_err(io::Error::other)?;
    Ok((text, specs))
}

/// The tokens a request holds, estimated from its JSON's size.
fn estimated(system: &str, specs: &RawValue, items: &[Box<RawValue>]) -> u64 {
    estimated_tokens(system.len() + specs.get().len() + items.iter().map(|i| i.get().len()).sum::<usize>(), true)
}

/// The request for `items` on model `id`: the kept system message and
/// tools, the items as they are kept, byte for byte, then `last`, if any.
/// It ends with `chat::USAGE`, which an endpoint may refuse.
fn body(id: &str, system: &str, specs: &RawValue, items: &[Box<RawValue>], last: Option<&RawValue>) -> Vec<u8> {
    let size = items.iter().map(|i| i.get().len() + 1).sum::<usize>() + system.len() + specs.get().len() + id.len() + 128;
    let mut b = Vec::with_capacity(size);
    b.extend_from_slice(br#"{"model":"#);
    // a model id is visible ASCII (endpoint::valid_model_id): only " and \ are escaped
    b.push(b'"');
    for c in id.bytes() {
        if matches!(c, b'"' | b'\\') {
            b.push(b'\\');
        }
        b.push(c);
    }
    b.extend_from_slice(br#"","messages":["#);
    b.extend_from_slice(system.as_bytes());
    for i in items.iter().map(|i| &**i).chain(last) {
        b.push(b',');
        b.extend_from_slice(i.get().as_bytes());
    }
    b.extend_from_slice(br#"],"tools":"#);
    b.extend_from_slice(specs.get().as_bytes());
    b.extend_from_slice(br#","stream":true"#);
    b.extend_from_slice(chat::USAGE.as_bytes());
    b
}

#[derive(Deserialize)]
struct Seen<'a> {
    #[serde(borrow, default)]
    role: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    tool_call_id: Option<Cow<'a, str>>,
    #[serde(default)]
    tool_calls: Vec<SeenCall>,
}

#[derive(Deserialize)]
struct SeenCall {
    #[serde(default)]
    id: String,
    #[serde(default)]
    function: SeenFunction,
}

#[derive(Default, Deserialize)]
struct SeenFunction {
    #[serde(default)]
    name: String,
    #[serde(default)]
    arguments: String,
}

/// Gives each call in `items` with no output one, kept too: a round is
/// kept before its calls run, so collab may have ended while one ran. A
/// call done has its kept result; else it may have run, unknown. An
/// endpoint refuses a list with a call and no output.
fn answer_open(store: &Session, session: &str, items: &mut Vec<Box<RawValue>>) -> io::Result<()> {
    let mut open: Vec<SeenCall> = Vec::new();
    for raw in items.iter() {
        let Ok(seen) = serde_json::from_str::<Seen>(raw.get()) else { continue };
        match seen.role.as_deref() {
            Some("assistant") => open.extend(seen.tool_calls),
            Some("tool") => open.retain(|c| Some(c.id.as_str()) != seen.tool_call_id.as_deref()),
            _ => {}
        }
    }
    let from = items.len();
    for call in open {
        let name = &call.function.name;
        let before = (name == "read").then(|| serde_json::from_str::<Value>(&call.function.arguments).ok()).flatten().and_then(|a| a["before"].as_i64());
        let text = match store.call_of(session, &call.id).map_err(io::Error::other)? {
            Some(store::Call::Done { text, .. }) => text,
            None if unkept(name, before) => format!("{name} not run: collab stopped first. Call it again."),
            _ => unknown(name),
        };
        items.push(message(&json!({"role": "tool", "tool_call_id": call.id, "content": text})));
    }
    store.items_add(session, &items[from..]).map_err(io::Error::other)
}

/// The thread: each command as it comes, on the conversation `items`,
/// until collab ends the member.
fn run(
    mut own: Own,
    mut items: Vec<Box<RawValue>>,
    rx: &Receiver<Cmd>,
    answers: &Receiver<Answered>,
    stop: &AtomicBool,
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
        let (seq, text, wake, read, model, for_jobs) = match cmd {
            Cmd::Send { seq, text, wake, read, model, jobs, .. } => (seq, Some(text), wake, read, model, jobs),
            Cmd::Compact { seq } => (seq, None, None, None, None, false),
            Cmd::Model(m) => {
                own.model = m;
                continue;
            }
            Cmd::Effort(_) | Cmd::Speed(_) => continue,
            Cmd::Mode(m) => {
                own.mode = m;
                continue;
            }
        };
        // a /stop of the turn before is spent; one that comes after this
        // sees `cut` here, or sets `stop` after it
        stop.store(false, Ordering::SeqCst);
        if seq <= cut.load(Ordering::SeqCst) {
            emit(AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: TurnRetry::Never });
            continue;
        }
        // a wake for jobs' ends with none left ends with no request
        let Some((text, waiting)) = jobs::with_ends(&own.live, text, for_jobs) else {
            emit(AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: TurnRetry::Never });
            continue;
        };
        let model = model.or_else(|| own.model.clone()).unwrap_or_default();
        let told = jobs::ids(&waiting);
        let done = catch_unwind(AssertUnwindSafe(|| turn(&mut own, (text.as_deref(), wake.as_ref(), read), &told, &model, &mut items, answers, stop, emit)));
        drop(told);
        jobs::settle(&own.live, waiting);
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

/// What a request's reader hears: a part of the answer, or why it is
/// sent again.
enum Heard<'a> {
    Event(chat::Event<'a>),
    Retry(String),
}

/// A turn as it runs: the member, its endpoint and model, and the window.
struct Turn<'a> {
    own: &'a mut Own,
    endpoint: Endpoint,
    /// The model's id on the endpoint.
    id: &'a str,
    window: u64,
    answers: &'a Receiver<Answered>,
    stop: &'a AtomicBool,
    /// The HTTP status the last try was refused with, if any.
    status: std::cell::Cell<Option<u16>>,
}

/// Runs a turn on `text`, or a /compact with none.
#[allow(clippy::too_many_arguments)]
fn turn(
    own: &mut Own,
    (text, wake, read): (Option<&str>, Option<&crate::runtime::hub::QuestionWake>, Option<crate::runtime::hub::ReadMark>),
    told: &[&str],
    model: &str,
    items: &mut Vec<Box<RawValue>>,
    answers: &Receiver<Answered>,
    stop: &AtomicBool,
    emit: &mut dyn FnMut(AgentEvent),
) {
    let fail =
        |error: String, emit: &mut dyn FnMut(AgentEvent)| emit(AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry: TurnRetry::Never });
    if own.unkept
        && let Err(e) = reread(own, items)
    {
        return fail(format!("collab cannot keep the conversation: {e}"), emit);
    }
    let Some((name, id)) = endpoint::split_model(model) else {
        return fail(format!("no model: pick {}<endpoint>/<model>", endpoint::PREFIX), emit);
    };
    // the turn's use is its starting endpoint's, also after a /model in it
    emit(AgentEvent::Provider(endpoint::provider(name)));
    let endpoint = match Endpoint::read(&own.home, name) {
        Ok(Some(e)) => e,
        Ok(None) => return fail(endpoint::not_saved(name), emit),
        Err(e) => return fail(e, emit),
    };
    let (window, _) = endpoint.window(id);
    emit(AgentEvent::Window(window));
    let mut t = Turn { own, endpoint, id, window, answers, stop, status: Default::default() };
    let synced = match text {
        Some(text) => t.send(text, wake, read, told, items, emit),
        None => {
            let error = t.compact(items, false, None, emit).err().unwrap_or_default();
            t.ended(error, emit);
            true
        }
    };
    // memory goes back to what the store keeps; one that fails is read
    // again at the next turn's start
    own.unkept |= !synced;
    if own.unkept {
        let _ = reread(own, items);
    }
}

/// Puts in `items` the conversation the store keeps, after a failed write
/// left them ahead of it; each open call gets the output a resume gives it.
fn reread(own: &mut Own, items: &mut Vec<Box<RawValue>>) -> io::Result<()> {
    let mut kept = Vec::new();
    own.store.items_of(&own.session, &mut kept).map_err(io::Error::other)?;
    answer_open(&own.store, &own.session, &mut kept)?;
    *items = kept;
    own.unkept = false;
    Ok(())
}

/// Waits `wait`; false if /stop came first.
fn pause(wait: Duration, stop: &AtomicBool) -> bool {
    let end = Instant::now() + wait;
    while !stop.load(Ordering::Relaxed) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
    false
}

impl Turn<'_> {
    /// The model as the user picked it.
    fn model(&self) -> String {
        endpoint::member_model(&self.endpoint.name, self.id)
    }

    /// Saves whether the model takes tools, once: the turn's copy of the
    /// endpoint keeps what it saved.
    fn tools_saved(&mut self, takes: bool) {
        let Some(m) = self.endpoint.models.iter_mut().find(|m| m.id == self.id) else { return };
        if m.tools != Some(takes) && endpoint::set_tools(&self.own.home, &self.endpoint.name, self.id, Some(takes)).is_ok() {
            m.tools = Some(takes);
        }
    }

    /// The context's size at which it is compacted before the next request.
    fn compact_at(&self) -> u64 {
        self.window * 8 / 10
    }

    /// Sends `body` and reads its answer; `on` hears it as it comes, and
    /// why before each new try. A failure another try may not have is
    /// tried again after each of `retries`, unless /stop comes first.
    fn ask(&self, body: &[u8], on: &mut dyn FnMut(Heard)) -> Result<Answer, Failure> {
        let (store, session) = (&self.own.store, self.own.session.as_str());
        let taken = |id: &str| store.call_of(session, id).ok().flatten().is_some();
        let mut waits = self.own.retries.iter();
        loop {
            self.status.set(None);
            let heard = |e: chat::Event<'_>| match e {
                chat::Event::Status(status) => self.status.set(Some(status)),
                e => on(Heard::Event(e)),
            };
            match chat::stream(&self.endpoint, body, true, &taken, self.stop, IDLE, heard) {
                Err(Failure::Again(why)) => {
                    let Some(&wait) = waits.next() else { return Err(Failure::Other(why)) };
                    on(Heard::Retry(format!("{why} Collab tries again in {} s.", wait.as_secs())));
                    if !pause(wait, self.stop) {
                        return Err(Failure::Stopped);
                    }
                }
                got => return got,
            }
        }
    }

    /// Runs the turn for `text` on `items`, which it adds to; tells `emit`
    /// what happens, the turn's end last. False: a write to the store
    /// failed, and `items` holds items the store does not.
    fn send(
        &mut self,
        text: &str,
        wake: Option<&crate::runtime::hub::QuestionWake>,
        read: Option<crate::runtime::hub::ReadMark>,
        told: &[&str],
        items: &mut Vec<Box<RawValue>>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> bool {
        // a new conversation begins with the decisions the user keeps: a
        // message of their own, kept before it is sent
        if items.is_empty() {
            let standing = crate::runtime::server::standing_decisions(&self.own.store);
            if !standing.is_empty() {
                let it = message(&json!({"role": "user", "content": standing}));
                if let Err(e) = self.own.store.items_add(&self.own.session, std::slice::from_ref(&it)) {
                    return self.end(format!("collab cannot keep the conversation: {e}"), &[], emit);
                }
                items.push(it);
            }
        }
        let user = message(&json!({"role": "user", "content": text}));
        // the read is kept with the user's message, in one transaction;
        // /stop while it waits keeps neither
        let stop = || self.stop.load(Ordering::Relaxed);
        let kept = match (wake, read) {
            (Some(wake), read) => wake.keep_native(&self.own.session, &user, told, read, stop),
            (None, Some(read)) => read.keep_native(&self.own.session, &user, told, stop),
            (None, None) => self.own.store.items_add_told(&self.own.session, std::slice::from_ref(&user), told).map(|()| true),
        };
        match kept {
            Ok(true) => {}
            Ok(false) => return self.end(String::new(), &[], emit),
            Err(e) => return self.end(format!("collab cannot keep the conversation: {e}"), &[], emit),
        }
        // a full conversation is summed up before the message, which stays after the summary
        let full = self.own.context >= self.compact_at();
        if full && let Err(error) = self.compact(items, true, Some(&user), emit) {
            items.push(user);
            return self.end(error, &[], emit);
        }
        if !full {
            items.push(user);
        }
        // items[kept..] are not in the store yet
        let mut kept = items.len();
        // a refusal for the window compacts once, and the request goes again
        let mut resent = false;
        // until the first answer, the user's message is items' last
        let mut answered = false;
        loop {
            let planning = self.own.live.mode(&self.own.mode) == "plan";
            let body = body(self.id, &self.own.system, &self.own.specs, items, None);
            let mut thought = String::new();
            let got = self.ask(&body, &mut |h| match h {
                Heard::Retry(why) => {
                    thought.clear();
                    emit(AgentEvent::RequestRetry(why));
                }
                Heard::Event(chat::Event::Text(d)) if !planning => emit(AgentEvent::Delta(d.to_owned())),
                Heard::Event(chat::Event::Thinking(d)) => {
                    thought.push_str(d);
                    emit(AgentEvent::Preview(Preview::ThoughtDelta(d.to_owned())));
                }
                Heard::Event(chat::Event::Call { id, name, call, first }) => {
                    let tool = crate::harness::native::run::shown_name(name, call);
                    emit(call.preview(id, tool, first));
                }
                Heard::Event(_) => emit(AgentEvent::RequestState(RequestState::Progress)),
            });
            let answer = match got {
                Ok(answer) => answer,
                Err(Failure::Stopped) => return self.end(String::new(), &items[kept..], emit),
                Err(Failure::Full) if !resent => {
                    resent = true;
                    emit(AgentEvent::Preview(Preview::Reset));
                    // the user's message no answer follows yet stays whole after the summary
                    let next = if answered { None } else { items.pop() };
                    if let Err(error) = self.compact(items, true, next.as_deref(), emit) {
                        items.extend(next);
                        return self.end(error, &[], emit);
                    }
                    kept = items.len();
                    continue;
                }
                Err(Failure::Full) => {
                    let error = format!("{}: the conversation does not fit in the model's window, also after a compaction.", self.model());
                    return self.end(error, &items[kept..], emit);
                }
                Err(Failure::Tools(said)) => {
                    self.tools_saved(false);
                    let mut error = format!("{}: this model does not support tool calls, so it cannot work as a member", self.model());
                    error.push_str(&if said.is_empty() { ".".to_owned() } else { format!(": {said}") });
                    return self.end(error, &items[kept..], emit);
                }
                Err(Failure::Again(error) | Failure::Other(error)) => return self.end(error, &items[kept..], emit),
            };
            if !thought.is_empty() {
                emit(AgentEvent::Thinking(thought));
            }
            let shown = if planning { unplanned(&answer.text) } else { answer.text.clone() };
            if !shown.trim().is_empty() {
                emit(AgentEvent::Text(shown));
            }
            self.own.context = match answer.usage {
                Some(u) => u.input + u.output,
                None => estimated_tokens(body.len() + answer.message.get().len(), true),
            };
            drop(body);
            emit(AgentEvent::Context(self.own.context, None));
            if let Some(u) = &answer.usage {
                emit(AgentEvent::Used([1, u.input, u.cached, u.output]));
            }
            // a real call proves the tools, whatever a probe saved before
            if !answer.calls.is_empty() {
                self.tools_saved(true);
            }
            items.push(answer.message);
            answered = true;
            // the round is kept before its calls run: collab may end while
            // one runs, and a resume answers it from calls
            if let Err(e) = self.own.store.items_add(&self.own.session, &items[kept..]) {
                self.end(format!("collab cannot keep the conversation: {e}"), &[], emit);
                return false;
            }
            kept = items.len();
            let called = !answer.calls.is_empty();
            // every call the model made gets its output, run or not
            for c in answer.calls {
                let p = Pending { id: c.id, name: c.name, args: c.args };
                let out = if self.stop.load(Ordering::Relaxed) {
                    error(format!("{} not run: the turn stopped before the call.", p.name))
                } else if self.own.live.steered() {
                    // the person's message goes first: a call after it may
                    // rest on what it says
                    error(crate::harness::native::run::steered_out(&p.name))
                } else {
                    let mode = self.own.live.mode(&self.own.mode);
                    self.run(&p, &mode, emit)
                };
                items.push(message(&json!({"role": "tool", "tool_call_id": p.id, "content": out.text})));
            }
            // the plan, as plan mode gives it: an Ask nothing waits for
            if !called
                && self.own.live.mode(&self.own.mode) == "plan"
                && let Some(plan) = proposed(&answer.text)
            {
                emit(AgentEvent::Ask {
                    request_id: format!("{PLAN_ASK}{}", items.len()),
                    tool: "ExitPlanMode".into(),
                    input: json!({ "plan": plan }),
                    suggestions: Value::Null,
                    why: String::new(),
                });
            }
            // a move a Steer message asked for failed: the turn ends, and
            // the message goes as any other
            if !called || self.stop.load(Ordering::Relaxed) || self.own.live.steer_broke() {
                return self.end(String::new(), &items[kept..], emit);
            }
            // the ends of background jobs since, before the next request,
            // and then the person's Steer messages
            let ended = jobs::waiting(&self.own.live);
            if !ended.is_empty() {
                items.push(message(&json!({"role": "user", "content": jobs::message(&ended)})));
            }
            let steered = self.own.live.steer_take();
            if !steered.is_empty() {
                items.push(message(&json!({"role": "user", "content": crate::harness::native::run::steer_text(&steered)})));
            }
            // the calls ran: their kept results answer them on a read again
            let added = self.own.store.items_add_told(&self.own.session, &items[kept..], &jobs::ids(&ended));
            jobs::settle(&self.own.live, ended);
            match &added {
                Ok(()) => steered.iter().for_each(|(post, _)| emit(AgentEvent::SteerTaken(*post))),
                Err(_) => self.own.live.steer_put_back(steered),
            }
            if let Err(e) = added {
                self.end(format!("collab cannot keep the conversation: {e}"), &[], emit);
                return false;
            }
            if self.own.context >= self.compact_at()
                && let Err(error) = self.compact(items, true, None, emit)
            {
                return self.end(error, &[], emit);
            }
            kept = items.len();
        }
    }

    /// Runs call `p` in `mode` as `native::run` does: no MCP tool, no image.
    fn run(&mut self, p: &Pending, mode: &str, emit: &mut dyn FnMut(AgentEvent)) -> crate::harness::native::Output {
        let own = &mut *self.own;
        let mut runner = Runner {
            name: &own.name,
            provider: "others",
            session: &own.session,
            dir: &own.dir,
            data: &own.data,
            store: &own.store,
            tools: &mut own.collab,
            no_images: Some(NO_IMAGES),
            browser_sites: false,
            mcp: None,
            mcp_spec: &|_: &str| None,
            answers: self.answers,
            stop: self.stop,
            live: &own.live,
            jobs: own.live.jobs.get().filter(|_| crate::harness::native::run::offers_jobs(own.specs.get())),
        };
        runner.run(p, mode, emit).0
    }

    /// Ends the turn with `error` (none: it went well or was stopped), the
    /// items it has not kept yet written first; false if they are not.
    fn end(&self, mut error: String, new: &[Box<RawValue>], emit: &mut dyn FnMut(AgentEvent)) -> bool {
        let kept = self.own.store.items_add(&self.own.session, new);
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
    /// failure first says the status its last try was refused with.
    fn ended(&self, error: String, emit: &mut dyn FnMut(AgentEvent)) {
        if let Some(status) = self.status.get().filter(|_| !error.is_empty()) {
            emit(AgentEvent::FailStatus(status));
        }
        emit(AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: None, window: self.window, error, retry: TurnRetry::Never });
    }

    /// Puts a summary in place of `items`, then `next`, the user's message
    /// the store has after them, if any: kept all or none, said to collab
    /// as it begins and ends. Err says why it failed, empty when /stop
    /// stopped it; `items` then stay as they were.
    fn compact(&mut self, items: &mut Vec<Box<RawValue>>, auto: bool, next: Option<&RawValue>, emit: &mut dyn FnMut(AgentEvent)) -> Result<(), String> {
        emit(AgentEvent::Compacting(true));
        let before = self.own.context;
        let done = self.summarize(items, next, emit);
        emit(AgentEvent::Compacting(false));
        let (summary, added) = done?;
        emit(AgentEvent::Compacted { auto, before, after: 0, summary: Some(summary) });
        if !added.is_empty() {
            emit(AgentEvent::CompactedTools(added));
        }
        Ok(())
    }

    /// One request for the conversation's summary, with the same tries and
    /// error text as a turn's; the summary and the user's latest messages
    /// then replace the conversation.
    fn summarize(
        &mut self,
        items: &mut Vec<Box<RawValue>>,
        next: Option<&RawValue>,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Result<(String, Vec<String>), String> {
        let ask = message(&json!({"role": "user", "content": SUMMARIZE}));
        let body = body(self.id, &self.own.system, &self.own.specs, items, Some(&ask));
        let got = self.ask(&body, &mut |h| match h {
            Heard::Retry(why) => emit(AgentEvent::RequestRetry(why)),
            Heard::Event(_) => emit(AgentEvent::RequestState(RequestState::Progress)),
        });
        let answer = match got {
            Ok(answer) => answer,
            Err(Failure::Stopped) => return Err(String::new()),
            Err(Failure::Full) => {
                return Err(format!("{}: the conversation does not fit in the model's window, so the model cannot summarize it.", self.model()));
            }
            Err(Failure::Tools(said)) => return Err(format!("{}: the endpoint refused the summary request: {said}", self.model())),
            Err(Failure::Again(error) | Failure::Other(error)) => return Err(error),
        };
        // a summary's use is the turn's too, kept or not
        if let Some(u) = &answer.usage {
            emit(AgentEvent::Used([1, u.input, u.cached, u.output]));
        }
        if self.stop.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        let summary = answer.text.trim();
        if summary.is_empty() || !answer.calls.is_empty() {
            return Err(format!("{}: the model wrote no summary. The conversation is unchanged.", self.model()));
        }
        let kept_summary = message(&json!({"role": "user", "content": format!("{SUMMARY}\n{summary}")}));
        let mut new = retained(&self.own.store, items, kept_summary);
        new.extend(next.map(RawValue::to_owned));
        let questions = self.own.collab.0.is_some();
        let specs = tools(questions, true, self.own.collab.0.is_some() && crate::browser::available()).map_err(|e| e.to_string())?;
        let changed = specs.get() != self.own.specs.get();
        let renewed = crate::runtime::mcp::renew_quick_rule(&self.own.instructions);
        let prefix = (changed || renewed.is_some()).then_some((renewed.as_deref().unwrap_or(&self.own.instructions), specs.get()));
        if !self
            .own
            .store
            .items_set_on(&self.own.session, &new, prefix, None, None, Some(self.stop))
            .map_err(|e| format!("collab cannot keep the conversation summary: {e}"))?
        {
            return Err(String::new());
        }
        if let Some(renewed) = renewed {
            self.own.system = system(&renewed);
            self.own.instructions = renewed;
        }
        let added = if changed {
            let added = prompt::added_tools(&self.own.specs, &specs);
            self.own.collab.keep_capabilities(questions, true);
            self.own.live.quick_tasks.store(prompt::has_quick_tasks(&specs), Ordering::Release);
            self.own.specs = specs;
            added
        } else {
            Vec::new()
        };
        self.own.context = estimated(&self.own.system, &self.own.specs, &new);
        *items = new;
        Ok((answer.text, added))
    }
}

/// The text of `raw` when it is a message of the user with a text.
fn user_text(raw: &RawValue) -> Option<Cow<'_, str>> {
    #[derive(Deserialize)]
    struct User<'a> {
        #[serde(borrow)]
        role: Cow<'a, str>,
        #[serde(borrow)]
        content: Cow<'a, str>,
    }
    serde_json::from_str::<User>(raw.get()).ok().filter(|u| u.role == "user").map(|u| u.content)
}

/// A compaction's list: the user's latest messages that fit in RETAINED,
/// in their order, then the current standing decisions and `summary`. A
/// message too long for what is left is left out, and older ones may still
/// fit. The new summary replaces an earlier summary.
fn retained(store: &Session, items: &[Box<RawValue>], summary: Box<RawValue>) -> Vec<Box<RawValue>> {
    let mut left = RETAINED;
    let mut kept: Vec<&RawValue> = Vec::new();
    for raw in items.iter().rev() {
        let size = raw.get().len();
        let Some(text) = user_text(raw) else { continue };
        if size <= left && !text.starts_with(SUMMARY) && !text.starts_with(crate::runtime::server::STANDING) {
            left -= size;
            kept.push(raw);
        }
    }
    let mut new: Vec<Box<RawValue>> = kept.into_iter().rev().map(|r| r.to_owned()).collect();
    // the first message that carried the decisions may be gone
    let standing = crate::runtime::server::standing_decisions(store);
    if !standing.is_empty() {
        new.push(message(&json!({"role": "user", "content": standing})));
    }
    new.push(summary);
    new
}

#[cfg(all(test, unix))]
mod tests;
