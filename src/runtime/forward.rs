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

//! The person's MCP tools that collab's own server lists to a member of
//! another program (Claude Code): its conversation's offer, fixed as it
//! begins; a card for each call, pinned before it; the call sent by
//! collab's MCP client once, as the card showed it. The server's address
//! and token never reach the member's program.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use serde_json::value::RawValue;

use crate::mcp::{self, COLLAB, Tool};
use crate::mcp_tools::{self, Approval, Pinned};
use crate::runtime::grant::Grants;
use crate::runtime::hub::Hub;
use crate::runtime::member::AgentEvent;
use crate::store::{ACP_CALL, Call, Offered, Session, acp_scope, mcp_calls};

/// A call as its card showed it: its full name, its arguments, and where
/// it goes.
#[derive(Debug)]
pub(crate) struct Asked {
    full: String,
    args: Value,
    pinned: Pinned,
    saved: AtomicBool,
}

/// An ask, pinned, or why its call cannot be pinned; an allowance.
type Ask = Result<Arc<Asked>, String>;

type Allows = Grants<Ask, Arc<Asked>>;
type Offers = Vec<(String, Arc<Listed>)>;
type Listing = Vec<(String, Arc<AtomicBool>)>;

/// A member's offer as its server listed it: the tools by full name, and
/// how the screens name each whose server is known, by full name.
struct Listed {
    tools: Vec<Tool>,
    titles: Vec<(String, String)>,
}

/// One project's offers, temporary approvals, and local server processes.
pub(crate) struct State {
    grants: Mutex<Allows>,
    offers: Mutex<Offers>,
    listing: Mutex<Listing>,
    pub(crate) pool: mcp::procs::Pool,
    pub(crate) browser: crate::browser::Pool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            grants: Mutex::new(Grants::new()),
            offers: Mutex::default(),
            listing: Mutex::default(),
            pool: mcp::procs::Pool::default(),
            browser: crate::browser::Pool::default(),
        }
    }
}

impl State {
    fn grants(&self) -> MutexGuard<'_, Allows> {
        self.grants.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn offers(&self) -> MutexGuard<'_, Offers> {
        self.offers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn listing(&self) -> MutexGuard<'_, Listing> {
        self.listing.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) enum DiscoveryNotice {
    Withdrawal(String),
    Change(mcp::ToolChange),
}

/// The tools member `name`'s server lists, each as `tools/list` gives
/// it: named `<server>__<tool>`. A new conversation's are asked of the
/// servers in `dir` once and kept; a conversation that goes on gets
/// those kept; one from before collab kept offers gets none. With no
/// `dir` nothing is asked. The member's revoke, `closing` set or
/// `stop_all` end the servers' answers.
pub(crate) fn list(
    state: &State,
    store: &Session,
    dir: Option<&Path>,
    project: u64,
    name: &str,
    closing: &AtomicBool,
    mut notice: impl FnMut(DiscoveryNotice),
) -> Vec<Value> {
    // a new offer's titles come with it; a kept one's are read below
    let mut titles = None;
    let tools: Vec<Tool> = match store.mcp_offered(name) {
        Ok(Offered::Kept { tools, .. }) => serde_json::from_str(&tools).unwrap_or_else(|e| {
            crate::log!("collab: @{name}'s kept MCP tools do not read: {e}");
            Vec::new()
        }),
        Ok(Offered::Due) => match dir {
            Some(dir) => {
                let stop = Arc::new(AtomicBool::new(false));
                state.listing().push((name.to_owned(), stop.clone()));
                // after the push: a close from here on sets it in stop_all
                if closing.load(Ordering::SeqCst) {
                    stop.store(true, Ordering::SeqCst);
                }
                let offer = mcp_tools::offer(&state.pool, dir, project, COLLAB, &stop);
                state.listing().retain(|(_, s)| !Arc::ptr_eq(s, &stop));
                for note in offer.notices {
                    notice(DiscoveryNotice::Withdrawal(note));
                }
                let has_changes = !offer.changes.is_empty();
                for change in offer.changes {
                    notice(DiscoveryNotice::Change(change));
                }
                // a stopped list offers none and is not kept: what the
                // servers answered before the stop is not all they have
                let stopped = stop.load(Ordering::SeqCst);
                let tools: Vec<Tool> = match stopped {
                    true => Vec::new(),
                    false => {
                        titles = Some(offer.tools.iter().filter_map(|(full, tool)| new_title(full, &tool.name)).collect());
                        offer.tools.into_iter().map(|(full, tool)| Tool { name: full, ..tool }).collect()
                    }
                };
                // Keep an intentional empty offer too, even if tools/list
                // comes again before the provider has given us a session ID.
                if !stopped && (!tools.is_empty() || !offer.notes.is_empty() || has_changes || offer.excluded) {
                    // a Vec of Tool always writes as JSON
                    let json = serde_json::to_string(&tools).unwrap_or_else(|_| "[]".into());
                    if let Err(e) = store.mcp_offer_set(name, &json, &offer.notes.join("\n")) {
                        crate::log!("collab: keeping @{name}'s MCP tools: {e}");
                    }
                }
                tools
            }
            None => Vec::new(),
        },
        Ok(Offered::None) => Vec::new(),
        Err(e) => {
            crate::log!("collab: reading @{name}'s MCP tools: {e}");
            Vec::new()
        }
    };
    let listed = wire_specs(&tools);
    let titles = match (titles, dir) {
        (Some(titles), _) => titles,
        (None, Some(dir)) if !tools.is_empty() => kept_titles(dir, &tools),
        _ => Vec::new(),
    };
    let mut o = state.offers();
    o.retain(|(n, _)| n != name);
    o.push((name.to_owned(), Arc::new(Listed { tools, titles })));
    listed
}

/// A side question shares the prompt prefix but cannot discover, keep or
/// call tools. Read the descriptions already offered to the main session.
pub(crate) fn kept_specs(store: &Session, name: &str) -> Vec<Value> {
    match store.mcp_offered(name) {
        Ok(Offered::Kept { tools, .. }) => {
            let tools: Vec<Tool> = serde_json::from_str(&tools).unwrap_or_default();
            wire_specs(&tools)
        }
        _ => Vec::new(),
    }
}

fn wire_specs(tools: &[Tool]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| serde_json::json!({"name": t.name.strip_prefix(COLLAB).unwrap_or(&t.name), "description": t.description, "inputSchema": t.input_schema}))
        .collect()
}

/// How the screens name tool `tool` of a new offer, by its full name
/// `full`: `offer` made it of the server's name and `tool`, and offers no
/// full name two servers have, so the server is what lies between.
fn new_title(full: &str, tool: &str) -> Option<(String, String)> {
    let server = full.strip_prefix(COLLAB)?.strip_suffix(tool)?.strip_suffix("__")?;
    Some((full.to_owned(), mcp_tools::title(server, tool)))
}

/// How the screens name each of a kept offer's `tools` whose server in
/// `dir` is known, as its card would: read once as the conversation
/// goes on, not at each line.
fn kept_titles(dir: &Path, tools: &[Tool]) -> Vec<(String, String)> {
    let Ok(servers) = crate::mcp_config::list(dir) else { return Vec::new() };
    let title = |t: &Tool| {
        let (server, _, tool) = mcp_tools::server_of(&servers, COLLAB, &t.name, &t.description, &t.input_schema).ok()?;
        Some((t.name.clone(), mcp_tools::title(server, &tool.name)))
    };
    tools.iter().filter_map(title).collect()
}

/// The member's program asks collab about call `call` of `full` with
/// `args`, as permission request `request_id`: pinned for the card, its
/// server, the line of where the call goes and the tool name; or why it
/// cannot be (the card then refuses it, `refusal`).
pub(crate) fn asked(
    state: &State,
    name: &str,
    dir: Option<&Path>,
    request_id: &str,
    call: &str,
    full: &str,
    args: &Value,
) -> Result<(String, String, String), String> {
    let pinned = pin(state, name, dir, full, args);
    let ask = pinned.map(|pinned| Arc::new(Asked { full: full.to_owned(), args: args.clone(), pinned, saved: AtomicBool::new(false) }));
    let target = ask.as_ref().map_err(Clone::clone).map(|a| {
        let (server, target, tool) = a.pinned.target();
        (server.to_owned(), target.to_owned(), tool.to_owned())
    });
    state.grants().ask(name, request_id, call, ask);
    target
}

/// Antigravity member `name`'s call `tool` with `input` as its line shows
/// it, when it calls a person's MCP tool through collab's server: the
/// server and the tool as its card names them, from the conversation's
/// offer, and the arguments. Any other call comes back as it is.
pub(crate) fn acp_line(state: &State, name: &str, tool: String, mut input: Value) -> (String, Value) {
    if tool != "call_mcp_tool" || input["ServerName"] != "collab" {
        return (tool, input);
    }
    let title = input["ToolName"].as_str().and_then(|called| {
        let o = state.offers();
        let listed = &o.iter().find(|(n, _)| n == name)?.1;
        listed.titles.iter().find(|(full, _)| full.strip_prefix(COLLAB) == Some(called)).map(|(_, title)| title.clone())
    });
    match title {
        Some(title) => (title, input["Arguments"].take()),
        None => (tool, input),
    }
}

fn pin(state: &State, name: &str, dir: Option<&Path>, full: &str, args: &Value) -> Result<Pinned, String> {
    let dir = dir.ok_or("this member has no MCP server settings")?;
    let offer = state.offers().iter().find(|(n, _)| n == name).map(|(_, o)| o.clone());
    let tool = offer.as_ref().and_then(|o| o.tools.iter().find(|t| t.name == full)).ok_or("this conversation does not offer it")?;
    mcp_tools::pin(dir, name, COLLAB, full, &tool.description, &tool.input_schema, args)
}

/// Why member `name`'s request `request_id` is refused without a card:
/// its call could not be pinned.
#[cfg(test)]
pub(crate) fn refusal(state: &State, name: &str, request_id: &str) -> Option<String> {
    match state.grants().asked(name, request_id)? {
        Err(why) => Some(format!("{why}.")),
        Ok(_) => None,
    }
}

/// Member `name`'s answer to request `request_id`: allowed with `input`,
/// the call may run once if `input` is the one pinned. The call's id when
/// it may.
pub(crate) fn answer_with_pin(state: &State, name: &str, request_id: &str, input: Option<&Value>) -> Option<(String, Arc<Asked>)> {
    let mut pinned = None;
    let id = state.grants().answer(name, request_id, |ask| {
        let ask = ask.ok().filter(|a| input.is_some_and(|i| *i == a.args))?;
        pinned = Some(ask.clone());
        Some(ask)
    })?;
    pinned.map(|pinned| (id, pinned))
}

#[cfg(test)]
pub(crate) fn answered(state: &State, name: &str, request_id: &str, input: Option<&Value>) -> Option<String> {
    answer_with_pin(state, name, request_id, input).map(|(id, _)| id)
}

/// Mark this pending Claude request for one send under its saved approval.
/// The worker checks the approval again before it sends the call.
pub(crate) fn use_saved(state: &State, name: &str, request_id: &str, input: &Value) -> bool {
    let grants = state.grants();
    let Some(Ok(ask)) = grants.asked(name, request_id) else { return false };
    if ask.args != *input || !ask.pinned.always_allowed() {
        return false;
    }
    ask.saved.store(true, Ordering::SeqCst);
    true
}

impl Asked {
    pub(crate) fn answer_notice(&self, dir: &Path, always: bool) -> Option<String> {
        if self.saved.load(Ordering::SeqCst) {
            Some(self.pinned.allowed_notice(&self.args))
        } else if always && self.pinned.save_approval(dir).is_err() {
            Some(mcp_tools::APPROVAL_SAVE_FAILED.into())
        } else {
            None
        }
    }
}

/// Member `name`'s allowance for `call` ends unused.
pub(crate) fn withdraw(state: &State, name: &str, call: &str) {
    state.grants().withdraw(name, call);
}

/// Member `name`'s program withdrew request `request_id`.
pub(crate) fn unask(state: &State, name: &str, request_id: &str) {
    state.grants().unask(name, request_id);
}

/// Member `name`'s allowances end; a call running and a list being asked
/// of the servers stop.
pub(crate) fn revoke(state: &State, name: &str) {
    state.grants().revoke(name);
    for (_, stop) in state.listing().iter().filter(|(n, _)| n == name) {
        stop.store(true, Ordering::SeqCst);
    }
}

/// collab closes: every call running and every list being asked stop.
pub(crate) fn stop_all(state: &State) {
    state.grants().stop_all();
    for (_, stop) in state.listing().iter() {
        stop.store(true, Ordering::SeqCst);
    }
    state.pool.close();
    state.browser.close();
}

pub(crate) fn end_member(state: &State, name: &str) {
    revoke(state, name);
    state.offers().retain(|(n, _)| n != name);
    state.pool.end_member(name);
    state.browser.end_member(name);
}

/// The output of call `full` that was running when collab stopped.
pub(crate) fn unknown(full: &str) -> String {
    format!(
        "{full} not run again: collab stopped while it ran, and its result is unknown. \
         The MCP server may have received the call. Check its effect before you call it again."
    )
}

/// Member `name`'s call `call` of `full` with `args`, as the member's
/// program sends it to collab's server: sent once if the person allowed
/// that call with those arguments. The same call again, also after a
/// restart, gets the result it got, or the word that its result is not
/// known. Its output, and whether it is an error. `stop` ends it: the
/// caller's cancel sets it, and so do the member's revoke, `closing` and
/// `stop_all`.
#[allow(clippy::too_many_arguments)]
fn call(
    state: &State,
    store: &Session,
    dir: Option<&Path>,
    name: &str,
    call: &str,
    full: &str,
    args: &Value,
    stop: Arc<AtomicBool>,
    closing: &AtomicBool,
    notice: impl FnMut(String),
) -> (String, bool) {
    let Some(given) = state.grants().begin(name, call, stop.clone()) else {
        return (format!("{full} not run: this call is running already."), true);
    };
    // after begin: a close from here on sets it in stop_all
    if closing.load(Ordering::SeqCst) {
        stop.store(true, Ordering::SeqCst);
    }
    let out = run(state, store, dir, name, call, full, args, given, &stop, notice);
    state.grants().end(name, call);
    out
}

#[allow(clippy::too_many_arguments)]
fn run(
    state: &State,
    store: &Session,
    dir: Option<&Path>,
    name: &str,
    call: &str,
    full: &str,
    args: &Value,
    given: Option<Arc<Asked>>,
    stop: &AtomicBool,
    mut notice: impl FnMut(String),
) -> (String, bool) {
    let session = mcp_calls(name);
    match store.call_of(&session, call) {
        Ok(Some(Call::Done { text, is_error })) => return (text, is_error),
        Ok(Some(Call::Started(_))) => return (unknown(full), true),
        Ok(None) => {}
        Err(e) => return (format!("{full} not run: collab cannot read its calls: {e}"), true),
    }
    let (Some(dir), Some(given)) = (dir, given) else {
        return (format!("{full} not run: the person did not allow this call."), true);
    };
    if given.full != full || given.args != *args {
        return (format!("{full} not run: the person allowed another call."), true);
    }
    let record = mcp_tools::Record { pool: &state.pool, store, session: &session, id: call, full, scope: full };
    let saved = given.saved.load(Ordering::SeqCst);
    let mut ran = record.run(dir, &given.pinned, stop, Instant::now() + crate::mcp::TOTAL, saved, || Ok(()), || {});
    if let Some(note) = ran.notice.take() {
        notice(note);
    }
    if let Err(e) = record.finish(&ran, true) {
        return (format!("{}\n[collab cannot keep the result: {e}]", ran.text), true);
    }
    (ran.text, ran.is_error)
}

/// The calls of member `name` that were running when collab stopped, each
/// (call, full name), read as it starts: kept as started until `told`.
pub(crate) fn cut(state: &State, store: &Session, name: &str) -> stoolap::Result<Vec<(String, String)>> {
    let mut calls = store.calls_started_in(&mcp_calls(name))?;
    calls.retain(|(id, _)| !AcpKey::is_acp(id) && !state.grants().is_running(name, id));
    Ok(calls)
}

/// Member `name` was sent the word about its `cut` calls: each is kept as
/// done with `unknown`'s output, and told no more. Until then a restart
/// tells it again; a word twice is better than none.
pub(crate) fn told(store: &Session, name: &str, cut: &[(String, String)]) -> stoolap::Result<()> {
    let session = mcp_calls(name);
    for (call, full) in cut {
        store.mcp_unknown(&session, call, full, &unknown(full), true)?;
    }
    Ok(())
}

/// Notices on the actual ACP prompt, not on the UI's queue of wakes.
pub(crate) struct AcpNotices {
    state: Arc<State>,
    store: Session,
    name: String,
    session: String,
    recovered: bool,
}

impl AcpNotices {
    pub(crate) fn new(state: Arc<State>, store: Session, name: &str) -> Self {
        Self { state, store, name: name.into(), session: mcp_calls(name), recovered: false }
    }

    pub(crate) fn pending(&mut self) -> stoolap::Result<Vec<(String, String)>> {
        let running = |id: &str| self.state.grants().is_running(&self.name, id);
        if !self.recovered {
            for (id, full) in self.store.calls_started_in(&self.session)? {
                if AcpKey::is_acp(&id) && !running(&id) {
                    self.store.mcp_unknown(&self.session, &id, acp_scope(&id).unwrap_or(&full), UNCERTAIN, false)?;
                }
            }
            self.recovered = true;
        }
        let mut notes = self.store.mcp_unknown_pending(&self.session)?;
        notes.retain(|(id, _)| !running(id));
        for (_, text) in &mut notes {
            *text = format!("[collab] {text}: {UNCERTAIN}");
        }
        Ok(notes)
    }

    pub(crate) fn delivered(&self, id: &str) -> stoolap::Result<()> {
        self.store.mcp_unknown_notified(&self.session, id)
    }
}

pub(crate) const EXPIRED: &str = "The person did not answer in 170 seconds. No request was sent. Call the tool again only if you still need it.";
const UNCERTAIN: &str = "The result is unknown. The server may have received the call.";
const ACP_APPROVAL: Duration = Duration::from_secs(170);
const ACP_TOTAL: Duration = Duration::from_secs(178);

pub(crate) enum Card {
    Outside {
        event: Box<AgentEvent>,
        answer: Box<super::server::outside::Answer>,
    },
    Ask {
        event: Box<AgentEvent>,
        answer: Sender<Approval>,
        warning: bool,
        stop: Arc<AtomicBool>,
    },
    /// A call under a saved approval: the screen answers as it would show
    /// a card, so a call of a stopped turn does not go.
    Saved {
        answer: Sender<Approval>,
        stop: Arc<AtomicBool>,
    },
    Closed {
        request_id: String,
        expired: bool,
    },
    Notice(String),
}

struct AcpKey {
    id: String,
    fingerprint_end: usize,
}

impl AcpKey {
    const PREFIX: &str = ACP_CALL;

    fn new(full: &str, args: &Value) -> Result<Self, &'static str> {
        use ring::{digest, rand};
        let mut nonce = [0u8; 16];
        rand::SecureRandom::fill(&rand::SystemRandom::new(), &mut nonce).map_err(|_| "Collab cannot make a call ID.")?;
        let mut context = digest::Context::new(&digest::SHA256);
        context.update(full.as_bytes());
        context.update(b"\0");
        // A different JSON key order is the same call input.
        let mut args = args.clone();
        args.sort_all_objects();
        context.update(args.to_string().as_bytes());
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let prefix = format!("{}{}:", Self::PREFIX, hex(context.finish().as_ref()));
        Ok(Self { fingerprint_end: prefix.len(), id: prefix + &hex(&nonce) })
    }

    fn is_acp(id: &str) -> bool {
        id.starts_with(Self::PREFIX)
    }
    fn prefix(&self) -> &str {
        &self.id[..self.fingerprint_end]
    }
}

pub(crate) fn browser_acp_key(input: &Value) -> Result<String, &'static str> {
    AcpKey::new("browser", input).map(|key| key.id)
}

/// A live approval and send belong to this worker, not to the ACP permission
/// notification. A stop after admission also stops a queued approval.
pub(crate) struct AcpCall {
    state: Arc<State>,
    name: String,
    key: AcpKey,
    stop: Arc<AtomicBool>,
}

impl AcpCall {
    fn begin(state: &Arc<State>, name: &str, full: &str, args: &Value, stop: Arc<AtomicBool>) -> Result<Self, &'static str> {
        let key = AcpKey::new(full, args)?;
        state.grants().begin(name, &key.id, stop.clone()).ok_or("This call is already running.")?;
        Ok(Self { state: state.clone(), name: name.to_owned(), key, stop })
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        hub: &Hub,
        store: &Session,
        dir: Option<&Path>,
        full: &str,
        args: Value,
        answer_by: Instant,
        end_by: Instant,
        plan: impl Fn() -> bool,
    ) -> (String, bool, bool) {
        let refuse = |why: &str| (why.to_owned(), true, false);
        if self.stop.load(Ordering::SeqCst) || hub.stop_flag().load(Ordering::SeqCst) {
            return refuse("Collab stopped the call.");
        }
        if plan() {
            return refuse("A personal MCP tool cannot run in plan mode.");
        }
        let pinned = match pin(&self.state, &self.name, dir, full, &args) {
            Ok(pinned) => pinned,
            Err(why) => return (format!("{full} not run: {why}."), true, false),
        };
        let Some(dir) = dir else {
            return refuse("This member has no MCP server settings.");
        };
        let session = mcp_calls(&self.name);
        let record = mcp_tools::Record { pool: &self.state.pool, store, session: &session, id: &self.key.id, full, scope: self.key.prefix() };
        let (saved_approval, warning) = match record.approval(&pinned) {
            Ok(approval) => approval,
            Err(why) => return (format!("{full} not run: {why}"), true, false),
        };
        if saved_approval {
            let (answer, reply) = mpsc::channel();
            if !hub.forwarded(&self.name, Card::Saved { answer, stop: self.stop.clone() }) || self.wait(hub, &reply, end_by).is_err() {
                return refuse("Collab stopped the call.");
            }
        } else {
            let (server, target, name) = pinned.target();
            let (answer, reply) = mpsc::channel();
            if Instant::now() >= answer_by {
                return refuse(EXPIRED);
            }
            if !hub.forwarded(
                &self.name,
                Card::Ask {
                    event: Box::new(AgentEvent::McpAsk {
                        request_id: self.key.id.clone(),
                        tool: full.into(),
                        input: args.clone(),
                        server: server.into(),
                        target: target.into(),
                        name: name.into(),
                        warning: false,
                    }),
                    answer,
                    warning: warning.is_some(),
                    stop: self.stop.clone(),
                },
            ) {
                return refuse("Collab cannot show the approval card.");
            }
            let decision = self.wait(hub, &reply, answer_by);
            drop(reply);
            let approval = match decision {
                Ok(approval) => approval,
                Err(why) => {
                    hub.forwarded(&self.name, Card::Closed { request_id: self.key.id.clone(), expired: why == EXPIRED });
                    return refuse(why);
                }
            };
            if plan() || self.stop.load(Ordering::SeqCst) || hub.stop_flag().load(Ordering::SeqCst) {
                return refuse("Collab stopped the call.");
            }
            if let Err(why) = record.reviewed(warning) {
                return (format!("{full} not run: {why}"), true, false);
            }
            if approval == Approval::Deny {
                return refuse("The person denied the call in Collab.");
            }
            if approval == Approval::Always && pinned.save_approval(dir).is_err() {
                hub.forwarded(&self.name, Card::Notice(mcp_tools::APPROVAL_SAVE_FAILED.into()));
            }
        }
        if plan() {
            return refuse("A personal MCP tool cannot run in plan mode.");
        }
        let ready = || if plan() { Err("A personal MCP tool cannot run in plan mode".into()) } else { Ok(()) };
        let started = || {
            if saved_approval {
                hub.forwarded(&self.name, Card::Notice(pinned.allowed_notice(&args)));
            }
        };
        let mut ran = record.run(dir, &pinned, &self.stop, end_by, saved_approval, ready, started);
        if let Some(note) = ran.notice.take() {
            hub.forwarded(&self.name, Card::Notice(note));
        }
        if ran.warned {
            // asked again, it reads the warning and shows the card; one
            // type of `plan` for each try ends the recursion of types
            let plan: &dyn Fn() -> bool = &plan;
            return self.run(hub, store, Some(dir), full, args, answer_by, end_by, plan);
        }
        if ran.uncertain {
            ran.text = if ran.text.starts_with(mcp_tools::RESTARTED) { format!("{}{UNCERTAIN}", mcp_tools::RESTARTED) } else { UNCERTAIN.into() };
        }
        if let Err(e) = record.finish(&ran, false) {
            return (format!("{}\n[Collab cannot keep the result: {e}]", ran.text), true, false);
        }
        (ran.text, ran.is_error, ran.uncertain)
    }

    /// The screen's answer on `reply` by `by`; else why none came.
    fn wait(&self, hub: &Hub, reply: &mpsc::Receiver<Approval>, by: Instant) -> Result<Approval, &'static str> {
        loop {
            if self.stop.load(Ordering::SeqCst) || hub.stop_flag().load(Ordering::SeqCst) {
                return Err("Collab stopped the call.");
            }
            let left = by.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(EXPIRED);
            }
            match reply.recv_timeout(left.min(Duration::from_millis(20))) {
                Ok(_) if Instant::now() >= by => return Err(EXPIRED),
                Ok(approval) => return Ok(approval),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("Collab closed the approval card."),
            }
        }
    }

    fn delivered(&self, store: &Session) {
        if let Err(e) = store.mcp_unknown_notified(&mcp_calls(&self.name), &self.key.id) {
            crate::log!("collab: cannot mark @{}'s MCP result delivered: {e}", self.name);
        }
    }
}

impl Drop for AcpCall {
    fn drop(&mut self) {
        self.state.grants().end(&self.name, &self.key.id);
    }
}

/// What an ACP agent says of the conversation that made a call.
#[derive(Clone, Copy, Default)]
pub(crate) struct Caller<'a> {
    pub conversation: Option<&'a str>,
    pub root: Option<&'a str>,
    pub parent: Option<&'a RawValue>,
}

/// Ok when `caller` is the member's main conversation `session`: no
/// subagent, and no caller this Antigravity version does not name.
pub(crate) fn acp_caller(caller: Option<&Caller<'_>>, session: Option<&str>) -> Result<(), &'static str> {
    const UNKNOWN: &str = "Collab cannot verify the caller of this call with this Antigravity version. No request was sent.";
    let (Some(meta), Some(session)) = (caller, session.filter(|id| !id.is_empty())) else { return Err(UNKNOWN) };
    if meta.root != Some(session) {
        return Err(UNKNOWN);
    }
    if let (Some(parent), Some(current)) = (meta.parent, meta.conversation)
        && current != session
        && serde_json::from_str::<&str>(parent.get()).is_ok_and(|id| !id.is_empty())
    {
        return Err("A subagent cannot call a personal MCP tool.");
    }
    if meta.conversation != Some(session) || meta.parent.is_some() {
        return Err(UNKNOWN);
    }
    Ok(())
}

/// How a member's call of a person's MCP tool, as its program sends it to
/// collab's server, is bound to the person's approval. Claude Code's call
/// carries the `tool_use_id` that collab pinned at the ask. An ACP
/// agent's call is checked as its main conversation's and is asked of the
/// person while the agent waits, within `ACP_APPROVAL` and `ACP_TOTAL` of
/// its arrival.
pub(crate) enum Route {
    Claude(String),
    Acp(AcpCall, Instant),
}

impl Route {
    /// The route of member `name`'s call of `full` with `args`, which came
    /// `at`; `acp` for an ACP agent. Refused, with why, before the call is
    /// counted as running.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin(
        state: &Arc<State>,
        store: &Session,
        name: &str,
        acp: bool,
        tool_use: Option<&str>,
        caller: Option<&Caller<'_>>,
        full: &str,
        args: &Value,
        stop: Arc<AtomicBool>,
        at: Instant,
    ) -> Result<Self, &'static str> {
        if !acp {
            return Ok(Self::Claude(tool_use.unwrap_or_default().to_owned()));
        }
        let session = store.saved_session(name).ok().flatten().map(|(id, _)| id);
        acp_caller(caller, session.as_deref())?;
        Ok(Self::Acp(AcpCall::begin(state, name, full, args, stop)?, at))
    }

    /// Runs the call: its text, whether it is an error, and whether its
    /// result is unknown. `stop` ends it. An ACP call checks plan mode as
    /// it runs, from `data`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run(
        &self,
        hub: &Hub,
        store: &Session,
        data: &Path,
        dir: Option<&Path>,
        name: &str,
        full: &str,
        args: Value,
        stop: &Arc<AtomicBool>,
    ) -> (String, bool, bool) {
        match self {
            Self::Acp(call, at) => call.run(hub, store, dir, full, args, *at + ACP_APPROVAL, *at + ACP_TOTAL, || {
                hub.fixed_acp_plan() || crate::platform::paths::planning_file(data, name).is_file()
            }),
            Self::Claude(tool_use) => {
                let (text, error) = call(&hub.personal_mcp, store, dir, name, tool_use, full, &args, stop.clone(), hub.stop_flag(), |note| {
                    hub.forwarded(name, Card::Notice(note));
                });
                (text, error, false)
            }
        }
    }

    /// The member's program got an unknown result: an ACP call keeps that
    /// it was told.
    pub(crate) fn delivered(&self, store: &Session) {
        if let Self::Acp(call, _) = self {
            call.delivered(store);
        }
    }
}

#[cfg(test)]
mod tests;
