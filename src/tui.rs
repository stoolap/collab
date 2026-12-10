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

//! The one screen: every member's work and the group's messages in one
//! stream, the members' state, the task board, permission requests, and a
//! line to write to the group.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use serde_json::Value;
use unicode_width::UnicodeWidthChar;

use crate::harness;
use crate::platform::paths::Paths;
use crate::platform::proc::exit_without_waiting;
use crate::runtime::agents::{self, Agent, AgentEvent, Options, Status};
use crate::runtime::hub::{self, About, Hub, Posted, Role, SYSTEM, cut, elapsed, for_each_mention, valid_name};
use crate::runtime::server;
use crate::store::{self, HeldKind, Paid, Refusal};
use crate::text::md;
use prompt::Prompt;

mod ci;
mod close_screen;
mod commands;
mod context;
mod delivery;
mod diags;
mod events;
mod gitdiff;
mod history;
mod keys;
mod layout;
mod matches;
mod members;
mod model_picker;
pub mod nocommit;
mod panels;
mod preview;
pub mod prompt;
mod refs;
mod render;
mod secrets;
mod setup;
mod signin;
mod spend;
mod startup;
mod stream;
mod term;
mod testrun;
mod tsp;

use context::*;
use preview::*;
pub(crate) use render::base64;
use render::*;
use spend::*;
use startup::*;

/// A panel over the stream.
#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Tasks,
    Members,
    /// One member, its row and its stream (tern only: a tray card's click).
    Member(usize),
    /// The posts to the person, newest first (tern only: the bell seg's click).
    Inbox,
    /// The keys and commands (tern only: /help, or the keys seg's click).
    Keys,
    /// A task in review's change, file by file (tern only: Diff on its
    /// done notice), or a commit's (a row of the Branch panel); what it
    /// shows is in `App::diff`.
    Diff,
    /// The main checkout's last commits and each member's branch (tern
    /// only: the branch seg's click); what it shows is in
    /// `App::log`.
    Branch,
    /// What the group spent, per merge, per task and per member (tern
    /// only: the $ seg's click).
    Spend,
    /// The stream's latest messages and what is in them to copy (tern
    /// only: /copy).
    Copy,
    /// What fills each member's context, as its /context told it (tern
    /// only: /context): the members, the picked one's in the preview; what
    /// it shows is in `App::usages`.
    Context,
    /// A subagent's steps, its calls and words (tern only: its card's
    /// click); whose is in `App::steps`.
    Steps,
    /// A member's messages to go back to before (tern only: /rewind @name).
    Rewind(usize),
    /// The models a member can switch to (tern only: /model @name).
    Model(usize),
    /// The effort levels a member can think at (tern only: /effort @name).
    Effort(usize),
    /// A plan post line by line, to note and answer (tern only: Review on
    /// its card); which and its notes are in `App::plan`.
    Plan,
}

enum Ev {
    Key(KeyEvent),
    Paste(String),
    /// A left click in the terminal, at its column and row.
    Click(u16, u16),
    /// The mouse wheel: -1 up, 1 down.
    Scroll(isize),
    Redraw,
    Post(Posted),
    Agent(usize, AgentEvent),
    /// /restart's build ended: its error output if it failed.
    Built(Result<(), String>),
    /// /logout's sign-out ended: what came of it, or why it failed.
    SignedOut(harness::sign_in::Provider, Result<String, String>),
    /// The kept sign-in changed on disk, as another session or the CLI
    /// signed in or out: `watch_sign_in` saw it.
    SignChanged,
    /// What gh read of a pull request: its url, and its title and state
    /// unless gh failed.
    Pr(String, Option<(String, String)>),
    /// The repository's pull requests and issues gh listed, for `#`.
    Refs(Vec<refs::GhRef>),
    /// What gh read of the CI run a background shell waits on: the shell's
    /// ref, its gh arguments and the jobs, None when gh failed.
    Run(String, Vec<String>, Option<Vec<ci::Job>>),
    /// A side question's (/btw) answer came: the member asked, and Claude
    /// Code's json result, or why there is none.
    Btw(String, String, Result<harness::SideAnswer, String>),
    /// The plan's limits, read of the codex program for /spend
    /// (`Provider::read_limits`).
    CodexLimits(Vec<agents::Limit>),
    CodexMissing,
    /// The person's `$ command` ended: its card's id in `tools`, whether it
    /// succeeded, and its output as a member's Bash call gives it.
    Shell(String, bool, String),
    /// A member's failed turn is due to be retried: its name, and which
    /// try this is, so a turn that went on meanwhile is not retried.
    Retry(String, u32),
    /// A member's prompt cache, last read or written at this instant, is
    /// about to end: its name.
    Idle(String, Instant),
    /// A member started for a wake: its collab server joined, or waiting
    /// for it gave up.
    Joined(usize, Instant),
    /// What the 15 s git read found: `stale`, the members' branches, the
    /// tasks in review.
    Git(Option<&'static str>, HashMap<String, (u32, u32)>, Vec<(i64, String, String)>),
}

/// A scheduled /task: its time (unix seconds), whom it is held for, its title.
type Scheduled<'a> = (i64, Option<&'a str>, &'a str);

/// /task's `rest` read as `at TIME [@name] title`: the time (unix
/// seconds), whom it is held for and the title; None without `at`, or with
/// a word after it that is no time (a digit or `+` starts one): "at least
/// one test" is a title. TIME is [`hub::parse_due`]'s, a date and a time
/// two words.
fn scheduled(rest: &str, now: chrono::DateTime<chrono::Local>) -> Result<Option<Scheduled<'_>>, String> {
    const USE: &str = "/task at 18:00 @bob title: 18:00, 2026-12-08 18:00, +30m, +2h or +1d, a time to come; @name optional";
    let Some(rest) = rest.strip_prefix("at ") else { return Ok(None) };
    let rest = rest.trim_start();
    if !rest.starts_with(|c: char| c.is_ascii_digit() || c == '+') {
        return Ok(None);
    }
    let (first, after) = rest.split_once(' ').ok_or(USE)?;
    // a date takes the time after it
    let (when, after) = match after.trim_start().split_once(' ') {
        Some((time, title)) if first.len() == 10 && first.as_bytes()[4] == b'-' => (format!("{first} {time}"), title),
        _ => (first.to_owned(), after),
    };
    let at = hub::parse_due(&when, now).ok_or(USE)?;
    let after = after.trim_start();
    let (who, title) = match after.strip_prefix('@') {
        Some(a) => a.split_once(' ').map(|(w, t)| (Some(w), t.trim_start())).ok_or(USE)?,
        None => (None, after),
    };
    if title.is_empty() {
        return Err(USE.into());
    }
    Ok(Some((at, who, title)))
}

/// A member's plan post, which the Plan panel reviews row by row.
fn is_plan(e: &Entry) -> bool {
    matches!(e.kind, Kind::Post { .. }) && e.post > 0 && e.text.starts_with("[plan] ")
}

impl App {
    /// The newest plan in entry `i`'s conversation, to review from My
    /// messages.
    fn plan_in(&self, i: usize) -> Option<usize> {
        self.thread(i).into_iter().rev().find(|&j| is_plan(&self.entries[j]))
    }
}

/// collab's notice of a release's notes or an installed update.
fn is_update(e: &Entry) -> bool {
    e.who == SYSTEM && e.kind == Kind::Info && matches!(e.topic.as_str(), "news" | "update" | "cleared")
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum Kind {
    /// The user's own message.
    Mine,
    /// A member's post to the group.
    Post {
        to_me: bool,
    },
    /// collab's notice: tasks, joins, leaves.
    Notice,
    /// What a member says in its own conversation.
    Text,
    /// What a member thought before it acted.
    Thinking,
    Tool(ToolState),
    Ask(AskState),
    Info,
    Error,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum ToolState {
    Running,
    Ok,
    Failed,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum AskState {
    Pending,
    Allowed,
    Denied,
    Withdrawn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttemptLine {
    Kept,
    Pending,
    Discarded,
}

struct Entry {
    at: String,
    who: String,
    /// The member whose conversation this is from, if any.
    agent: Option<usize>,
    kind: Kind,
    text: String,
    /// The full content, for the detail view.
    detail: String,
    ask: Option<AskReq>,
    /// Shown on one line: a member's closing words in a turn it posted in,
    /// which mostly repeat the post.
    fold: bool,
    /// A tool call a later one of the same member's run stands for: shown
    /// only when one member's stream is.
    hidden: bool,
    attempt: AttemptLine,
    /// How many tool calls before this one its run hides.
    run: usize,
    /// An edit's diff: where, the lines it removes and adds, and the
    /// unchanged lines around them.
    diff: Vec<(Mark, String)>,
    /// When the entry came, to tell how long a tool call took.
    since: Instant,
    /// What a notice of collab's is about: "review", "merge", "join"…
    topic: String,
    /// Whom, which task and which commit a notice of collab's is about;
    /// empty for the rest, and for a notice from before collab kept it.
    about: About,
    /// How long a tool call took, once it ended.
    took: Option<std::time::Duration>,
    /// A message's id in the group, 0 for the rest: a reply names it.
    post: i64,
    /// A shell call's test run, read from its output once it ended.
    tests: Option<testrun::TestRun>,
    /// The files a shell call's diff (git diff, git show) changes.
    diffs: Vec<gitdiff::FileDiff>,
    /// A gh call's CI jobs, read from its output once it ended.
    ci: Option<Vec<ci::Job>>,
    /// A cargo call's errors and warnings, read from its output once it ended.
    diags: Option<Vec<diags::Diag>>,
    /// A grep's or rg's matches, read from its output once it ended.
    matches: Option<matches::Matches>,
    /// An Agent call's subagent: its type, and what it does now while it
    /// runs in the background.
    sub: Option<(String, String)>,
    /// An Agent call sent to the background, by its task id (the agentId
    /// its launch names, what stop_task takes): a card in the tray until
    /// its report comes.
    bg: Option<String>,
    /// An Agent call's id: its subagent's steps are `under` it.
    call: String,
    /// A subagent's step: the id of the Agent call that runs it. Its sheet
    /// shows it, never the stream.
    under: String,
}

struct AskReq {
    request_id: String,
    input: Value,
    suggestions: Value,
}

/// An entry as collab keeps it over a restart: its member by
/// name, no live ask, no clock.
#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    at: String,
    who: String,
    agent: Option<String>,
    kind: Kind,
    text: String,
    detail: String,
    fold: bool,
    hidden: bool,
    run: usize,
    diff: Vec<(Mark, String)>,
    topic: String,
    took: Option<Duration>,
    post: i64,
    #[serde(default)]
    about: About,
    /// Unread in My messages: a restart keeps it so.
    #[serde(default)]
    unread: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Group,
    Agent(usize),
}

/// A file of a change: its path, its patch and its "+3 −1".
type DiffFile = (String, String, String);

/// A note on a line of a task's diff: the task, the commit it was done at,
/// the file, the line's row in the file's patch, where it is
/// ("src/lex.rs:12"), and what it says.
#[derive(Clone, Debug, PartialEq)]
struct DiffNote {
    task: i64,
    commit: String,
    path: String,
    row: usize,
    at: String,
    text: String,
}
/// What fills a member's context, as Claude Code's /context tells it: its
/// model, the tokens used of its window, and each category's tokens and
/// share of the window in percent.
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub model: String,
    pub used: u64,
    pub window: u64,
    pub rows: Vec<(String, u64, f64)>,
    request_cache: Option<(u64, u64)>,
}

impl Usage {
    /// The count and model share a line. An OpenAI request's cache counts do not.
    fn heading(&self) -> (String, &str, Option<String>) {
        let size = format!("{} of {}", k(self.used), k(self.window));
        let cache = self.request_cache.map(|(cached, new)| format!("last request · cached {} · new {}", count(cached), count(new)));
        (size, &self.model, cache)
    }
}

/// An OpenAI member's context as its last answered request filled it, in
/// the /context table's form: none before its first, after a compaction
/// (its request held the context before it) or with no window known. Its
/// rows are as Claude Code's /context's: its kept prompt's parts, estimated
/// from their size ("~"), then its conversation, the service's input less
/// them, its answer, and the room left, the buffer as `route`
/// compacts.
fn requested(a: &Agent, route: harness::provider::Route) -> Option<Usage> {
    let [input, cached, output, reasoning] = a.last;
    if a.harness != harness::Kind::OpenAi || a.window == 0 || a.context == 0 || input == 0 || a.last_compact {
        return None;
    }
    let share = |n: u64| (n as f64 * 1000.0 / a.window as f64).round() / 10.0;
    let mut kept = a.prompt_tokens.as_ref().filter(|p| a.session.as_deref() == Some(p.0.as_str())).map_or([0; 4], |p| p.1);
    // a short conversation's input under the estimate: the parts shrink
    // with it, and the total stays the service's
    let sum: u64 = kept.iter().sum();
    if sum > input {
        kept = kept.map(|n| n * input / sum);
    }
    // past the compaction point the buffer holds part of the request: that
    // part is counted once, in its rows
    let buffer = (a.window - harness::provider::Provider::Codex.compact_at(Some(a.window), route)).min(a.window.saturating_sub(input + output));
    let parts = ["System prompt ~", "AGENTS.md ~", "Skills ~", "Tools ~"].into_iter().zip(kept).filter(|p| p.1 > 0);
    let rows = parts.chain([
        ("Messages", input - kept.iter().sum::<u64>()),
        ("Reasoning", reasoning),
        ("Answer", output.saturating_sub(reasoning)),
        ("Free space", a.window.saturating_sub(input + output + buffer)),
        ("Autocompact buffer", buffer),
    ]);
    let model = a.model.as_deref().or_else(|| a.init.as_ref().map(|i| i.model.as_str())).unwrap_or_default();
    Some(Usage {
        model: model.strip_prefix(a.harness.features().prefix).unwrap_or(model).to_owned(),
        used: input + output,
        window: a.window,
        rows: rows.map(|(c, n)| (c.to_owned(), n, share(n))).collect(),
        request_cache: Some((cached, input.saturating_sub(cached))),
    })
}

/// Why an OpenAI member's Context shows no tokens: it compacted, or it sent
/// no request in this conversation.
fn unmeasured(a: &Agent) -> String {
    if a.last_compact {
        format!("@{}'s context was compacted: its size comes with its next request", a.name)
    } else {
        format!("@{} has sent no request in this conversation", a.name)
    }
}

/// A member's last /context table brought to its context now (`tokens`,
/// as each call tells it): what else fills it hardly moves in a session,
/// so the difference is its messages', and less free space.
fn live(u: &Usage, tokens: u64) -> Usage {
    let mut u = u.clone();
    if tokens == 0 || u.window == 0 {
        return u;
    }
    let more = tokens as i64 - u.used as i64;
    for (c, n, share) in &mut u.rows {
        *n = match c.as_str() {
            "Messages" => (*n as i64 + more).max(0) as u64,
            "Free space" => (*n as i64 - more).max(0) as u64,
            _ => continue,
        };
        *share = (*n as f64 * 1000.0 / u.window as f64).round() / 10.0;
    }
    u.used = tokens;
    u
}

/// Reads /context's reply ("## Context Usage", a "**Tokens:** 14.6k / 1m
/// (1%)" line, then a "| Category | Tokens | Percentage |" table); None
/// for any other text. Public for the real smoke test, which reads a real
/// reply with it.
pub fn usage(text: &str) -> Option<Usage> {
    let rest = text.strip_prefix("## Context Usage")?;
    // "14.6k", "1m", "~140", "823"
    let tokens = |s: &str| -> Option<u64> {
        let s = s.trim().trim_start_matches('~');
        let (n, times) = match s.chars().last()? {
            'k' => (&s[..s.len() - 1], 1e3),
            'm' => (&s[..s.len() - 1], 1e6),
            _ => (s, 1.0),
        };
        Some((n.parse::<f64>().ok()? * times).round() as u64)
    };
    let mut u = Usage { model: String::new(), used: 0, window: 0, rows: Vec::new(), request_cache: None };
    let mut table = false;
    for line in rest.lines().map(str::trim) {
        if let Some(m) = line.strip_prefix("**Model:**") {
            u.model = m.trim().to_owned();
        } else if let Some((used, window)) = line.strip_prefix("**Tokens:**").and_then(|t| t.split_once('/')) {
            u.used = tokens(used)?;
            u.window = tokens(window.split('(').next()?)?;
        } else if line.starts_with("| Category") {
            table = true;
        } else if table && line.starts_with('|') {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            if let [name, n, share] = cells[..]
                && let (Some(n), Ok(share)) = (tokens(n), share.trim_end_matches('%').parse())
            {
                u.rows.push((name.to_owned(), n, share));
            }
        } else if table {
            // the table ends; the ones after it are a category's parts
            break;
        }
    }
    (u.window > 0 && !u.rows.is_empty()).then_some(u)
}

/// Whether a /context table is of the model member `a` runs ("claude-opus-5-5"
/// both, a "[1m]" tail aside); a member not started yet, or whose program
/// says no model, is not known to run another.
fn of_its_model(a: &Agent, u: &Usage) -> bool {
    let base = |m: &str| m.split('[').next().unwrap_or_default().trim().to_owned();
    a.init.as_ref().is_none_or(|i| i.model.is_empty() || base(&i.model) == base(&u.model))
}

/// Where a member's last /context reply is kept, so a restart, which goes
/// on with its session, has its table at once.
fn context_file(paths: &Paths, name: &str) -> std::path::PathBuf {
    paths.data.join("context").join(format!("{name}.md"))
}

/// A renamed member's kept table goes with it: its conversation is the same.
fn rename_context(paths: &Paths, old: &str, new: &str) {
    let _ = std::fs::rename(context_file(paths, old), context_file(paths, new));
}

/// The members' tables kept before a restart.
fn kept_usages(paths: &Paths, names: &[String]) -> HashMap<String, Usage> {
    names.iter().filter_map(|n| Some((n.clone(), usage(&std::fs::read_to_string(context_file(paths, n)).ok()?)?))).collect()
}

/// A commit as the Branch panel lists it: hash, author ("@x" when a merge
/// says whose branch brought it), age, subject.
type Commit = [String; 4];
/// A pull request a member opened, as the Branch panel lists it: number,
/// member, address, when.
type Pr = [String; 4];

struct SideWork {
    name: String,
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
}

#[cfg(all(test, unix))]
pub(crate) fn stream_cost_sink(data: &Path) -> impl FnMut(Vec<AgentEvent>) + use<> {
    let mut app = App::offline(&["ann"]);
    app.paths.data = data.to_owned();
    move |events| {
        for event in events {
            app.agent_event(0, event);
        }
        app.keep().unwrap();
    }
}

struct App {
    hub: Arc<Hub>,
    paths: Paths,
    opts: Options,
    agents: Vec<Agent>,
    agent_tx: Sender<(usize, AgentEvent)>,
    entries: Vec<Entry>,
    /// Open tool calls: tool_use id → entry.
    tools: HashMap<String, usize>,
    /// The person's `$` commands that run, by process group, kept apart
    /// from `tools` so /stop $ finds one whose card the stream dropped.
    shells: Vec<u32>,
    /// The /btw threads that may still run: the close waits for them.
    side_runs: Vec<SideWork>,
    /// Those /stop $ ended, by their `tools` id: on Windows taskkill leaves
    /// an exit code, not a signal, so their end alone does not say it.
    stopped: HashSet<String>,
    /// Permission requests waiting for an answer, oldest first.
    asks: VecDeque<usize>,
    sign_in: Option<signin::Group>,
    /// Per member, in its current turn: whether it posted, and its last text.
    turns: Vec<(bool, Option<usize>)>,
    /// Per member, its last tool call while nothing else came from it.
    runs: Vec<Option<usize>>,
    /// Per member, the text entry it is writing, grown by each delta.
    live: Vec<Option<usize>>,
    input: Prompt,
    /// The selected entry (an index into `entries`); none follows the end.
    sel: Option<usize>,
    /// The entry open in the detail view, and its scroll.
    detail: Option<(usize, u16)>,
    /// The panel open over the stream (Ctrl+T tasks, Ctrl+O members), and its scroll.
    panel: Option<(Panel, u16)>,
    /// The member whose counters are open in Spend.
    spend_detail: Option<usize>,
    /// Terminal line at which the member list starts in Spend.
    spend_list_top: std::cell::Cell<u16>,
    /// Spend's OpenAI API limits line and the limits it says: made again
    /// only when a response says new ones, not each frame.
    api_limits_line: std::cell::RefCell<Option<(harness::provider::ApiLimits, String)>>,
    /// The member picked in tern's Members window, by name (none: the
    /// first): its model and effort are the window's to switch.
    crew: Option<String>,
    /// tern's Work Tape is open (the tray's Tape button).
    tape: bool,
    /// The Work Tape's first lane shown and how many fit, as it was last
    /// drawn: ↑↓, PgUp/PgDn and the wheel move the first.
    tape_top: std::cell::Cell<(usize, usize)>,
    /// The member whose closer look shows in tern's tray (a click on its card).
    peek: Option<String>,
    /// The terminal screen's buttons as last drawn: where each is and the
    /// message its click sends, as tern's do; the last drawn is on top.
    hits: std::cell::RefCell<Vec<(Rect, tsp::Msg)>>,
    /// How far the open panel scrolls, as last drawn: its wrapped lines
    /// past its height.
    panel_end: std::cell::Cell<u16>,
    /// How far an entry's open box scrolls, as last drawn.
    detail_end: std::cell::Cell<u16>,
    /// The entry the stream ended at, as last drawn: a click selects in
    /// place, the view staying.
    view: std::cell::Cell<Option<usize>>,
    /// How many rows the wheel has lifted the stream above that entry's
    /// end; kept under the stream's top where drawn.
    lift: std::cell::Cell<usize>,
    /// The / or @ list's first row shown, as last drawn: it moves only when
    /// the pick leaves the window.
    list_top: std::cell::Cell<usize>,
    /// The item picked with ↑↓ in the / or @ list above the message line.
    pick: usize,
    filter: Filter,
    quit: bool,
    close_screen: close_screen::State,
    restart: bool,
    /// Images and long texts pasted into the message line: the mark shown
    /// there, what it stands for in the message sent.
    pasted: Vec<(String, String)>,
    /// What the person sent, oldest first, for ↑ and ↓ in tern's composer.
    sent: Vec<String>,
    /// While ↑ walks `sent`: where it is, and the draft ↓ comes back to.
    recall: Option<(usize, String)>,
    /// While Ctrl+R searches `sent`: the draft Esc gives back.
    searching: Option<String>,
    /// Where /restart's build reports back; none in tests.
    tx: Option<Sender<Ev>>,
    /// /restart's build is running.
    building: bool,
    /// Whether a newer collab than the running one is there to restart
    /// into, and when that was last looked at.
    stale: Option<&'static str>,
    /// Each member's branch against the main checkout's: commits ahead,
    /// behind. Refreshed with `stale`.
    branches: HashMap<String, (u32, u32)>,
    /// The main checkout's branch, as tern's composer shows it.
    head: String,
    /// The terminal's title as tern's tab shows it (tern only).
    title: String,
    /// collab's mark as the blob tern holds it, for the first screen (tern only).
    logo: Option<String>,
    /// Its spinner, the bloom in pixels, as tern holds it (tern only).
    spin: Option<String>,
    /// The tasks in review, for Approve and Send back on tern's done
    /// notices: the task, its commit, what it changes. Refreshed with `stale`.
    reviews: Vec<(i64, String, String)>,
    /// The change the Diff panel shows: the task in review (none for a
    /// commit), its head, each file's path, patch and "+3 −1", the file
    /// picked. Read from git once, when it opens.
    diff: Option<(Option<i64>, String, Vec<DiffFile>, usize)>,
    /// The person's notes on lines of a task's diff, for its next /review
    /// (as findings when sent back, nits when approved).
    notes: Vec<DiffNote>,
    /// While a note is written on a line of the Diff panel: the line's row
    /// in its file's patch, and the composer's draft it put aside. In the
    /// Plan panel the row is the plan's.
    noting: Option<(usize, String)>,
    /// The plan post the Plan panel shows (its entry), and the person's
    /// notes on its rows (`plan_rows`), for one answer to its author.
    plan: Option<(usize, Vec<(usize, String)>)>,
    /// What the Branch panel shows: the main checkout's last commits (hash,
    /// author, when as unix seconds, subject), each member's count of files
    /// not committed and its head: the main checkout's branch and state.
    /// Read from git once, when it opens.
    log: Option<(Vec<Commit>, HashMap<String, usize>, String)>,
    /// The Branch picker's picked row ("m:ann", "c:abc1234", "p:12"), whose
    /// change or summary its preview shows, and whether it lists every
    /// commit, not the first few.
    branch_pick: String,
    branch_all: bool,
    /// The /copy picker's picked row, whose text its preview shows, and
    /// the last copy, for its toast: how many there were, and what.
    copy_pick: String,
    copied: Option<(usize, String)>,
    /// Each member's last /context reply read, the Context picker's, and
    /// the member it shows.
    usages: HashMap<String, Usage>,
    context_pick: String,
    /// The members whose /context collab asked on its own, once each: a
    /// reply it cannot read is not asked again after every turn.
    context_auto: HashSet<String>,
    /// The account's usage limits, as the last call of any member left
    /// them: the Spend sheet's.
    limits: Vec<agents::Limit>,
    /// When /spend last asked codex for its plan's limits.
    codex_read: Option<Instant>,
    codex_missing: bool,
    /// The codex program /spend asks; a test's fake one counts its starts.
    codex: String,
    /// What the group spent on each of the last DAYS days, by date, the
    /// last the day it was read: the Spend sheet's, read at the start and
    /// as each turn ends.
    days: Vec<(chrono::NaiveDate, f64)>,
    /// The /rewind picker's picked row: a turn's index.
    rewind_pick: String,
    /// The /rewind picker asks to confirm: the message it
    /// goes back to before, and the member's message count it said
    /// would go. A rewind takes only that; a changed count asks again.
    rewind_ask: Option<(usize, usize)>,
    /// The Agent call whose subagent's steps the Steps sheet shows.
    steps: String,
    /// The pull requests members opened, newest first, for the Branch panel:
    /// on GitHub each is the person's, so whose is said here.
    prs: Vec<Pr>,
    /// Each pull request's title and state (OPEN, MERGED, CLOSED) as gh
    /// read them, by url; an open one is read again as the panel opens.
    pr_seen: HashMap<String, (String, String)>,
    /// The pull requests gh is reading now, by url.
    pr_reading: HashSet<String>,
    /// The CI runs members' background shells wait on, by the shell's ref
    /// ("alice/b1"): each job's state as gh last read it, None until read.
    watched: HashMap<String, Option<Vec<ci::Job>>>,
    /// tern's pane is 130 columns or wider (~1040px): the bar's segs sit beside the
    /// composer, not on a row under it.
    wide: bool,
    /// tern's pane width in columns, 0 until it says: a tray card's room.
    cols: u32,
    /// The post My messages shows whole (tern only), else its list.
    reading: Option<usize>,
    /// What the composer held when a post was opened to reply to: it is
    /// back once the post is left, not sent as the reply.
    draft: Option<String>,
    /// The messages the members' Claude Code think the person writes next,
    /// as "@name text", a member's latest only, the newest last: the empty
    /// composer shows the newest dim and Tab takes it; tern offers each.
    ghosts: Vec<String>,
    /// A done's png by its path (tern only): the blob tern holds it as and
    /// its size, None if it cannot be read.
    shots: HashMap<String, Option<(String, u32, u32)>>,
    /// Each task's title, from its notice of being added or claimed: a
    /// done's rail line names it.
    titles: HashMap<i64, String>,
    /// The plans collab's plan.user notice said wait for the person.
    waiting_plans: HashSet<i64>,
    /// The latest notice of each task or branch a notice waits on, and
    /// the notices a later one answered: their rail dot is pending no
    /// more.
    waits: HashMap<String, i64>,
    settled: HashSet<i64>,
    /// The person's posts an idle member got at once: no Cancel takes
    /// them back.
    reached: HashSet<i64>,
    /// Polls whose card over the composer the person closed: their seg
    /// on the composer's rule brings one back.
    put_off: HashSet<i64>,
    /// The poll over the composer and the option its ❯ is on.
    poll_at: (i64, usize),
    /// The why being written in the poll card's None of these row, and
    /// its poll.
    poll_why: Option<(i64, String)>,
    /// The permission ask over the composer (its entry) and the answer
    /// its ❯ is on.
    ask_at: (usize, usize),
    /// When each task was first claimed, and what its owners spent on it:
    /// the done notice gets how long it took and what it cost.
    claims: HashMap<i64, Claim>,
    /// Dones whose cost waits on their owner's turn end: the owner, the
    /// task, the done's card and its post.
    unpriced: Vec<(String, i64, usize, i64)>,
    /// Parts given back whose member's turn has not ended, when their
    /// spend is known: the task and the part.
    given: Vec<(i64, Part)>,
    /// Dones priced but for a part in `given`: the task, the done's card
    /// and post, its owner's part and how it was paid (none: no price),
    /// and its owner's spans.
    due: Vec<Due>,
    /// Each member's way to pay at its last look and how many times it
    /// changed (App::paid_now).
    paying: HashMap<String, (Paid, u32)>,
    /// Counts the times a part became its member's work (Part::order).
    works: u64,
    /// Members whose turn has a done or a give-back: what they work on
    /// next starts at that turn's end (App::work_on).
    leaving: Vec<String>,
    /// The user's /assigns in a member's turn whose notice is not seen
    /// yet: member, task, and the end of that turn once it ended.
    assigned: Vec<(String, i64, Option<store::TurnEnd>)>,
    /// Each member's last turn end in this run.
    ended: HashMap<String, store::At>,
    /// What all the members had spent at the last merge: the next one
    /// keeps what the group spent since.
    spent_merged: f64,
    checked: Option<std::time::Instant>,
    /// The 15 s git read runs on its thread: the next waits for it.
    reading_git: bool,
    /// A /clear's notice waits for the branches: false till a git read
    /// that starts after it runs, true while that one runs.
    clear_reads: Option<bool>,
    /// Posts that mention the user and that the user has not looked at yet,
    /// oldest first: Ctrl+G goes to the first.
    unread: Vec<usize>,
    /// The tool calls the person opened in tern: past the last few, a call
    /// carries its output only once opened.
    opened: Vec<usize>,
    /// No bell: the screen is drawn for a test or `collab screen`.
    quiet: bool,
    /// tern draws the screen, not the terminal.
    tern: bool,
    /// The member whose `restart` is under way: a failed build goes back
    /// to it.
    asked: Option<String>,
    /// A member's restart waits for every member's turn to end.
    waiting: bool,
    /// Since when it waits: past RESTART_WAIT it gives up, so a member
    /// that asks the person, who is away, does not hold every wake.
    waited: Option<Instant>,
    /// Messages for members held while a restart waits, so that no new
    /// turn starts: member, the message it is about, the text. They are
    /// delivered after the restart.
    held: Vec<(String, i64, String)>,
    /// The person's /pause: no member is sent anything new until /resume;
    /// what comes meanwhile waits in `held`, as at a waiting restart.
    paused: bool,
    /// The person signed out of codex (`signed_out` of Provider): OpenAI
    /// members do nothing, and what comes for them waits in `held`, until
    /// they sign in again, here or outside.
    signed_out: bool,
    /// The kept sign-in as last read (None: not read yet): when it changed
    /// and its size, whether the person signed out in it, and whether it
    /// lets an OpenAI member run (`ready` of Provider).
    sign_stamp: (Option<Option<(std::time::SystemTime, u64)>>, bool, bool),
    api_stamp: Option<(std::time::SystemTime, u64)>,
    api_catalog: Option<Vec<String>>,
    /// Whose the kept sign-in was as last read (`account` of Provider).
    sign_who: Option<String>,
    /// /logout asked to confirm: for which provider, until when a second
    /// /logout of it signs out.
    logout_ask: Option<(harness::sign_in::Provider, Instant)>,
    /// A sign-out under way stops when collab quits.
    logout_stop: Arc<AtomicBool>,
    /// A sign-out is under way: the OpenAI members count as signed out
    /// already, so no turn starts before it ends.
    logging_out: bool,
    /// The members moved off the codex wrapper whose model the plan's
    /// list is yet to check, as `Paths::openai_fit` keeps them.
    openai_fit: Vec<String>,
    /// How many times in a row each member's turn failed and was set to
    /// be retried by collab; gone once a turn ends otherwise.
    retries: HashMap<String, u32>,
    /// tern's checklist of the board, kept with the board it was made from:
    /// it reads the parts done since, which only a new board changes.
    phases: std::cell::RefCell<(String, Option<serde_json::Value>)>,
    /// The Tape's task lanes, kept with the id the next message was to get
    /// when they were read: only a new message changes them.
    flow_lanes: std::cell::RefCell<(i64, Vec<tsp::TaskLane>)>,
    /// The repository's pull requests and issues for `#`, read by gh in the
    /// background when `#` is typed.
    gh_refs: std::cell::RefCell<refs::Cache>,
    /// Keeps an offline screen's private root alive until the screen closes.
    _offline_root: Option<tempfile::TempDir>,
}

const MAX_ENTRIES: usize = 20_000;
/// A held task past this many times the median cost of a finished one is
/// over its budget, once BUDGET_KNOWN tasks have a cost.
const BUDGET: f64 = 3.0;
const BUDGET_KNOWN: usize = 5;

/// A task's clock and its spend: each owner's from its own claim, so a
/// task given back and taken by another costs the two parts, not the
/// difference of two members' totals.
#[derive(Default)]
struct Claim {
    /// Its first claim; none when that is not known.
    at: Option<Instant>,
    /// Who holds it now, from its claim; none once given back.
    owner: Option<Part>,
    /// What the owners before spent on it, in the parts ended (App::given
    /// has those not yet).
    earlier: f64,
    /// How those parts were paid; none before the first ends.
    paid: Option<Paid>,
    /// The turn ends between which the owners before worked on it, in
    /// those parts: their tokens, as `earlier` is their dollars.
    spans: Vec<Worked>,
    /// A part of an owner before has no price: the task's cost is not
    /// known.
    unknown: bool,
}

/// A member and two of its turn ends: what it used between them went to
/// a task.
type Worked = (String, store::At, store::At);

/// A done waiting on a part given back (App::due).
type Due = (i64, usize, i64, Option<Priced>, Vec<Worked>);

/// A part's dollars and how they were paid.
type Priced = (f64, Paid);

/// An owner's hold of a task, from its claim. A member's turn goes to one
/// task: the one it works on, which it claimed or had sent back last of
/// those it holds not in review; the others wait.
struct Part {
    who: String,
    /// What it had spent in all at its claim, less what it spent while the
    /// part waited.
    since: f64,
    /// How it paid then, and how many times its way to pay had changed
    /// (App::paid_now): a change since makes the part Mixed.
    paid: (Paid, u32),
    /// What its member had spent in all when the part began to wait; none
    /// while its member works on it.
    waits: Option<f64>,
    /// Done and in review: it waits until sent back.
    done: bool,
    /// When it last became its member's work, of App::works: the last one
    /// held not in review is.
    order: u64,
    /// The turn ends between which its member worked on it, the last open
    /// while it does: its tokens.
    spans: Vec<(store::At, Option<store::At>)>,
}

impl Part {
    /// A part from a claim at `spent`, waiting until App::work_on.
    fn new(who: &str, spent: f64, paid: (Paid, u32), order: u64) -> Self {
        Part { who: who.to_owned(), since: spent, paid, waits: Some(spent), done: false, order, spans: Vec::new() }
    }

    /// How it was paid, with its member paying as `now` (App::paid_now).
    fn paid(&self, now: (Paid, u32)) -> Paid {
        paid_as(self.paid, now)
    }

    /// What its member spent on it, with its member's spend in all at
    /// `spent`.
    fn spent(&self, spent: f64) -> f64 {
        self.waits.unwrap_or(spent) - self.since
    }

    /// It waits from the turn end at `spent`, `at`.
    fn wait(&mut self, (spent, at): store::TurnEnd) {
        if self.waits.is_none() {
            self.waits = Some(spent);
            if let Some(span) = self.spans.last_mut() {
                span.1 = Some(at);
            }
        }
    }

    /// Its member works on it from the turn end at `spent`, `at`.
    fn go_on(&mut self, (spent, at): store::TurnEnd) {
        if let Some(waited) = self.waits.take() {
            self.since += spent - waited;
            self.spans.push((at, None));
        }
    }

    /// Its spans, the one open to `to`.
    fn spans_to(&self, to: store::At) -> impl Iterator<Item = Worked> + '_ {
        self.spans.iter().map(move |&(from, upto)| (self.who.clone(), from, upto.unwrap_or(to)))
    }
}

/// How a part was paid that began paying as `was`, its member paying as
/// `now` (App::paid_now): a change between makes it Mixed.
fn paid_as(was: (Paid, u32), now: (Paid, u32)) -> Paid {
    if was.1 == now.1 { was.0 } else { was.0.and(now.0).and(Paid::Mixed) }
}

/// What a member spent on a part, its spend in all at `spent`: none on a
/// plan with no dollars for it, as a $0 would pull the budget's median
/// down.
fn part(p: &Part, spent: f64, on_plan: bool) -> Option<f64> {
    let part = p.spent(spent).max(0.0);
    (!on_plan || part >= 0.005).then_some(part)
}

/// How many of the person's messages ↑ walks back through.
const SENT: usize = 100;
const MAX_DETAIL: usize = 256 << 10;
/// How many of the group's last messages a member's new conversation reads.
const REREAD: i64 = 30;

/// The file under `.collab/` that keeps the message line across a restart.
const DRAFT_FILE: &str = "draft";

/// The file under `.collab/` that keeps, across a restart, what members
/// were told while it waited: one JSON line each.
const WAKES_FILE: &str = "wakes";

/// The file under `.collab/` that says collab restarted, not started:
/// it holds who asked for the restart (empty for the person).
const RESTARTED_FILE: &str = "restarted";

/// How long a member started for a wake is given for its collab server to
/// join, so the wake carries its read; Claude Code starts it at once.
const JOIN_WAIT: Duration = Duration::from_secs(10);

/// The file under `.collab/` that holds the version collab last ran as
/// there, so a start on a newer one says what is new.
const VERSION_FILE: &str = "version";

/// How many posts from before a start the stream shows again.
const REPLAY: i64 = 50;

/// The file under `.collab/` that keeps the stream over a restart, its
/// last KEPT entries a JSON line each: the members' tool calls, text and
/// thoughts are in no database.
const STREAM_FILE: &str = "stream";
const KEPT: usize = 300;
/// The file under `.collab/` that keeps what the person sent, for ↑ after
/// a restart: a JSON list.
const SENT_FILE: &str = "sent";
/// A paste longer than this many lines or bytes shows as a mark in the
/// composer.
const PASTE_LINES: usize = 5;
const PASTE_BYTES: usize = 800;
/// How often gh reads a CI run a background shell waits on.
const RUN_EVERY: Duration = Duration::from_secs(15);
/// How long a member's restart waits for the turns under way to end.
const RESTART_WAIT: Duration = Duration::from_secs(10 * 60);

/// The file under `.collab/` that keeps the session's name.
pub(crate) const NAME_FILE: &str = "name";
/// The file under the data where a member's `title` names the session by
/// its work, when the person gave it no name.
pub(crate) const TITLE_FILE: &str = "title";

/// Each program's suggested models in picker order, each followed by the
/// ones its service lists, then the group's default; beside each, the
/// name its service gives it ("GPT-6.2 Sol"), else "".
fn model_rows() -> impl Iterator<Item = (String, String)> {
    harness::Kind::ALL
        .into_iter()
        // the codex wrapper is no choice: its models run on OpenAI
        .filter(|&k| k != harness::Kind::Wrapper)
        .flat_map(|k| {
            let f = k.features();
            let listed = f.listed.map(|l| l()).unwrap_or_default();
            f.models.iter().map(|m| ((*m).to_owned(), String::new())).chain(listed.into_iter().map(move |(m, name)| (format!("{}{m}", f.prefix), name)))
        })
        .chain([("default".to_owned(), String::new())])
}

/// `model_rows`' models alone.
fn model_ids() -> impl Iterator<Item = String> {
    model_rows().map(|(m, _)| m)
}

fn sign_in_choice(id: &str) -> Option<harness::sign_in::Provider> {
    harness::sign_in::Provider::named(id.strip_prefix("login:")?)
}

/// Why no OpenAI model is listed, when none is: the plan's list comes
/// with a sign-in.
fn unlisted() -> Option<&'static str> {
    harness::provider::Provider::Codex.models().is_empty().then_some("sign in to see the plan's models")
}

/// Whether /model and /spawn accept this choice.
fn known_model(m: &str) -> bool {
    let m = harness::openai_of(m);
    m == "default" || harness::Kind::of(Some(&m)).features().accepts(&m)
}

/// A model as the screen names it, company/model:
/// Claude Code's aliases are kept bare, as it takes them.
fn shown(m: &str) -> String {
    if m == "default" || m.contains('/') { m.to_owned() } else { format!("{}{m}", harness::Kind::of(Some(m)).features().prefix) }
}

/// A typed model as it is kept: anthropic/opus is Claude Code's opus, and
/// the old OpenAI alias and the wrapper's codex/X are openai/X.
fn typed(m: &str) -> String {
    let m = harness::openai_of(m);
    harness::Kind::of(Some(&m)).features().typed(&m).to_owned()
}

/// The models by their shown names, for a usage line.
fn models_shown(default: bool) -> String {
    let choices = model_ids().filter(|m| default || m != "default").map(|m| shown(&m));
    let custom = harness::Kind::ALL
        .into_iter()
        .filter(|&k| k != harness::Kind::Wrapper)
        .map(|k| k.features())
        .filter(|f| !f.bare_aliases && f.listed.is_none())
        .map(|f| format!("{}…", f.prefix));
    choices.chain(custom).chain(unlisted().map(str::to_owned)).collect::<Vec<_>>().join(", ")
}

/// The effort levels a member can think at (/effort), least first.
const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "default"];

fn members_effort_label<'a>(kind: harness::Kind, effort: &'a str, claude_default: &'a str) -> &'a str {
    if effort != "default" {
        effort
    } else if kind == harness::Kind::OpenAi {
        "default · OpenAI model default"
    } else {
        claude_default
    }
}

#[cfg(test)]
#[test]
fn members_effort_label_preserves_explicit_levels_and_names_the_default() {
    for claude in ["default · Claude Code's own", "default, Claude Code's own"] {
        assert_eq!(members_effort_label(harness::Kind::Claude, "default", claude), claude);
        assert_eq!(members_effort_label(harness::Kind::OpenAi, "default", claude), "default · OpenAI model default");
        for kind in [harness::Kind::Claude, harness::Kind::OpenAi] {
            assert_eq!(members_effort_label(kind, "high", claude), "high");
        }
    }
}

/// The roles a member can be given in the Members window, none first.
const ROLES: [Option<Role>; 4] = [None, Some(Role::Writer), Some(Role::Reviewer), Some(Role::Advisor)];

const COMMANDS: &[(&str, &str)] = &[
    (
        "/task title",
        "add a task to the board; /task at 18:00 @bob title schedules it: then on the board and @bob, or everyone, woken (+2h, 2026-12-08 18:00 too)",
    ),
    ("/assign 4 @bob", "give task 4 to bob and wake him"),
    ("/poll q | a | b", "ask everyone to vote; votes stay hidden until all members voted (/poll close 3 ends it)"),
    ("/vote 3 a why", "vote on poll 3: an option's number or its text, then why; /vote alone brings back the polls put off"),
    ("/review 3 ok note", "approve task 3 in review (back: send it back), as a member's review does; plan #3 waiting for you too"),
    ("/keep 12", "keep message 12 as a standing decision: every member's brief carries it from its next start (again: no longer)"),
    ("/export 12", "write task 12's thread (its notices and the posts that name it) to a markdown file in the data dir; /export alone, every message"),
    ("/merge @name", "fast-forward the main checkout to collab/name, at the commit it marked ready (refused unless rebased)"),
    ("/stop @name", "interrupt a member (@all: everyone; $: your own running $ commands)"),
    (
        "/compact @name",
        "compact a member's context, after its turn if it is in one (@all: everyone); collab does it on its own when a member's merge leaves it past 100k tokens",
    ),
    ("/context @name", "what fills a member's context, by category, after its turn if it is in one"),
    ("/rewind @name", "take a member's conversation back to before one of its messages; its files stay as they are"),
    ("/model @name M", "switch a member's model; /model @name lists its choices"),
    ("/effort @name L", "set how hard a member thinks: low, medium, high, xhigh, max or default"),
    (
        "/role @name R",
        "set a member's role. A writer gets open tasks first. A reviewer gets code reviews first. An advisor gets your messages to no one, designs and plans first, and writes no code. none takes the role away (Members window: r)",
    ),
    (
        "/btw @name Q",
        "ask a member aside, even mid-turn: a fork of its conversation answers without tools; neither it nor the group sees it; the next carries its last 3 (/btw @name alone forgets them)",
    ),
    ("/spawn name", "add a member while the group runs; a model after the name: on it"),
    ("/login openai", "sign in with ChatGPT or save an OpenAI API key"),
    ("/logout openai", "choose to sign out of ChatGPT or remove the saved OpenAI API key"),
    ("/kill @name", "stop a member and take it out; its claimed tasks reopen"),
    ("/rename …", "rename a member: /rename @ann bea; name the session: /rename <title>; /rename - takes its name away"),
    ("/restart", "build collab if it is this project's, then stop every member and start again; members go on with their conversations"),
    ("/pause", "let members end the turns under way, then send them nothing new: posts and wakes wait; a restart ends the pause"),
    ("/resume", "end /pause: what waited goes to the members"),
    (
        "/clear",
        "clear every member's context, the stream and the board (open, claimed and scheduled tasks are dropped); /clear @ann: only ann's context. A member in a turn is cleared after it; tasks in review, finished tasks, branches and spend stay",
    ),
    ("/copy", "copy a recent message, or a code block, command, sha or link in it"),
    ("/uses", "how often you used each command and button, kept on this machine only; the commands never used last"),
    ("/spend", "what the group spent: in all, a merge and a task on average, the limits, each day, each member's context, who worked when"),
    ("/tape", "the Work Tape: each member's calls and each task's stages in time; a member's name opens its stream"),
    ("/help", "this list"),
    ("/quit", "stop every member and leave, without asking (Ctrl+D asks first)"),
];

/// The terminal's own keys, under tern's in its Help panel: what tern
/// does with a click or its native editor.
const TERM_KEYS: &[(&str, &str)] = &[
    ("Shift+↑ ↓  PgUp PgDn", "select a line in the stream; Enter opens it; Esc goes back to the end"),
    ("← → Home End", "move in the message; Ctrl+W deletes a word, Ctrl+U the line"),
    ("a click", "takes the button under it; Shift+drag selects text"),
    ("Ctrl+B", "the branches: each member's, the last commits and the pull requests, with the change picked"),
];

/// A key id of tern's ("ctrl+r", "alt+up") as the terminal writes it:
/// "Ctrl+R", "Alt+↑".
fn keycap(id: &str) -> String {
    let caps: Vec<String> = id
        .split('+')
        .map(|k| match k {
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            k if k.chars().count() == 1 => k.to_uppercase(),
            k => k[..1].to_uppercase() + &k[1..],
        })
        .collect();
    caps.join("+")
}

pub fn run(paths: Paths, mut names: Vec<String>, mut opts: Options, setup: bool) -> io::Result<bool> {
    let mut tsp = tsp::connect();
    signin::in_tern(tsp.is_some());
    let start = if setup { setup::run(tsp.as_mut())? } else { setup::Start::Claude };
    let exit = |tsp: Option<tern_sdk::Session<tsp::Msg>>| {
        if let Some(session) = tsp {
            session.close().map_err(io::Error::other)?;
        }
        Ok(false)
    };
    let first_model = match start {
        setup::Start::Exit => return exit(tsp),
        setup::Start::Claude => None,
        setup::Start::OpenAi(model) => {
            names.truncate(1);
            Some(model)
        }
    };
    #[cfg(windows)]
    crate::platform::proc::own_ui_children().map_err(|e| io::Error::other(format!("could not set up Collab's child process cleanup: {e}")))?;
    paths.make_data()?;
    // before workdir places the first member
    if let Some(missing) = nocommit::needed(&paths)
        && !nocommit::ask(&paths, missing, tsp.as_mut())?
    {
        return exit(tsp);
    }
    if let Some(model) = first_model.as_deref() {
        paths.keep_picks(names.iter().map(|name| (name.as_str(), Some(model), None)))?;
    }
    opts.name = std::fs::read_to_string(paths.data.join(NAME_FILE)).ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    crate::platform::log::to_file(&paths.data.join("collab.log"))?;
    let (hub, server) = crate::runtime::server::start(&paths)?;
    // a start that fails from here closes the database too
    let mut starting = Starting(Some(server));
    hub.load_api_spend().map_err(io::Error::other)?;
    // the kept credential's route, so a restored card has its model's
    // window on that route before its first turn
    harness::provider::Provider::Codex.settle_route(&hub);
    let route = if hub.api_spend.is_api() { harness::provider::Route::Api } else { harness::provider::Route::Plan };
    opts.hub = Some(hub.clone());
    let (tx, rx) = mpsc::channel::<Ev>();

    let (post_tx, post_rx) = mpsc::channel::<Posted>();
    hub.set_listener(post_tx);
    forward(post_rx, tx.clone(), Ev::Post);
    let (agent_tx, agent_rx) = mpsc::channel::<(usize, AgentEvent)>();
    forward(agent_rx, tx.clone(), |(i, e)| Ev::Agent(i, e));

    // in tern the session reads the keys
    if tsp.is_none() {
        // asked before the keys' reader starts, which would take the answer
        LIGHT.store(light_ground(), std::sync::atomic::Ordering::Relaxed);
        read_keys(tx.clone())?;
    }
    watch_sign_in(tx.clone(), SIGN_EVERY, || {
        let p = harness::provider::Provider::Codex;
        (p.changed_at(), p.key_changed_at())
    })?;
    // a newer release, installed in the background, hourly till one is:
    // the restart seg then offers it
    if crate::cli::update::automatic() {
        thread::Builder::new().name("update".into()).spawn(|| {
            loop {
                match crate::cli::update::once() {
                    Ok(Some(_)) => break,
                    Ok(None) => {}
                    Err(e) => crate::log!("collab: update: {e}"),
                }
                thread::sleep(Duration::from_secs(3600));
            }
        })?;
    }

    agents::main_tree(&paths);
    // a /rename collab stopped in, finished: the members read before it
    // under their new names
    let renamed = finish_rename(&paths, &hub)?;
    // the roles the person set, under the names after it
    load_roles(&paths, &hub);
    let names: Vec<String> = names.into_iter().map(|n| renamed.as_ref().filter(|(old, _)| *old == n).map_or(n, |(_, new)| new.clone())).collect();
    let agents: Vec<Agent> = names
        .iter()
        .map(|n| {
            let saved = hub.write(|s| s.saved_session(n)).unwrap_or_else(|e| {
                crate::log!("collab: @{n}'s saved session: {e}");
                None
            });
            // --resume with the session a member was forked from goes on
            // with that member's own session; another one forks anew
            let (origin, session) = match (opts.resume.iter().find(|(r, _)| r == n), saved) {
                (Some((_, r)), Some((s, Some(o)))) if *r == o => (Some(o), Some(s)),
                (Some((_, r)), _) => (Some(r.clone()), None),
                (None, Some((s, o))) => (o, Some(s)),
                (None, None) => (None, None),
            };
            // a session belongs to the directory it began in
            let dir = if origin.is_some() { paths.root.clone() } else { agents::workdir(&paths, n) };
            let mut a = Agent::new(n, dir, origin, session);
            kept_pick(&mut a, &paths, opts.model.as_deref());
            // its spend and contexts before a restart
            match hub.write(|s| stoolap::Result::Ok((s.turns(n, agents::CONTEXTS)?, s.turn_base(n)?, s.turn_api(n)?))) {
                Ok((turns, base, api)) => {
                    a.carry(&turns, base);
                    a.api_spent = api;
                    openai_card(&mut a, &hub, opts.model.as_deref(), route);
                }
                Err(e) => crate::log!("collab: @{n}'s turns: {e}"),
            }
            a.planning = kept_planning(&paths, &hub, n);
            // told its new name, as /rename tells it
            // (kept: a restart before its next start does not lose it)
            a.renamed_from = agents::kept_renamed(&paths, n);
            a
        })
        .collect();
    // only a member going on with its session: a new one's table is not it
    let resumed: Vec<String> = agents.iter().filter(|a| a.session.is_some()).map(|a| a.name.clone()).collect();
    let usages = kept_usages(&paths, &resumed);
    // what they spent before a restart is no merge's after it
    let spent_merged = agents.iter().map(Agent::cost).sum();
    let close_screen = close_screen::State { openai_before: hub.api_spend.group().api, ..Default::default() };
    let mut app = App {
        hub,
        paths,
        opts,
        agents,
        agent_tx,
        entries: Vec::new(),
        tools: HashMap::new(),
        shells: Vec::new(),
        side_runs: Vec::new(),
        stopped: HashSet::new(),
        asks: VecDeque::new(),
        sign_in: None,
        turns: vec![(false, None); names.len()],
        runs: vec![None; names.len()],
        live: vec![None; names.len()],
        input: Prompt::default(),
        sel: None,
        detail: None,
        panel: None,
        crew: None,
        spend_detail: None,
        spend_list_top: Default::default(),
        api_limits_line: Default::default(),
        tape: false,
        tape_top: Default::default(),
        peek: None,
        hits: Default::default(),
        panel_end: std::cell::Cell::new(0),
        detail_end: std::cell::Cell::new(0),
        view: std::cell::Cell::new(None),
        lift: std::cell::Cell::new(0),
        list_top: std::cell::Cell::new(0),
        pick: 0,
        filter: Filter::All,
        quit: false,
        close_screen,
        restart: false,
        pasted: Vec::new(),
        sent: Vec::new(),
        recall: None,
        searching: None,
        tx: Some(tx.clone()),
        building: false,
        stale: None,
        branches: HashMap::new(),
        head: String::new(),
        title: String::new(),
        logo: None,
        spin: None,
        reviews: Vec::new(),
        diff: None,
        notes: Vec::new(),
        noting: None,
        plan: None,
        log: None,
        branch_pick: String::new(),
        branch_all: false,
        copy_pick: String::new(),
        copied: None,
        usages,
        context_pick: String::new(),
        context_auto: HashSet::new(),
        limits: Vec::new(),
        codex_read: None,
        codex_missing: false,
        codex: "codex".into(),
        days: Vec::new(),
        rewind_pick: String::new(),
        rewind_ask: None,
        steps: String::new(),
        prs: Vec::new(),
        pr_seen: HashMap::new(),
        pr_reading: HashSet::new(),
        watched: HashMap::new(),
        wide: false,
        cols: 0,
        reading: None,
        draft: None,
        ghosts: Vec::new(),
        shots: HashMap::new(),
        titles: HashMap::new(),
        waiting_plans: HashSet::new(),
        waits: HashMap::new(),
        settled: HashSet::new(),
        reached: HashSet::new(),
        put_off: HashSet::new(),
        poll_at: (0, 0),
        poll_why: None,
        ask_at: (0, 0),
        claims: HashMap::new(),
        unpriced: Vec::new(),
        given: Vec::new(),
        due: Vec::new(),
        paying: HashMap::new(),
        works: 0,
        leaving: Vec::new(),
        assigned: Vec::new(),
        ended: HashMap::new(),
        spent_merged,
        checked: None,
        reading_git: false,
        clear_reads: None,
        unread: Vec::new(),
        opened: Vec::new(),
        quiet: false,
        tern: false,
        asked: None,
        waiting: false,
        waited: None,
        held: Vec::new(),
        paused: false,
        signed_out: false,
        sign_stamp: (None, false, false),
        api_stamp: None,
        api_catalog: None,
        sign_who: None,
        logout_ask: None,
        logout_stop: Arc::new(AtomicBool::new(false)),
        logging_out: false,
        openai_fit: Vec::new(),
        retries: HashMap::new(),
        phases: Default::default(),
        flow_lanes: Default::default(),
        gh_refs: Default::default(),
        _offline_root: None,
    };
    // a new group's rules, the corrections said most often; the person's
    // own edits stay
    let rules = app.paths.data.join(crate::rules::FILE);
    if !rules.exists() {
        let _ = std::fs::write(&rules, crate::rules::DEFAULT);
    }
    // what was being written when collab restarted
    let draft = app.paths.data.join(DRAFT_FILE);
    if let Ok(text) = std::fs::read_to_string(&draft) {
        app.input.set(text);
        let _ = std::fs::remove_file(&draft);
    }
    // after a restart the rule says it, not the intro again
    if !app.replay() {
        app.info(format!(
            "collab for {}. Members: {}. They start on their first message: {}. /help lists the commands.",
            app.paths.root.display(),
            names.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", "),
            app.wakes()
        ));
    }
    // the first start on a newer release: its notes, once
    let version = app.paths.data.join(VERSION_FILE);
    if let Some((head, notes)) = std::fs::read_to_string(&version).ok().and_then(|last| crate::cli::update::news(&last, crate::cli::update::notes)) {
        app.update_notice("news", head, notes);
    }
    let _ = std::fs::write(&version, env!("CARGO_PKG_VERSION"));
    app.read_days();
    app.reclaim();
    // a large group history: said once a start, to the person alone, not
    // to the members
    match app.hub.read(|s| s.message_count()) {
        Ok(n) => many_messages(n).into_iter().for_each(|l| app.info(l)),
        Err(e) => crate::log!("collab: the messages' count: {e}"),
    }
    // the codex wrapper's members run on OpenAI, before any starts
    app.move_to_openai();
    // a poll waits on the person's vote too
    app.hub.set_person(&app.opts.human);
    app.sync_roster();
    // what members were told while a restart waited
    let wakes = app.paths.data.join(WAKES_FILE);
    let mut told: Vec<(String, i64, String)> =
        std::fs::read_to_string(&wakes).map(|text| text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default();
    app.unread_wakes(&mut told);
    let _ = std::fs::remove_file(&wakes);
    let restarted = app.paths.data.join(RESTARTED_FILE);
    let asked = std::fs::read_to_string(&restarted).ok();
    let _ = std::fs::remove_file(&restarted);
    let waking: Vec<&str> = told.iter().map(|(n, ..)| n.as_str()).collect();
    // signed out before this start: the OpenAI members wait
    app.sign_state();
    app.resume_held(asked.as_deref(), &waking);
    for (name, about, msg) in told {
        if let Some(i) = agents::find(&app.agents, &name) {
            app.tell(i, about, msg);
        }
    }

    // the terminal's own title comes back on leaving, in tern too
    let _ = io::stdout().write_all(b"\x1b[22;0t");
    let mut server = starting.0.take();
    let mut forced = false;
    let result = if let Some(session) = tsp {
        app.run_tsp(session, rx, &mut server, &mut forced)
    } else {
        let mut term = ratatui::init();
        // a paste arrives whole, not as keys that would send each line; a
        // click reaches the buttons, as tern's do (Shift+drag still
        // selects), unless COLLAB_MOUSE=0 leaves the mouse to the terminal (poll 20)
        let mouse = std::env::var_os("COLLAB_MOUSE").is_none_or(|v| v != "0");
        let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste);
        if mouse {
            let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture);
        }
        let result = app.run(&mut term, &rx).and_then(|()| app.close_term(&mut term, &rx, &mut server, &mut forced));
        if mouse {
            let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture);
        }
        let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste);
        ratatui::restore();
        if app.close_screen.confirmed && !app.restart {
            let mut out = io::stdout().lock();
            let _ = writeln!(
                out,
                "{}",
                if forced {
                    "Collab exited without waiting."
                } else if result.is_ok() && !app.close_screen.steps.into_iter().flatten().any(close_screen::Outcome::failed) {
                    "Collab closed."
                } else {
                    "Collab could not close cleanly."
                }
            );
            for line in app.close_summary().usage {
                let _ = writeln!(out, "  {line}");
            }
            for (i, step) in app.close_screen.steps.into_iter().enumerate() {
                if let Some(step) = step {
                    let _ = writeln!(out, "  {}", step.line(i));
                }
            }
        }
        result
    };
    let _ = io::stdout().write_all(b"\x1b[23;0t");
    let _ = io::stdout().flush();
    // An input or rendering error may leave through a different path.
    let result = match server.take() {
        Some(server) => result.and(app.begin_close(server)?.wait()),
        None => result,
    };
    if forced {
        // The terminal is already restored and the restart marker is not set.
        exit_without_waiting();
    }
    if result.is_ok() && app.restart {
        let _ = std::fs::write(app.paths.data.join(RESTARTED_FILE), app.asked.as_deref().unwrap_or_default());
        crate::runtime::agents::clean_builds(&app.paths, crate::runtime::agents::BUILD_LIMIT);
    }
    result.map(|()| app.restart)
}

/// How long collab waits before it retries a turn that failed on `error`,
/// `tries` retries already made in a row: a passing fault of the API or the
/// network after 1, 5, then 15 minutes; a usage limit every 30 minutes, for
/// 6 hours, as Claude Code says when it resets in words collab cannot count
/// on; none for the rest (a bad request, a login), which a retry repeats.
fn retry_after(error: &str, tries: u32) -> Option<Duration> {
    const PASSING: &[&str] = &[
        "API Error: 5",
        "Overloaded",
        "Connection lost",
        "Connection error",
        "stopped arriving",
        "Can't reach the API",
        "Unable to connect",
        "went to sleep",
        "timed out",
    ];
    let e = error.to_lowercase();
    if e.contains("limit reached") || e.contains("hit your") || error.starts_with("API Error: 429") {
        return (tries < 12).then_some(Duration::from_secs(30 * 60));
    }
    if PASSING.iter().any(|p| e.contains(&p.to_lowercase())) {
        return [1, 5, 15].get(tries as usize).map(|m| Duration::from_secs(m * 60));
    }
    None
}

/// How long a /logout's question holds: a second /logout in it signs out.
const LOGOUT_ASK: Duration = Duration::from_secs(60);

fn now() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

/// A message to a member in a line, for a list of them: its first line
/// with words; a wake's "[collab] #3 @semih wrote to you:" head is
/// "#3 @semih:" before the line under it.
fn first_line(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default();
    match first.strip_prefix("[collab] ").and_then(|h| h.strip_suffix(" wrote to you:")) {
        Some(who) => format!("{who}: {}", lines.next().unwrap_or_default()),
        None => first.to_owned(),
    }
}

/// Draws `scene` as collab's screen would, `width` by `height`, with no
/// members running: a review sees a change to the screen without starting
/// the group. `color` keeps the styles as ANSI escapes.
pub fn screen(scene: &str, width: u16, height: u16, color: bool) -> io::Result<String> {
    let mut app = staged(scene)?;
    // a still picture shows the welcome's logo bloomed
    for e in &mut app.entries {
        e.since -= Duration::from_secs(2);
    }
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height));
    let Ok(_) = term.draw(|f| app.draw(f));
    Ok(buffer_text(term.backend().buffer(), color))
}

/// `scene` in this terminal, as `screen` draws it, its keys, clicks and
/// wheel working, still with no members running: to try the screen by
/// hand, or drive it in tmux. Ctrl+D leaves.
pub fn try_screen(scene: &str) -> io::Result<()> {
    let mut app = staged(scene)?;
    let (tx, rx) = mpsc::channel::<Ev>();
    let mut term = ratatui::init();
    let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste, crossterm::event::EnableMouseCapture);
    read_keys(tx)?;
    let mut result = Ok(());
    while !app.quit {
        if let Err(e) = term.draw(|f| app.draw(f)) {
            result = Err(e);
            break;
        }
        match rx.recv_timeout(Duration::from_millis(if app.blooming().is_some() { 34 } else { 100 })) {
            Ok(ev) => app.handle(ev),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture, crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    result
}

/// How many days the Spend sheet shows what the group spent on.
const DAYS: usize = 14;

#[cfg(test)]
mod tests;
